//! The scheduler: turns a validated netlist into a laid-out drawing.
//!
//! Pipeline (each pass deterministic, one module each):
//!   1. rail extraction   — [`placement`]: ground nets route to one common
//!      symbol, power nets keep their color
//!   2. layering          — [`placement`]: min-distance relaxation from
//!      source-like parts assigns columns
//!   3. row assignment    — [`placement`]: spanning tree, ground branches hang
//!      below, signals branch right
//!   4. hint resolution   — [`placement`]: `place`/`orient` win
//!   5. orientation       — [`placement`]: power pin up, ground pin down
//!   6. packing + refinement — [`placement`]: content-sized columns/rows,
//!      greedy slide-to-neighbour wire-length minimisation
//!   7. routing           — [`routing`]: 10px grid A*, ground common point,
//!      MST per net, rail taps, flow arrows
//!   8. annotation        — [`annotate`]: hop arcs, junction dots, net labels,
//!      marks, emphasis, wire-aware label sides
//!   9. canvas sizing     — [`annotate`]: bounding box + margins + pads
//!
//! Adding a feature usually means: extend the DSL in `crate::lang`, carry it
//! through `crate::model`, add a pass (or a line in one) here, and render it
//! in `crate::render`.

mod annotate;
mod placement;
mod routing;

pub use annotate::HOP_R;

use crate::model::*;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const MARGIN: f32 = 40.0;
const TITLE_H: f32 = 50.0;
pub(crate) const CH_X: f32 = 40.0; // vertical channel between columns
pub(crate) const CH_Y: f32 = 40.0; // horizontal channel between rows
const PAD_BOTTOM: f32 = 70.0; // room for ground symbols under the last row

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorRole {
    Ink,
    Power,
    Ground,
    Palette(usize),
    /// `emph` highlight: thicker wire, accent color.
    Accent,
}

#[derive(Debug, Clone)]
pub struct Placed {
    pub designator: String,
    /// canonical symbol name
    pub ty: String,
    pub value: Option<String>,
    pub note: Option<String>,
    pub cx: f32,
    pub cy: f32,
    pub rot: i32,
    pub hw: f32,
    /// true: ref/value/note labels on the LEFT side (wire-free side)
    pub label_left: bool,
    /// collision-avoidance shift for the part's label stack (from annotate)
    pub label_dx: f32,
    pub label_dy: f32,
}

#[derive(Debug, Clone)]
pub struct Wire {
    /// index into Circuit::nets
    pub net: usize,
    pub color: ColorRole,
    pub pts: Vec<(f32, f32)>,
    /// draw a direction arrow along this wire (`flow`)
    pub arrow: bool,
}

/// One wire bridging over a different net at a crossing point (hop arc).
#[derive(Debug, Clone)]
pub struct Hop {
    /// index into Layout::wires
    pub wire: usize,
    pub at: (f32, f32),
}

#[derive(Debug, Clone)]
pub struct Junction {
    pub at: (f32, f32),
    pub color: ColorRole,
}

#[derive(Debug, Clone)]
pub struct RailSym {
    pub class: RailClass,
    pub at: (f32, f32),
    pub name: String,
    pub color: ColorRole,
}

#[derive(Debug, Clone)]
pub struct Dangling {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub color: ColorRole,
}

#[derive(Debug, Clone)]
pub struct NetLabel {
    pub text: String,
    pub at: (f32, f32),
    pub anchor_mid: bool,
    pub color: ColorRole,
    /// true for `mark` callouts (rendered larger/bolder than net labels)
    pub mark: bool,
}

#[derive(Debug)]
pub struct Layout {
    pub title: Option<String>,
    pub parts: Vec<Placed>,
    pub wires: Vec<Wire>,
    pub hops: Vec<Hop>,
    pub junctions: Vec<Junction>,
    pub rails: Vec<RailSym>,
    pub danglings: Vec<Dangling>,
    pub labels: Vec<NetLabel>,
    pub width: f32,
    pub height: f32,
    pub warnings: Vec<String>,
}

/// Internal per-part placement record threaded through the passes.
pub(crate) struct Cell<'a> {
    pub part: &'a Part,
    pub sym: &'static Symbol,
    pub col: i32,
    pub row: i32,
    pub rot: i32,
    pub cx: f32,
    pub cy: f32,
    pub hw: f32,
    pub hh: f32,
}

pub(crate) use crate::symbols::Symbol;

/// Estimated rendered width of a text string at the given font size.
pub(crate) fn text_w(text: &str, size: f32) -> f32 {
    text.chars().count() as f32 * size * 0.55
}

/// Same for weight-600 runs (part designators, marks, power rail names):
/// bold faces average ~9% wider, and a short collision box lets wires slip
/// through the last glyph.
pub(crate) fn text_w_bold(text: &str, size: f32) -> f32 {
    text.chars().count() as f32 * size * 0.60
}

pub(crate) fn man(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - b.0).abs() + (a.1 - b.1).abs()
}
/// Schedule a validated circuit into a laid-out drawing.
pub fn schedule(circuit: &Circuit) -> Result<Layout, String> {
    if circuit.parts.is_empty() {
        return Err("circuit has no parts".into());
    }
    let solved = placement::place(circuit)?;
    let routed = routing::run(&solved);
    let ann = annotate::annotate(&solved, &routed);
    Ok(Layout {
        title: circuit.title.clone(),
        parts: solved
            .cells
            .values()
            .map(|c| Placed {
                designator: c.part.designator.clone(),
                ty: c.sym.name.clone(),
                value: c.part.value.clone(),
                note: c.part.note.clone(),
                cx: c.cx,
                cy: c.cy,
                rot: c.rot,
                hw: c.hw,
                label_left: *ann.label_left.get(&c.part.designator).unwrap_or(&false),
                label_dx: ann.label_dx.get(&c.part.designator).copied().unwrap_or(0.0),
                label_dy: ann.label_dy.get(&c.part.designator).copied().unwrap_or(0.0),
            })
            .collect(),
        wires: routed.wires,
        hops: ann.hops,
        junctions: ann.junctions,
        rails: routed.rails,
        danglings: routed.danglings,
        labels: ann.labels,
        width: ann.width,
        height: ann.height,
        warnings: routed.warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang;

    /// Every pin of every part in the shipped examples is wired: a pin with
    /// no net gets neither a wire nor a symbol and the part reads as floating.
    #[test]
    fn examples_connect_every_pin() {
        let mut loose: Vec<String> = Vec::new();
        for entry in std::fs::read_dir("examples").expect("examples dir") {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "cir") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            let (_c, diags) = lang::parse(&src);
            for d in &diags {
                if d.severity == Severity::Warning && d.msg.contains("no net on pin") {
                    loose.push(format!("{}: {}", path.display(), d.msg));
                }
            }
        }
        assert!(
            loose.is_empty(),
            "pins left without a net:\n{}",
            loose.join("\n")
        );
    }

    const DIVIDER: &str = r#"
circuit "Voltage divider"
battery V1 12V
resistor R1 10k
resistor R2 20k
net supply: V1.+ R1.1
net out: R1.2 R2.1
net gnd: V1.- R2.2
"#;

    #[test]
    fn divider_lays_out() {
        let (c, diags) = lang::parse(DIVIDER);
        assert!(
            diags.iter().all(|d| d.severity != Severity::Error),
            "{diags:?}"
        );
        let l = schedule(&c).unwrap();
        assert_eq!(l.parts.len(), 3);
        assert!(l.width > 100.0 && l.height > 100.0);
        // one signal net pair routed; grounds now share a single common-point symbol
        assert!(l.wires.len() >= 3, "{:?}", l.wires.len());
        assert_eq!(l.rails.len(), 1, "single ground symbol expected");
        // a junction dot marks the common ground point (two wire ends meet)
        assert!(
            l.junctions.iter().any(|j| j.color == ColorRole::Ground),
            "expected a junction dot at the common ground point"
        );
        // battery leftmost
        let v1 = l.parts.iter().find(|p| p.designator == "V1").unwrap();
        let r2 = l.parts.iter().find(|p| p.designator == "R2").unwrap();
        assert!(v1.cx < r2.cx);
        let r1 = l.parts.iter().find(|p| p.designator == "R1").unwrap();
        // refinement: the battery descends to its load's row (classic span)
        assert!(v1.cy > r1.cy, "V1 should refine downward beside its load");
        // R2 fed from the left, terminated by ground -> vertical
        assert_eq!(r2.rot.rem_euclid(180), 90, "R2 should be vertical");
        // all coordinates stay inside the canvas
        for p in &l.parts {
            assert!(
                p.cx - p.hw >= 0.0 && p.cx + p.hw <= l.width,
                "{} box outside canvas",
                p.designator
            );
        }
        for w in &l.wires {
            for pt in &w.pts {
                assert!(
                    pt.0 >= 0.0 && pt.0 <= l.width && pt.1 >= 0.0 && pt.1 <= l.height,
                    "wire pt {pt:?} outside canvas {}/{}",
                    l.width,
                    l.height
                );
            }
        }
    }

    #[test]
    fn hint_moves_part() {
        let src = format!("{DIVIDER}\nplace R2 at 5 3\n");
        let (c, diags) = lang::parse(&src);
        assert!(
            diags.iter().all(|d| d.severity != Severity::Error),
            "{diags:?}"
        );
        let l = schedule(&c).unwrap();
        let r2 = l.parts.iter().find(|p| p.designator == "R2").unwrap();
        let v1 = l.parts.iter().find(|p| p.designator == "V1").unwrap();
        assert!(
            r2.cx > v1.cx + 100.0,
            "R2 placed at col 5 must be far right"
        );
    }

    #[test]
    fn junction_at_branch() {
        let src = r#"
vsource V1 5V
resistor R1 1k
resistor R2 2k
resistor R3 3k
net a: V1.+ R1.1 R2.1 R3.1
net gnd: V1.- R1.2 R2.2 R3.2
"#;
        let (c, diags) = lang::parse(src);
        assert!(
            diags.iter().all(|d| d.severity != Severity::Error),
            "{diags:?}"
        );
        let l = schedule(&c).unwrap();
        // net a has 3 pins -> MST has 2 edges; one endpoint will branch mid-run
        assert!(
            !l.junctions.is_empty(),
            "expected a junction dot, wires: {:?}",
            l.wires.iter().map(|w| w.pts.clone()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn crossing_nets_get_hops() {
        let src = r#"
circuit "Crossing demo"
battery V1 9V
resistor R1 1k
resistor R2 2k
led DA red
led DB red
net vcc: V1.+ R1.1
net gnd: V1.- DA.K DB.K
net n1: R1.2 DA.A
net n2: R2.2 DB.A
place R2 below R1
place DA right R2
place DB right R1
"#;
        let (c, diags) = lang::parse(src);
        assert!(
            diags.iter().all(|d| d.severity != Severity::Error),
            "{diags:?}"
        );
        let l = schedule(&c).unwrap();
        assert!(
            !l.hops.is_empty(),
            "expected hop arcs at wire crossings, wires: {:?}",
            l.wires.iter().map(|w| w.pts.clone()).collect::<Vec<_>>()
        );
        let svg = crate::render::render(
            &l,
            &crate::theme::LIGHT,
            &crate::render::Options {
                scale: 1.0,
                grid: false,
            },
        );
        assert!(svg.contains("A 6 6"), "rendered SVG must contain hop arcs");
    }

    #[test]
    fn power_bars_only_without_source() {
        // no source part: vdd taps get per-pin power bars
        let src = r#"
resistor R1 1k
resistor R2 2k
net vdd: R1.1 R2.1
net gnd: R1.2 R2.2
"#;
        let (c, diags) = lang::parse(src);
        assert!(
            diags.iter().all(|d| d.severity != Severity::Error),
            "{diags:?}"
        );
        let l = schedule(&c).unwrap();
        assert_eq!(
            l.rails
                .iter()
                .filter(|r| r.class == RailClass::Power)
                .count(),
            2,
            "sourceless vdd taps get bars"
        );
        // with a battery driving the net: wires, no bars
        let src2 = src
            .replace("resistor R2 2k", "battery V1 5V\nresistor R2 2k")
            .replace("net vdd: R1.1 R2.1", "net vdd: V1.+ R1.1 R2.1")
            .replace("net gnd: R1.2 R2.2", "net gnd: V1.- R1.2 R2.2");
        let (c2, diags2) = lang::parse(&src2);
        assert!(
            diags2.iter().all(|d| d.severity != Severity::Error),
            "{diags2:?}"
        );
        let l2 = schedule(&c2).unwrap();
        assert_eq!(
            l2.rails
                .iter()
                .filter(|r| r.class == RailClass::Power)
                .count(),
            0,
            "battery-driven vdd routes as wires"
        );
    }

    #[test]
    fn determinism() {
        let (c, _) = lang::parse(DIVIDER);
        let a = format!("{:?}", schedule(&c).unwrap());
        let b = format!("{:?}", schedule(&c).unwrap());
        assert_eq!(a, b);
    }
}
