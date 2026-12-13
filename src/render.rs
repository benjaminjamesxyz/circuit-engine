//! SVG rendering: layout + theme -> conventional schematic drawing.

use crate::layout::{ColorRole, Dangling, Hop, Junction, Layout, NetLabel, Placed, RailSym};
use crate::model::RailClass;
use crate::symbols::{Align, LabelKind, Shape};
use crate::theme::Theme;
use std::fmt::Write as _;

pub struct Options {
    pub scale: f32,
    pub grid: bool,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// Render `X_L`-style underscore runs as SVG subscripts (dy resets after each run).
fn rich(s: &str) -> String {
    let e = esc(s);
    let mut segs: Vec<(bool, String)> = Vec::new(); // (is_subscript, escaped text)
    let mut cur = String::new();
    let mut chars = e.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' && chars.peek().is_some_and(|n| n.is_alphanumeric()) {
            if !cur.is_empty() {
                segs.push((false, std::mem::take(&mut cur)));
            }
            let mut sub = String::new();
            while let Some(&n) = chars.peek() {
                if n.is_alphanumeric() {
                    sub.push(n);
                    chars.next();
                } else {
                    break;
                }
            }
            segs.push((true, sub));
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        segs.push((false, cur));
    }
    if !segs.iter().any(|(sub, _)| *sub) {
        return e;
    }
    let mut out = String::new();
    for (i, (is_sub, t)) in segs.iter().enumerate() {
        // SVG collapses leading/trailing spaces at tspan boundaries, which
        // would glue "X_C" and "at" together — use hard spaces there
        let t = if i > 0 && segs[i - 1].0 && t.starts_with(' ') {
            format!("\u{a0}{}", &t[1..])
        } else {
            t.clone()
        };
        let t = if !is_sub && i + 1 < segs.len() && segs[i + 1].0 && t.ends_with(' ') {
            format!("{}\u{a0}", &t[..t.len() - 1])
        } else {
            t
        };
        if *is_sub {
            out.push_str(&format!("<tspan dy=\"2\" font-size=\"72%\">{t}</tspan>"));
        } else if i > 0 && segs[i - 1].0 {
            out.push_str(&format!("<tspan dy=\"-2\">{t}</tspan>"));
        } else {
            out.push_str(&t);
        }
    }
    out
}

fn color(role: ColorRole, theme: &Theme) -> &'static str {
    match role {
        ColorRole::Ink => theme.ink,
        ColorRole::Power => theme.power,
        ColorRole::Ground => theme.ground,
        ColorRole::Palette(i) => theme.palette[i % theme.palette.len()],
        ColorRole::Accent => theme.accent,
    }
}

fn f(v: f32) -> String {
    if v == v.trunc() {
        format!("{v}")
    } else {
        format!("{v:.1}")
    }
}

fn arc_d(c: (f32, f32), rx: f32, ry: f32, a0: f32, a1: f32) -> String {
    let r0 = a0.to_radians();
    let r1 = a1.to_radians();
    let p0 = (c.0 + rx * r0.cos(), c.1 + ry * r0.sin());
    let p1 = (c.0 + rx * r1.cos(), c.1 + ry * r1.sin());
    let large = ((a1 - a0).abs() > 180.0) as i32;
    let sweep = if a1 > a0 { 1 } else { 0 };
    format!(
        "M {} {} A {} {} 0 {large} {sweep} {} {}",
        f(p0.0),
        f(p0.1),
        f(rx),
        f(ry),
        f(p1.0),
        f(p1.1)
    )
}

fn pts_attr(pts: &[(f32, f32)]) -> String {
    pts.iter()
        .map(|p| format!("{},{}", f(p.0), f(p.1)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Build an SVG path for a wire, replacing straight runs at each hop point
/// with a small semicircular bridge bulging to the left of travel direction.
fn unit(v: f32) -> f32 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        0.0
    }
}

fn wire_path_with_hops(pts: &[(f32, f32)], hops: &[&Hop]) -> String {
    let r = crate::layout::HOP_R;
    let mut d = format!("M {} {}", f(pts[0].0), f(pts[0].1));
    for s in pts.windows(2) {
        let (a, b) = (s[0], s[1]);
        let dx = unit(b.0 - a.0);
        let dy = unit(b.1 - a.1);
        // hops on this segment, ordered along travel
        let mut on_seg: Vec<(f32, f32)> = hops
            .iter()
            .filter(|h| {
                let (hx, hy) = h.at;
                if dx != 0.0 {
                    hy == a.1 && (hx - a.0) * (hx - b.0) <= 0.0
                } else {
                    hx == a.0 && (hy - a.1) * (hy - b.1) <= 0.0
                }
            })
            .map(|h| h.at)
            .collect();
        on_seg.sort_by(|p, q| {
            let tp = (p.0 - a.0).abs() + (p.1 - a.1).abs();
            let tq = (q.0 - a.0).abs() + (q.1 - a.1).abs();
            tp.partial_cmp(&tq).unwrap()
        });
        for cp in on_seg {
            // approach point, arc (sweep 1 bulges left of travel), leave point
            let ax = cp.0 - dx * r;
            let ay = cp.1 - dy * r;
            let bx = cp.0 + dx * r;
            let by = cp.1 + dy * r;
            d.push_str(&format!(" L {} {}", f(ax), f(ay)));
            d.push_str(&format!(" A {r} {r} 0 0 1 {} {}", f(bx), f(by)));
        }
        d.push_str(&format!(" L {} {}", f(b.0), f(b.1)));
    }
    d
}

/// Midpoint of a wire's longest straight run (>= 30px) with its travel
/// direction — anchor for a `flow` arrow.
type ArrowAnchor = (f32, (f32, f32), (f32, f32)); // (len, mid, unit dir)

fn flow_arrow_anchor(pts: &[(f32, f32)]) -> Option<((f32, f32), (f32, f32))> {
    let mut best: Option<ArrowAnchor> = None;
    for seg in pts.windows(2) {
        let len = ((seg[1].0 - seg[0].0) + (seg[1].1 - seg[0].1)).abs();
        if len < 30.0 {
            continue;
        }
        if best.is_none_or(|(l, _, _)| len > l) {
            let m = ((seg[0].0 + seg[1].0) / 2.0, (seg[0].1 + seg[1].1) / 2.0);
            let d = unit(seg[1].0 - seg[0].0);
            let d = (d, unit(seg[1].1 - seg[0].1));
            best = Some((len, m, d));
        }
    }
    best.map(|(_, m, d)| (m, d))
}

/// Ref/value label world position + alignment for a placed part.
fn label_pos(p: &Placed, kind: LabelKind, theme: &Theme) -> ((f32, f32), Align, &'static str) {
    let sym = crate::symbols::lookup(&p.ty).expect("layout stores canonical names");
    let (mut pos, align) = crate::symbols::label_anchor(sym, p.rot, p.cx, p.cy, p.hw, kind);
    pos.0 += p.label_dx;
    pos.1 += p.label_dy;
    (pos, align, theme.ink)
}

fn text_anchor(a: Align) -> &'static str {
    match a {
        Align::Start => "start",
        Align::Mid => "middle",
        Align::End => "end",
    }
}

/// Estimated rendered width of a text string at the given font size.
fn text_w(text: &str, size: f32) -> f32 {
    crate::layout::text_w(text, size)
}

/// Shift applied when a left-side label would overhang the left margin
/// (source symbols carry end-aligned labels on their left).
fn left_shift(l: &Layout, theme: &Theme) -> f32 {
    let mut min_left = f32::MAX;
    for lbl in &l.labels {
        let w = if lbl.mark {
            crate::layout::text_w_bold(&lbl.text, 13.0)
        } else {
            text_w(&lbl.text, 11.0)
        };
        let left = match lbl.anchor_mid {
            true => lbl.at.0 - w / 2.0,
            false => lbl.at.0,
        };
        min_left = min_left.min(left);
    }
    for p in &l.parts {
        let sym = match crate::symbols::lookup(&p.ty) {
            Some(s) => s,
            None => continue,
        };
        if p.rot.rem_euclid(180) != 0 {
            // chips and switches have no value anchor: their whole label stack
            // sits on the wire-free side, which may be the left. Parts with a
            // value anchor keep their labels on the right of the body in both
            // the renderer and the collision boxes, so only the body counts.
            let has_val_anchor = sym.labels.iter().any(|l| l.kind == LabelKind::Value);
            if !has_val_anchor && p.label_left {
                // labels extend left from the part's left edge
                let est = p
                    .designator
                    .len()
                    .max(p.value.as_deref().map_or(0, str::len))
                    .max(p.note.as_deref().map_or(0, str::len)) as f32
                    * 6.5;
                min_left = min_left.min(p.cx - p.hw - 10.0 - est);
            } else {
                min_left = min_left.min(p.cx); // labels sit right of vertical parts
            }
            continue;
        }
        for (kind, size) in [(LabelKind::Ref, 13.0), (LabelKind::Value, 12.0)] {
            let Some(anchor) = sym.labels.iter().find(|a| a.kind == kind) else {
                continue;
            };
            let Some(text) = (match kind {
                LabelKind::Ref => Some(p.designator.clone()),
                LabelKind::Value => p.value.clone(),
            }) else {
                continue;
            };
            let (pos, align) = {
                let (mut pos, mut align) = (anchor.pos, anchor.align);
                if p.rot.rem_euclid(360) == 180 {
                    pos = (-pos.0, -pos.1);
                    align = match align {
                        Align::Start => Align::End,
                        Align::End => Align::Start,
                        a => a,
                    };
                }
                let r = crate::symbols::rot_pt(pos, p.rot);
                ((p.cx + r.0, p.cy + r.1), align)
            };
            let w = text_w(&text, size);
            let left = match align {
                Align::Start => pos.0,
                Align::Mid => pos.0 - w / 2.0,
                Align::End => pos.0 - w,
            };
            min_left = min_left.min(left);
        }
        if let Some(note) = &p.note {
            let (pos, align) = {
                let (pos, align, _) = label_pos(p, LabelKind::Value, theme);
                (pos, align)
            };
            min_left = min_left.min(match align {
                Align::Start => pos.0,
                Align::Mid => pos.0 - text_w(note, 10.0) / 2.0,
                Align::End => pos.0 - text_w(note, 10.0),
            });
        }
    }
    let _ = theme;
    if min_left < MARGIN_PAD {
        MARGIN_PAD - min_left
    } else {
        0.0
    }
}

const MARGIN_PAD: f32 = 24.0;

pub fn render(l: &Layout, theme: &Theme, opts: &Options) -> String {
    let shift = left_shift(l, theme).ceil();
    let width = l.width + shift;
    let mut s = String::with_capacity(96 * 1024);
    let scale = opts.scale;
    writeln!(
        s,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {} {}" width="{}" height="{}" font-family="ui-sans-serif, system-ui, 'Segoe UI', sans-serif">"#,
        f(width),
        f(l.height),
        f(width * scale),
        f(l.height * scale)
    )
    .unwrap();
    writeln!(
        s,
        r#"  <rect width="{}" height="{}" fill="{}"/>"#,
        f(width),
        f(l.height),
        theme.bg
    )
    .unwrap();
    writeln!(s, r#"  <g transform="translate({},0)">"#, f(shift)).unwrap();
    if opts.grid {
        writeln!(
            s,
            r#"  <defs><pattern id="gridp" width="20" height="20" patternUnits="userSpaceOnUse"><circle cx="10" cy="10" r="0.9" fill="{}"/></pattern></defs>"#,
            theme.grid
        )
        .unwrap();
        writeln!(
            s,
            r#"  <rect width="{}" height="{}" fill="url(#gridp)"/>"#,
            f(l.width),
            f(l.height)
        )
        .unwrap();
    }

    // ---- wires (with hop arcs where a different net is bridged)
    writeln!(
        s,
        r#"  <g fill="none" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#
    )
    .unwrap();
    for (wi, wire) in l.wires.iter().enumerate() {
        let c = color(wire.color, theme);
        let emphasized = wire.color == ColorRole::Accent;
        let width = if emphasized { 3.0 } else { 2.0 };
        let hops: Vec<&Hop> = l.hops.iter().filter(|h| h.wire == wi).collect();
        let mut d = String::new();
        if hops.is_empty() {
            d.push_str(&format!("M {} {}", f(wire.pts[0].0), f(wire.pts[0].1)));
            for p in &wire.pts[1..] {
                d.push_str(&format!(" L {} {}", f(p.0), f(p.1)));
            }
        } else {
            d.push_str(&wire_path_with_hops(&wire.pts, &hops));
        }
        writeln!(
            s,
            r#"    <path d="{d}" stroke="{c}" stroke-width="{}"/>"#,
            f(width)
        )
        .unwrap();
        if wire.arrow {
            if let Some((m, dir)) = flow_arrow_anchor(&wire.pts) {
                let left = (dir.1, -dir.0); // left of travel
                let tip = (m.0 + dir.0 * 7.0, m.1 + dir.1 * 7.0);
                let b1 = (
                    m.0 - dir.0 * 5.0 + left.0 * 4.0,
                    m.1 - dir.1 * 5.0 + left.1 * 4.0,
                );
                let b2 = (
                    m.0 - dir.0 * 5.0 - left.0 * 4.0,
                    m.1 - dir.1 * 5.0 - left.1 * 4.0,
                );
                writeln!(
                    s,
                    r#"    <polygon class="flow-arrow" points="{}" fill="{c}" stroke="none"/>"#,
                    pts_attr(&[tip, b1, b2])
                )
                .unwrap();
            }
        }
    }
    writeln!(s, "  </g>").unwrap();

    // ---- junction dots
    for Junction { at, color: role } in &l.junctions {
        let c = color(*role, theme);
        writeln!(
            s,
            r#"  <circle cx="{}" cy="{}" r="3.2" fill="{c}"/>"#,
            f(at.0),
            f(at.1)
        )
        .unwrap();
    }

    // ---- dangling stubs (open ends)
    for Dangling {
        from,
        to,
        color: role,
    } in &l.danglings
    {
        let c = color(*role, theme);
        writeln!(
            s,
            r#"  <g stroke="{c}" fill="none" stroke-width="2" stroke-linecap="round"><line x1="{}" y1="{}" x2="{}" y2="{}"/><circle cx="{}" cy="{}" r="3.5"/></g>"#,
            f(from.0),
            f(from.1),
            f(to.0),
            f(to.1),
            f(to.0),
            f(to.1)
        )
        .unwrap();
    }

    // ---- rail symbols
    for RailSym {
        class,
        at,
        name,
        color: role,
    } in &l.rails
    {
        let c = color(*role, theme);
        let (x, y) = *at;
        match class {
            RailClass::Ground => {
                writeln!(
                    s,
                    r#"  <g stroke="{c}" stroke-width="2" stroke-linecap="round">"#
                )
                .unwrap();
                writeln!(
                    s,
                    r#"    <line x1="{}" y1="{}" x2="{}" y2="{}"/>"#,
                    f(x - 14.0),
                    f(y),
                    f(x + 14.0),
                    f(y)
                )
                .unwrap();
                writeln!(
                    s,
                    r#"    <line x1="{}" y1="{}" x2="{}" y2="{}"/>"#,
                    f(x - 9.0),
                    f(y + 5.0),
                    f(x + 9.0),
                    f(y + 5.0)
                )
                .unwrap();
                writeln!(
                    s,
                    r#"    <line x1="{}" y1="{}" x2="{}" y2="{}"/>"#,
                    f(x - 4.0),
                    f(y + 10.0),
                    f(x + 4.0),
                    f(y + 10.0)
                )
                .unwrap();
                writeln!(s, "  </g>").unwrap();
                writeln!(
                    s,
                    r#"  <text x="{}" y="{}" font-size="10" fill="{}" text-anchor="start">{}</text>"#,
                    f(x + 18.0),
                    f(y + 12.0),
                    theme.muted,
                    rich(name)
                )
                .unwrap();
            }
            RailClass::Power => {
                writeln!(
                    s,
                    r#"  <line x1="{}" y1="{}" x2="{}" y2="{}" stroke="{c}" stroke-width="2.5" stroke-linecap="round"/>"#,
                    f(x - 14.0),
                    f(y),
                    f(x + 14.0),
                    f(y)
                )
                .unwrap();
                writeln!(
                    s,
                    r#"  <text x="{}" y="{}" font-size="11" font-weight="600" fill="{c}" text-anchor="middle">{}</text>"#,
                    f(x),
                    f(y - 8.0),
                    rich(name)
                )
                .unwrap();
            }
        }
    }

    // ---- parts
    for p in &l.parts {
        let sym = crate::symbols::lookup(&p.ty).expect("layout stores canonical names");
        writeln!(
            s,
            r#"  <g transform="translate({},{}) rotate({})" fill="none" stroke="{}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
            f(p.cx),
            f(p.cy),
            p.rot,
            theme.ink
        )
        .unwrap();
        emit_shapes(&mut s, &sym.shapes, theme.ink);
        writeln!(s, "  </g>").unwrap();

        // ref + value labels
        for (kind, size, weight, color_override) in [
            (LabelKind::Ref, 13.0, "600", theme.ink),
            (LabelKind::Value, 12.0, "400", theme.muted),
        ] {
            let Some(anchor) = sym.labels.iter().find(|a| a.kind == kind) else {
                continue;
            };
            let value = match kind {
                LabelKind::Ref => Some(p.designator.clone()),
                LabelKind::Value => p.value.clone(),
            };
            let Some(text) = value else { continue };
            let (pos, align, _) = label_pos(p, kind, theme);
            let baseline = pos.1 + size * 0.35;
            writeln!(
                s,
                r#"  <text x="{}" y="{}" font-size="{}" font-weight="{}" fill="{color_override}" text-anchor="{}">{}</text>"#,
                f(pos.0),
                f(baseline),
                f(size),
                weight,
                text_anchor(align),
                rich(&text)
            )
            .unwrap();
            let _ = anchor;
        }
        if let Some(note) = &p.note {
            // parts without a val anchor (chips, switches): note centred
            // below the body; vertical parts: beside the lower right
            let (mut pos, mut align) = if sym.labels.iter().any(|a| a.kind == LabelKind::Value) {
                // note sits under its own value label — same side, same align
                let ((px, py), a, _) = label_pos(p, LabelKind::Value, theme);
                ((px, py + 14.0), a)
            } else if p.rot.rem_euclid(180) != 0 {
                (
                    (p.cx + p.hw + 12.0 + p.label_dx, p.cy + 14.0 + p.label_dy),
                    Align::Start,
                )
            } else {
                ((p.cx + p.label_dx, p.cy + 12.5 + p.label_dy), Align::Mid)
            };
            if sym.labels.iter().all(|a| a.kind != LabelKind::Value)
                && p.rot.rem_euclid(180) != 0
                && p.label_left
            {
                pos.0 = p.cx - p.hw - 10.0;
                align = Align::End;
            }
            writeln!(
                s,
                r#"  <text x="{}" y="{}" font-size="10" font-style="italic" fill="{}" text-anchor="{}">{}</text>"#,
                f(pos.0),
                f(pos.1 + 10.0 * 0.35),
                theme.muted,
                text_anchor(align),
                rich(note)
            )
            .unwrap();
        }
    }

    // ---- net labels
    // sorted so the same circuit renders byte-identically whatever order its
    // lines were written in (marks keep their declaration order otherwise)
    let mut labels: Vec<&NetLabel> = l.labels.iter().collect();
    labels.sort_by(|a, b| {
        a.mark
            .cmp(&b.mark)
            .then(
                a.at.0
                    .partial_cmp(&b.at.0)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(
                a.at.1
                    .partial_cmp(&b.at.1)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(a.text.cmp(&b.text))
    });
    for NetLabel {
        text,
        at,
        anchor_mid,
        color: role,
        mark,
    } in labels
    {
        let c = color(*role, theme);
        let (size, weight) = if *mark { (13.0, "600") } else { (11.0, "500") };
        writeln!(
            s,
            r#"  <text class="{}" x="{}" y="{}" font-size="{}" font-weight="{}" fill="{c}" text-anchor="{}">{}</text>"#,
            if *mark { "mark" } else { "net-label" },
            f(at.0),
            f(at.1 + size * 0.35),
            f(size),
            weight,
            if *anchor_mid { "middle" } else { "start" },
            rich(text)
        )
        .unwrap();
    }

    // ---- title
    if let Some(t) = &l.title {
        writeln!(
            s,
            r#"  <text x="{}" y="30" font-size="15" font-weight="600" fill="{}">{}</text>"#,
            f(crate::layout::MARGIN),
            theme.title,
            rich(t)
        )
        .unwrap();
    }

    writeln!(s, "  </g>").unwrap();
    writeln!(s, "</svg>").unwrap();
    s
}

/// Emit glyph shapes (indented for a translated group).
fn emit_shapes(s: &mut String, shapes: &[Shape], ink: &str) {
    for shape in shapes {
        match shape {
            Shape::Line(a, b) => {
                writeln!(
                    s,
                    r#"    <line x1="{}" y1="{}" x2="{}" y2="{}"/>"#,
                    f(a.0),
                    f(a.1),
                    f(b.0),
                    f(b.1)
                )
                .unwrap();
            }
            Shape::Poly(pts) | Shape::Pgon(pts) => {
                let tag = if matches!(shape, Shape::Pgon(_)) {
                    "polygon"
                } else {
                    "polyline"
                };
                writeln!(s, r#"    <{tag} points="{}"/>"#, pts_attr(pts)).unwrap();
            }
            Shape::Circle { c, r } => {
                writeln!(
                    s,
                    r#"    <circle cx="{}" cy="{}" r="{}"/>"#,
                    f(c.0),
                    f(c.1),
                    f(*r)
                )
                .unwrap();
            }
            Shape::Dot(p) => {
                writeln!(
                    s,
                    r#"    <circle cx="{}" cy="{}" r="3" fill="{ink}" stroke="none"/>"#,
                    f(p.0),
                    f(p.1)
                )
                .unwrap();
            }
            Shape::Arc { c, rx, ry, a0, a1 } => {
                writeln!(s, r#"    <path d="{}"/>"#, arc_d(*c, *rx, *ry, *a0, *a1)).unwrap();
            }
            Shape::Text(t, p, size) => {
                writeln!(
                    s,
                    r#"    <text x="{}" y="{}" font-size="{}" fill="{ink}" stroke="none" text-anchor="middle">{}</text>"#,
                    f(p.0),
                    f(p.1 + size * 0.35),
                    f(*size),
                    rich(t)
                )
                .unwrap();
            }
            Shape::Tri(v) => {
                writeln!(
                    s,
                    r#"    <polygon points="{}" fill="{ink}" stroke="none"/>"#,
                    pts_attr(v)
                )
                .unwrap();
            }
        }
    }
}

/// Standalone preview of one symbol: glyph, accent pin dots, pin names and
/// sample labels — the fastest way to verify a new `symbols.lib` entry.
pub fn render_symbol(sym: &crate::symbols::Symbol, theme: &Theme) -> String {
    let mut s = String::with_capacity(16 * 1024);
    let (w, h) = (220.0, 220.0);
    let (cx, cy) = (w / 2.0, h / 2.0 + 10.0);
    writeln!(
        s,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {} {}" font-family="ui-sans-serif, system-ui, sans-serif">"#,
        f(w), f(h)
    ).unwrap();
    writeln!(
        s,
        r#"  <rect width="{}" height="{}" fill="{}"/>"#,
        f(w),
        f(h),
        theme.bg
    )
    .unwrap();
    writeln!(
        s,
        r#"  <text x="12" y="26" font-size="14" font-weight="600" fill="{}">{}</text>"#,
        theme.title,
        rich(&sym.name)
    )
    .unwrap();
    if !sym.aliases.is_empty() {
        writeln!(
            s,
            r#"  <text x="12" y="44" font-size="10" fill="{}">aliases: {}</text>"#,
            theme.muted,
            rich(&sym.aliases.join(", "))
        )
        .unwrap();
    }
    writeln!(
        s,
        r#"  <g transform="translate({},{})" fill="none" stroke="{}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
        f(cx), f(cy), theme.ink
    ).unwrap();
    emit_shapes(&mut s, &sym.shapes, theme.ink);
    writeln!(s, "  </g>").unwrap();
    // pins: accent dot + name outside the box edge
    for pin in &sym.pins {
        let (px, py) = (cx + pin.pos.0, cy + pin.pos.1);
        writeln!(
            s,
            r#"  <circle cx="{}" cy="{}" r="4" fill="{}"/>"#,
            f(px),
            f(py),
            theme.accent
        )
        .unwrap();
        let nl = crate::symbols::pin_normal_local(pin.pos);
        let (tx, ty, anchor) = if nl.0 != 0 {
            let x = px + nl.0 as f32 * 12.0;
            let a = if nl.0 > 0 { "start" } else { "end" };
            (x, py + 4.0, a)
        } else {
            (px, py + nl.1 as f32 * 16.0 + 4.0, "middle")
        };
        writeln!(
            s,
            r#"  <text x="{}" y="{}" font-size="11" font-weight="600" fill="{}" text-anchor="{}">{}</text>"#,
            f(tx), f(ty), theme.accent, anchor, rich(&pin.name)
        ).unwrap();
    }
    // sample ref/value at the label anchors; anchors that fall INSIDE the
    // glyph box (chips) move below it so they don't hit internal pin labels
    let inside_box = |y: f32| y.abs() < sym.hh - 2.0;
    for lbl in &sym.labels {
        let text = match lbl.kind {
            LabelKind::Ref => "U?".to_string(),
            LabelKind::Value => "value".to_string(),
        };
        let size = if lbl.kind == LabelKind::Ref {
            13.0
        } else {
            12.0
        };
        let color = if lbl.kind == LabelKind::Ref {
            theme.ink
        } else {
            theme.muted
        };
        let ay = if inside_box(lbl.pos.1) {
            // displaced below the glyph; keep ref/value rows apart
            sym.hh
                + 16.0
                + if lbl.kind == LabelKind::Value {
                    20.0
                } else {
                    0.0
                }
        } else {
            lbl.pos.1
        };
        let baseline = cy + ay + size * 0.35;
        writeln!(
            s,
            r#"  <text x="{}" y="{}" font-size="{}" font-weight="{}" fill="{}" text-anchor="{}">{}</text>"#,
            f(cx + lbl.pos.0),
            f(baseline),
            f(size),
            if lbl.kind == LabelKind::Ref { "600" } else { "400" },
            color,
            text_anchor(lbl.align),
            rich(&text)
        ).unwrap();
    }
    writeln!(s, "</svg>").unwrap();
    s
}

#[cfg(test)]
mod path_tests {
    use super::*;
    use crate::layout::Hop;

    #[test]
    fn hop_arc_inserted() {
        let pts = vec![
            (260.0, 370.0),
            (280.0, 370.0),
            (280.0, 200.0),
            (330.0, 200.0),
            (330.0, 210.0),
        ];
        let hops = [Hop {
            wire: 0,
            at: (280.0, 250.0),
        }];
        let refs: Vec<&Hop> = hops.iter().collect();
        let d = wire_path_with_hops(&pts, &refs);
        println!("D: {d}");
        assert!(d.contains("A 6 6"), "{d}");
    }

    #[test]
    fn subscript_keeps_following_space() {
        // SVG collapses plain spaces at tspan boundaries; rich() must use
        // hard spaces so "X_L = X_C at f0" doesn't render as "X_Cat f0"
        let out = rich("X_L = X_C at f0");
        assert!(!out.contains("</tspan> "), "{out}");
        assert!(out.contains("\u{a0}at"), "{out}");
    }

    #[test]
    fn line_order_does_not_change_the_drawing() {
        // the same circuit must render byte-identically whatever order its
        // lines were written in (marks are emitted sorted, not in file order)
        let a = "battery V1 12V\nresistor R1 10k\nresistor R2 20k\n\
                 net supply: V1.+ R1.1\nnet out: R1.2 R2.1\nnet gnd: V1.- R2.2\n\
                 mark supply \"12 V in\"\nmark out \"6 V\" at R2.1\n";
        let b = "net gnd: V1.- R2.2\nmark out \"6 V\" at R2.1\nresistor R2 20k\n\
                 net out: R1.2 R2.1\nbattery V1 12V\nmark supply \"12 V in\"\n\
                 net supply: V1.+ R1.1\nresistor R1 10k\n";
        let draw = |src: &str| {
            let (circuit, diags) = crate::lang::parse(src);
            assert!(
                diags
                    .iter()
                    .all(|d| d.severity == crate::model::Severity::Warning),
                "{diags:?}"
            );
            let layout = crate::layout::schedule(&circuit).unwrap();
            render(
                &layout,
                &crate::theme::LIGHT,
                &Options {
                    scale: 1.0,
                    grid: false,
                },
            )
        };
        assert_eq!(draw(a), draw(b));
    }
}
