//! Passes 8–9 of the scheduler: derived annotations and final sizing.
//!
//! Hop arcs where different nets cross, junction dots where same-net wires
//! join, net labels on each named net's longest run, `mark` callouts,
//! wire-aware label sides for vertical parts, and final canvas width.

use super::placement::Solved;
use super::routing::Routed;
use super::*;
use crate::route::CELL;
use crate::symbols::{Align, LabelKind};

/// Annotation pass output.
pub(crate) struct Annotation {
    pub hops: Vec<Hop>,
    pub junctions: Vec<Junction>,
    pub labels: Vec<NetLabel>,
    pub width: f32,
    pub height: f32,
    pub label_left: BTreeMap<String, bool>,
    /// per-part label-stack shifts computed by the collision pass
    pub label_dx: BTreeMap<String, f32>,
    pub label_dy: BTreeMap<String, f32>,
}

/// Boxes a part contributes to the collision model: `[drawn body, label
/// stack...]` at the given stack shift. Mirrors render's `label_pos` + note
/// placement exactly (same anchors, same sizes, same note rules); shared with
/// routing so wires can keep out of text zones.
pub(crate) fn label_boxes(c: &Cell, left: bool, ddy: f32, ddx: f32) -> Vec<(f32, f32, f32, f32)> {
    let rot_side = c.rot.rem_euclid(180) != 0;
    let mut v = Vec::new();
    // the drawn body itself: text must never sit on any part's graphics
    v.push(crate::symbols::gfx_rotated(c.sym, c.rot, c.cx, c.cy));
    let span = |ax: f32, w: f32, align: Align| -> (f32, f32) {
        match align {
            Align::Start => (ax, ax + w),
            Align::End => (ax - w, ax),
            Align::Mid => (ax - w / 2.0, ax + w / 2.0),
        }
    };
    // ref + value: render uses label_anchor for every rotation
    for (kind, text, size) in [
        (LabelKind::Ref, Some(c.part.designator.as_str()), 13.0),
        (LabelKind::Value, c.part.value.as_deref(), 12.0),
    ] {
        let Some(text) = text else { continue };
        let ((ax, ay), align) = crate::symbols::label_anchor(c.sym, c.rot, c.cx, c.cy, c.hw, kind);
        let w = if kind == LabelKind::Ref {
            text_w_bold(text, size)
        } else {
            text_w(text, size)
        };
        let (x0, x1) = span(ax, w, align);
        v.push((
            x0 - 3.0 + ddx,
            ay - 8.0 + ddy,
            x1 + 3.0 + ddx,
            ay + 13.0 + ddy,
        ));
    }
    // note: under the value anchor when the symbol has one (even when this
    // part has no value), else beside a vertical body / centred under a
    // horizontal one, with the wire-free-side flip for chips and switches
    if let Some(note) = c.part.note.as_deref() {
        let nw = text_w(note, 10.0);
        let has_val_anchor = c.sym.labels.iter().any(|l| l.kind == LabelKind::Value);
        let ((ax, ay), align) = if has_val_anchor {
            let ((x, y), a) =
                crate::symbols::label_anchor(c.sym, c.rot, c.cx, c.cy, c.hw, LabelKind::Value);
            ((x, y + 14.0), a)
        } else if rot_side {
            ((c.cx + c.hw + 12.0, c.cy + 14.0), Align::Start)
        } else {
            ((c.cx, c.cy + 12.5), Align::Mid)
        };
        let ((ax, ay), align) = if !has_val_anchor && rot_side && left {
            ((c.cx - c.hw - 10.0, c.cy + 14.0), Align::End)
        } else {
            ((ax, ay), align)
        };
        let (x0, x1) = span(ax, nw, align);
        v.push((
            x0 - 3.0 + ddx,
            ay - 8.0 + ddy,
            x1 + 3.0 + ddx,
            ay + 13.0 + ddy,
        ));
    }
    v
}

pub(crate) fn annotate(solved: &Solved, routed: &Routed) -> Annotation {
    let circuit = solved.circuit;
    let cells = &solved.cells;
    let net_rail = &solved.net_rail;
    let net_color = &solved.net_color;
    let polylines = &routed.polylines;
    let wires = &routed.wires;

    let hops = compute_hops(wires);

    // wire-aware label side for vertical parts: prefer the side whose label
    // zone is free of wire traffic
    fn side_busy(
        cx: f32,
        cy: f32,
        hw: f32,
        hh: f32,
        left: bool,
        polylines: &[Vec<Vec<(f32, f32)>>],
    ) -> bool {
        let (x0, x1) = if left {
            (cx - hw - 104.0, cx - hw + 2.0)
        } else {
            (cx + hw - 2.0, cx + hw + 152.0)
        };
        let (y0, y1) = (cy - hh - 44.0, cy + hh + 44.0);
        for pls in polylines {
            for pts in pls {
                for w in pts.windows(2) {
                    let steps = ((w[1].0 - w[0].0).abs() + (w[1].1 - w[0].1).abs()) / CELL;
                    let n = (steps.ceil() as i32).clamp(1, 400);
                    for k in 0..=n {
                        let t = k as f32 / n as f32;
                        let px = w[0].0 + (w[1].0 - w[0].0) * t;
                        let py = w[0].1 + (w[1].1 - w[0].1) * t;
                        if px > x0 && px < x1 && py > y0 && py < y1 {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
    let mut label_left: BTreeMap<String, bool> = BTreeMap::new();
    for c in cells.values() {
        if c.rot.rem_euclid(180) != 0 {
            let right_busy = side_busy(c.cx, c.cy, c.hw, c.hh, false, polylines);
            let left_busy = side_busy(c.cx, c.cy, c.hw, c.hh, true, polylines);
            label_left.insert(c.part.designator.clone(), !right_busy && left_busy);
        } else {
            label_left.insert(c.part.designator.clone(), false);
        }
    }
    let junctions = detect_junctions(polylines, circuit, net_rail, net_color, &solved.pin_pos);

    let mut labels = Vec::new();
    for (ni, net) in circuit.nets.iter().enumerate() {
        if !net.named || net_rail[ni].is_some() || net.pins.len() == 1 {
            continue; // dangling nets: the open-circle stub says it all
        }
        let mut best: Option<(f32, (f32, f32), bool)> = None;
        for pts in &polylines[ni] {
            for seg in pts.windows(2) {
                let len = man(seg[0], seg[1]);
                let horizontal = seg[0].1 == seg[1].1;
                if best.is_none_or(|(l, _, _)| len > l) {
                    let mid = ((seg[0].0 + seg[1].0) / 2.0, (seg[0].1 + seg[1].1) / 2.0);
                    best = Some((len, mid, !horizontal));
                }
            }
        }
        if let Some((_, mid, vertical)) = best {
            let at = if vertical {
                (mid.0 + 10.0, mid.1)
            } else {
                (mid.0, mid.1 - 12.0)
            };
            labels.push(NetLabel {
                text: net.name.clone(),
                at,
                anchor_mid: !vertical,
                color: net_color[ni],
                mark: false,
            });
        }
    }

    // ---- marks: explanatory callouts
    let net_index = |name: &str| circuit.nets.iter().position(|n| n.name == name);
    for m in &circuit.marks {
        let Some(ni) = net_index(&m.net) else {
            continue;
        };
        let color = net_color[ni];
        let emphasized = color == ColorRole::Accent;
        let (mut at, anchor_mid) = match &m.at_pin {
            Some(key) => {
                let Some(&pos) = solved.pin_pos.get(key) else {
                    continue;
                };
                let normal = solved.pin_normal.get(key).copied().unwrap_or((0, -1));
                if normal.0 > 0 {
                    // right-facing pin: text beside it, away from the part
                    let at = (pos.0 + 20.0, pos.1 - 6.0);
                    (at, false)
                } else if normal.0 < 0 {
                    // left-facing pin: dangling stubs label left of the open
                    // circle; wired pins label below-right of the node (the
                    // incoming wire runs at pin level)
                    let dangling = circuit.nets.iter().any(|n| {
                        n.pins.len() == 1
                            && n.pins
                                .iter()
                                .any(|p| format!("{}.{}", p.designator, p.pin) == *key)
                    });
                    if dangling {
                        ((pos.0 - 34.0, pos.1 - 6.0), false)
                    } else {
                        // below-right of the node; push out of the part's
                        // right-side label stack when the text would reach it
                        let mut at = (pos.0 + 14.0, pos.1 + 14.0);
                        let w = text_w_bold(&m.text, 13.0);
                        if let Some(at_pin) = &m.at_pin {
                            if let Some(part) = at_pin.split_once('.') {
                                if let Some(c) = cells.get(part.0) {
                                    if at.0 + w > c.cx + c.hw - 4.0 {
                                        at = (c.cx + c.hw + 12.0, c.cy + c.hh + 14.0);
                                    }
                                }
                            }
                        }
                        (at, false)
                    }
                } else {
                    // vertical pin: text beside the wire, never centered on it
                    ((pos.0 + 14.0, pos.1 + normal.1 as f32 * 20.0), false)
                }
            }
            None => {
                // midpoint of the net's longest run, offset further than net labels
                let mut best: Option<(f32, (f32, f32), bool)> = None;
                for pts in &polylines[ni] {
                    for seg in pts.windows(2) {
                        let len = man(seg[0], seg[1]);
                        let horizontal = seg[0].1 == seg[1].1;
                        if best.is_none_or(|(l, _, _)| len > l) {
                            let mid = ((seg[0].0 + seg[1].0) / 2.0, (seg[0].1 + seg[1].1) / 2.0);
                            best = Some((len, mid, !horizontal));
                        }
                    }
                }
                match best {
                    Some((_, mid, vertical)) => {
                        if vertical {
                            ((mid.0 + 14.0, mid.1), false)
                        } else {
                            ((mid.0, mid.1 - 22.0), true)
                        }
                    }
                    None => continue,
                }
            }
        };
        // pin-anchored callouts: slide down past the anchor part's own
        // ref/value/note stack when the text would land on it
        if m.at_pin.is_some() {
            let w = text_w_bold(&m.text, 13.0);
            let part = m
                .at_pin
                .as_deref()
                .and_then(|k| k.split_once('.'))
                .and_then(|(d, _)| cells.get(d));
            if let Some(c) = part {
                let rot_side = c.rot.rem_euclid(180) != 0;
                let rows: Vec<(f32, f32)> = if rot_side {
                    let mut r = vec![(c.cy - 19.0, c.cy + 2.0)];
                    if c.part.value.is_some() {
                        r.push((c.cy + 2.0, c.cy + 22.0));
                    }
                    if c.part.note.is_some() {
                        r.push((c.cy + 22.0, c.cy + 36.0));
                    }
                    r
                } else {
                    let mut r = vec![(c.cy + 10.0, c.cy + 32.0)];
                    if c.part.note.is_some() {
                        r.push((c.cy + 32.0, c.cy + 46.0));
                    }
                    r
                };
                let (col0, col1) = if rot_side {
                    (c.cx + c.hw, c.cx + c.hw + 40.0)
                } else {
                    (c.cx - 60.0, c.cx + 60.0)
                };
                let hit = |at: (f32, f32)| {
                    at.0 < col1 + w
                        && at.0 + w > col0
                        && rows
                            .iter()
                            .any(|(t, b)| at.1 - 13.0 < b + 3.0 && at.1 + 4.0 > t - 3.0)
                };
                let mut n = 0;
                while hit(at) && n < 5 {
                    at.1 += 16.0;
                    n += 1;
                }
            }
        }
        labels.push(NetLabel {
            text: m.text.clone(),
            at,
            anchor_mid,
            color: if emphasized {
                ColorRole::Accent
            } else {
                ColorRole::Ink
            },
            mark: true,
        });
    }

    // ---- text collision avoidance ---------------------------------------
    // Part ref/value/note boxes (mirrors render's label_pos + note offsets).
    // 1) shift a part's whole label stack off wires; 2) nudge marks and net
    // labels off part boxes and each other.
    let overlap = |a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)| {
        a.2 > b.0 && a.0 < b.2 && a.3 > b.1 && a.1 < b.3
    };
    let wire_hits = |b: (f32, f32, f32, f32)| -> bool {
        for pls in polylines {
            for pts in pls {
                for w in pts.windows(2) {
                    let steps = ((w[1].0 - w[0].0).abs() + (w[1].1 - w[0].1).abs()) / 4.0;
                    let n = (steps.ceil() as i32).clamp(1, 2000);
                    for k in 0..=n {
                        let t = k as f32 / n as f32;
                        let px = w[0].0 + (w[1].0 - w[0].0) * t;
                        let py = w[0].1 + (w[1].1 - w[0].1) * t;
                        if px > b.0 && px < b.2 && py > b.1 && py < b.3 {
                            return true;
                        }
                    }
                }
            }
        }
        false
    };
    // boxes for one part's label stack at the given shift
    let part_boxes_at = |c: &Cell, ddy: f32, ddx: f32| -> Vec<(f32, f32, f32, f32)> {
        label_boxes(
            c,
            *label_left.get(&c.part.designator).unwrap_or(&false),
            ddy,
            ddx,
        )
    };
    // 1) part stacks off wires (keep the stack rigid: one shift per part)
    let mut label_dy: BTreeMap<String, f32> = BTreeMap::new();
    let mut label_dx: BTreeMap<String, f32> = BTreeMap::new();
    type TextBox = (f32, f32, f32, f32);
    // rail symbols' name labels: obstacles for every part's stack (designator
    // "" never matches a part, so they always land in `others`)
    let rail_boxes: Vec<(&str, TextBox)> = routed
        .rails
        .iter()
        .map(|r| {
            let (x, y) = r.at;
            let w = text_w(&r.name, 10.0);
            let b = match r.class {
                RailClass::Ground => (x - 16.0, y - 2.0, x + 20.0 + w, y + 16.0),
                RailClass::Power => (x - w / 2.0 - 4.0, y - 19.0, x + w / 2.0 + 4.0, y - 4.0),
            };
            ("", b)
        })
        .collect();
    let all_base: Vec<(&str, TextBox)> = cells
        .values()
        .flat_map(|c| {
            part_boxes_at(c, 0.0, 0.0)
                .into_iter()
                .map(move |b| (c.part.designator.as_str(), b))
        })
        .chain(rail_boxes.iter().copied())
        .collect();
    for c in cells.values() {
        let base = part_boxes_at(c, 0.0, 0.0);
        let others: Vec<(f32, f32, f32, f32)> = all_base
            .iter()
            .filter(|(d, _)| *d != c.part.designator.as_str())
            .map(|(_, b)| *b)
            .collect();
        // only the label stack (boxes[1..]) can collide; the body's own box
        // is a constraint on the stack, never on itself
        let hits = |boxes: &[(f32, f32, f32, f32)]| {
            let (body, stack) = (boxes[0], &boxes[1..]);
            stack.iter().any(|b| wire_hits(*b))
                || stack.iter().any(|b| others.iter().any(|o| overlap(*b, *o)))
                || stack.iter().any(|b| overlap(*b, body))
        };
        // the authored position may sit close to its own body: only wires and
        // foreign boxes force a search
        let forced = base[1..].iter().any(|b| wire_hits(*b))
            || base[1..]
                .iter()
                .any(|b| others.iter().any(|o| overlap(*b, *o)));
        if !forced {
            continue;
        }
        let dys: &[f32] = if c.rot.rem_euclid(180) != 0 {
            &[0.0, 18.0, 36.0, -18.0, -36.0, 54.0, -54.0, 72.0, -72.0]
        } else {
            &[
                0.0, -14.0, 14.0, -28.0, 28.0, -42.0, 42.0, -56.0, 56.0, -70.0, 70.0,
            ]
        };
        let dxs: &[f32] = if c.rot.rem_euclid(180) != 0 {
            &[0.0, 12.0, 26.0, 40.0]
        } else {
            &[0.0, 14.0, 30.0, 46.0]
        };
        'search: for &ddx in dxs {
            for &ddy in dys {
                let boxes = part_boxes_at(c, ddy, ddx);
                if boxes.iter().all(|b| b.0 >= 0.0) && !hits(&boxes) {
                    label_dy.insert(c.part.designator.clone(), ddy);
                    label_dx.insert(c.part.designator.clone(), ddx);
                    break 'search;
                }
            }
        }
    }
    // round 2: others moved since round 1 — re-evaluate against their final
    // boxes so simultaneous shifts cannot collide
    let all_final: Vec<(&str, TextBox)> = cells
        .values()
        .flat_map(|c| {
            let ddy = label_dy.get(&c.part.designator).copied().unwrap_or(0.0);
            let ddx = label_dx.get(&c.part.designator).copied().unwrap_or(0.0);
            part_boxes_at(c, ddy, ddx)
                .into_iter()
                .map(move |b| (c.part.designator.as_str(), b))
        })
        .chain(rail_boxes.iter().copied())
        .collect();
    for c in cells.values() {
        let cur = (
            label_dy.get(&c.part.designator).copied().unwrap_or(0.0),
            label_dx.get(&c.part.designator).copied().unwrap_or(0.0),
        );
        let base = part_boxes_at(c, cur.0, cur.1);
        let others: Vec<(f32, f32, f32, f32)> = all_final
            .iter()
            .filter(|(d, _)| *d != c.part.designator.as_str())
            .map(|(_, b)| *b)
            .collect();
        let hits = |boxes: &[(f32, f32, f32, f32)]| {
            let (body, stack) = (boxes[0], &boxes[1..]);
            stack.iter().any(|b| wire_hits(*b))
                || stack.iter().any(|b| others.iter().any(|o| overlap(*b, *o)))
                || stack.iter().any(|b| overlap(*b, body))
        };
        let forced = base[1..].iter().any(|b| wire_hits(*b))
            || base[1..]
                .iter()
                .any(|b| others.iter().any(|o| overlap(*b, *o)));
        if !forced {
            continue;
        }
        let dys: &[f32] = if c.rot.rem_euclid(180) != 0 {
            &[0.0, 18.0, 36.0, -18.0, -36.0, 54.0, -54.0, 72.0, -72.0]
        } else {
            &[
                0.0, -14.0, 14.0, -28.0, 28.0, -42.0, 42.0, -56.0, 56.0, -70.0, 70.0,
            ]
        };
        let dxs: &[f32] = if c.rot.rem_euclid(180) != 0 {
            &[0.0, 12.0, 26.0, 40.0]
        } else {
            &[0.0, 14.0, 30.0, 46.0]
        };
        'search2: for &ddx in dxs {
            for &ddy in dys {
                let boxes = part_boxes_at(c, ddy, ddx);
                if boxes.iter().all(|b| b.0 >= 0.0) && !hits(&boxes) {
                    label_dy.insert(c.part.designator.clone(), ddy);
                    label_dx.insert(c.part.designator.clone(), ddx);
                    break 'search2;
                }
            }
        }
    }
    // 2) marks and net labels off part boxes and each other
    let mut placed: Vec<(f32, f32, f32, f32)> = cells
        .values()
        .flat_map(|c| {
            let ddy = label_dy.get(&c.part.designator).copied().unwrap_or(0.0);
            let ddx = label_dx.get(&c.part.designator).copied().unwrap_or(0.0);
            part_boxes_at(c, ddy, ddx)
        })
        .collect();
    // rail symbols and their name labels are text too (see render: ground
    // name right of the bars, power name above the bar)
    for r in &routed.rails {
        let (x, y) = r.at;
        let w = text_w(&r.name, 10.0);
        match r.class {
            RailClass::Ground => placed.push((x - 16.0, y - 2.0, x + 20.0 + w, y + 16.0)),
            RailClass::Power => {
                placed.push((x - w / 2.0 - 4.0, y - 19.0, x + w / 2.0 + 4.0, y - 4.0))
            }
        }
    }
    for lbl in labels.iter_mut() {
        let w = if lbl.mark {
            text_w_bold(&lbl.text, 13.0)
        } else {
            text_w(&lbl.text, 11.0)
        };
        let mid = lbl.anchor_mid;
        let box_of = |ax: f32, ay: f32| {
            if mid {
                (ax - w / 2.0 - 3.0, ay - 8.0, ax + w / 2.0 + 3.0, ay + 11.0)
            } else {
                (ax - 3.0, ay - 8.0, ax + w + 3.0, ay + 11.0)
            }
        };
        let (mut ax, mut ay) = (lbl.at.0, lbl.at.1);
        let overlaps = |b: (f32, f32, f32, f32)| {
            placed.iter().any(|p| overlap(b, *p)) || (lbl.mark && wire_hits(b))
        };
        if overlaps(box_of(ax, ay)) {
            const CANDS: [(f32, f32); 34] = [
                (0.0, 16.0),
                (0.0, -16.0),
                (0.0, 32.0),
                (0.0, -32.0),
                (0.0, 48.0),
                (0.0, -48.0),
                (18.0, 0.0),
                (-18.0, 0.0),
                (36.0, 0.0),
                (-36.0, 0.0),
                (0.0, 64.0),
                (0.0, -64.0),
                (0.0, 80.0),
                (0.0, -80.0),
                (54.0, 0.0),
                (-54.0, 0.0),
                (72.0, 0.0),
                (-72.0, 0.0),
                (18.0, 16.0),
                (36.0, 16.0),
                (54.0, 16.0),
                (18.0, -16.0),
                (36.0, -16.0),
                (54.0, -16.0),
                (72.0, 16.0),
                (72.0, -16.0),
                (0.0, 96.0),
                (0.0, -96.0),
                (0.0, 112.0),
                (0.0, -112.0),
                (90.0, 0.0),
                (-90.0, 0.0),
                (108.0, 16.0),
                (-108.0, 16.0),
            ];
            // first fully clean candidate wins; otherwise the least-colliding
            // one that is still wire-free. A candidate that lands on a wire is
            // never taken, and neither is any move when every candidate does.
            let area = |b: (f32, f32, f32, f32), p: (f32, f32, f32, f32)| {
                (b.2.min(p.2) - b.0.max(p.0)).max(0.0) * (b.3.min(p.3) - b.1.max(p.1)).max(0.0)
            };
            let mut best: Option<(f32, (f32, f32))> = None;
            for (ddx, ddy) in CANDS.iter() {
                let nb = box_of(ax + ddx, ay + ddy);
                if lbl.mark && wire_hits(nb) {
                    continue;
                }
                let penalty: f32 = placed.iter().map(|p| area(nb, *p)).sum();
                if best.is_none_or(|(bp, _)| penalty < bp) {
                    best = Some((penalty, (*ddx, *ddy)));
                }
                if penalty == 0.0 {
                    break;
                }
            }
            let clean = best.is_some_and(|(p, _)| p == 0.0);
            if !clean && lbl.mark {
                // every preset candidate collides: scan a 16px raster for the
                // nearest free spot (nearest by Manhattan distance, first hit
                // wins ties, so the choice stays deterministic)
                let mut near: Option<(f32, (f32, f32))> = None;
                for iy in -10..=10 {
                    for ix in -10..=10 {
                        let (ddx, ddy) = (ix as f32 * 16.0, iy as f32 * 16.0);
                        let nb = box_of(ax + ddx, ay + ddy);
                        if wire_hits(nb) || placed.iter().any(|p| overlap(nb, *p)) {
                            continue;
                        }
                        let d = ddx.abs() + ddy.abs();
                        if near.is_none_or(|(bd, _)| d < bd) {
                            near = Some((d, (ddx, ddy)));
                        }
                    }
                }
                best = near.map(|(_, c)| (0.0, c));
            }
            if let Some((_, (ddx, ddy))) = best {
                ax += ddx;
                ay += ddy;
            }
        }
        lbl.at.0 = ax;
        lbl.at.1 = ay;
        placed.push(box_of(ax, ay));
    }

    // ---- canvas growth: labels must not clip at the right or bottom edge
    // (bold 13px marks run ~9% wider than the plain-text estimate)
    let mut width = solved.width;
    let mut height = solved.height;
    for lbl in &labels {
        let w = if lbl.mark {
            text_w_bold(&lbl.text, 13.0)
        } else {
            text_w(&lbl.text, 11.0)
        };
        let x1 = if lbl.anchor_mid {
            lbl.at.0 + w / 2.0
        } else {
            lbl.at.0 + w
        };
        width = width.max(x1 + 16.0);
        height = height.max(lbl.at.1 + 16.0);
    }
    for c in cells.values() {
        let ddy = label_dy.get(&c.part.designator).copied().unwrap_or(0.0);
        let ddx = label_dx.get(&c.part.designator).copied().unwrap_or(0.0);
        for b in part_boxes_at(c, ddy, ddx) {
            width = width.max(b.2 + 12.0);
            height = height.max(b.3 + 12.0);
        }
    }

    // whole pixels: viewBox sizes stay readable, labels never clip
    let width = width.ceil();
    let height = height.ceil();

    Annotation {
        hops,
        junctions,
        labels,
        width,
        height,
        label_left,
        label_dx,
        label_dy,
    }
}

pub const HOP_R: f32 = 6.0;

fn compute_hops(wires: &[Wire]) -> Vec<Hop> {
    #[derive(Clone, Copy)]
    struct Seg {
        wire: usize,
        a: (f32, f32),
        b: (f32, f32),
        vertical: bool,
    }
    let mut segs = Vec::new();
    for (wi, w) in wires.iter().enumerate() {
        for s in w.pts.windows(2) {
            let (a, b) = (s[0], s[1]);
            let vertical = a.0 == b.0 && a.1 != b.1;
            let horizontal = a.1 == b.1 && a.0 != b.0;
            if vertical || horizontal {
                segs.push(Seg {
                    wire: wi,
                    a,
                    b,
                    vertical,
                });
            }
        }
    }

    let mut out: Vec<Hop> = Vec::new();
    for (i, &s) in segs.iter().enumerate() {
        for &t in &segs[i + 1..] {
            if wires[s.wire].net == wires[t.wire].net {
                continue; // same net = connection, not a crossing
            }
            let (v, h) = if s.vertical && !t.vertical {
                (s, t)
            } else if t.vertical && !s.vertical {
                (t, s)
            } else {
                continue; // parallel, or non-manhattan (none emitted)
            };
            let (x, y) = (v.a.0, h.a.1);
            let in_v = y >= v.a.1.min(v.b.1) && y <= v.a.1.max(v.b.1);
            let in_h = x >= h.a.0.min(h.b.0) && x <= h.a.0.max(h.b.0);
            if !in_v || !in_h {
                continue;
            }
            // room to arc: crossing must not sit at the very end of a segment
            let room_v = (y - v.a.1).abs() > HOP_R + 1.0 && (y - v.b.1).abs() > HOP_R + 1.0;
            let room_h = (x - h.a.0).abs() > HOP_R + 1.0 && (x - h.b.0).abs() > HOP_R + 1.0;
            let hop = if room_v {
                v.wire
            } else if room_h {
                h.wire
            } else {
                continue; // corner-to-corner touch: draw plain
            };
            if !out.iter().any(|h| h.wire == hop && h.at == (x, y)) {
                out.push(Hop {
                    wire: hop,
                    at: (x, y),
                });
            }
        }
    }
    out.sort_by(|a, b| {
        a.wire
            .cmp(&b.wire)
            .then(a.at.0.partial_cmp(&b.at.0).unwrap())
            .then(a.at.1.partial_cmp(&b.at.1).unwrap())
    });
    out
}

fn on_seg(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> bool {
    if a.0 == b.0 {
        p.0 == a.0 && p.1 >= a.1.min(b.1) && p.1 <= a.1.max(b.1)
    } else if a.1 == b.1 {
        p.1 == a.1 && p.0 >= a.0.min(b.0) && p.0 <= a.0.max(b.0)
    } else {
        false
    }
}

/// Junction dots: where 3+ same-net wire ends meet, where a wire ends on
/// another same-net run, and where same-net segments cross.
fn detect_junctions(
    polylines: &[Vec<Vec<(f32, f32)>>],
    circuit: &Circuit,
    net_rail: &[Option<RailClass>],
    net_color: &[ColorRole],
    pin_pos: &BTreeMap<String, (f32, f32)>,
) -> Vec<Junction> {
    let mut out: BTreeSet<((u32, u32), usize)> = BTreeSet::new();
    let mut pin_dots: BTreeSet<((u32, u32), usize)> = BTreeSet::new();
    let snap = |p: (f32, f32)| ((p.0 as i32).max(0) as u32, (p.1 as i32).max(0) as u32);
    let _ = circuit;
    for (ni, pls) in polylines.iter().enumerate() {
        if pls.is_empty() {
            continue;
        }
        if net_rail[ni] == Some(RailClass::Ground) {
            // ground nets: dots where wires converge on the common point
            let mut counts: BTreeMap<(u32, u32), usize> = BTreeMap::new();
            for pts in pls {
                for e in [pts.first().copied(), pts.last().copied()]
                    .into_iter()
                    .flatten()
                {
                    *counts.entry(snap(e)).or_insert(0) += 1;
                }
            }
            for (pt, cnt) in counts {
                if cnt >= 2 {
                    out.insert((pt, ni));
                }
            }
            // ground T-joins (a route ending mid-bus) and crossings need dots
            // too: fall through to the generic rules below
        }
        let mut segs: Vec<((f32, f32), (f32, f32))> = Vec::new();
        for pts in pls {
            for w in pts.windows(2) {
                segs.push((w[0], w[1]));
            }
        }
        // pin points of this net
        let pin_pts: Vec<(f32, f32)> = circuit.nets[ni]
            .pins
            .iter()
            .filter_map(|p| pin_pos.get(&format!("{}.{}", p.designator, p.pin)).copied())
            .collect();
        // >=3 wire ends meeting at any point of this net => dot (a pin with
        // 2 wires is handled below; 3+ ends at a free point is a star join)
        let mut end_counts: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for pts in pls {
            for e in [pts.first().copied(), pts.last().copied()]
                .into_iter()
                .flatten()
            {
                *end_counts.entry(snap(e)).or_insert(0) += 1;
            }
        }
        for (pt, cnt) in end_counts {
            if cnt >= 3 {
                out.insert((pt, ni));
            }
        }
        // count wire ends at each pin: >=2 wires at a pin => dot
        for &pp in &pin_pts {
            let ends = pls
                .iter()
                .filter(|pts| {
                    let a = pts.first().copied();
                    let b = pts.last().copied();
                    a == Some(pp) || b == Some(pp)
                })
                .count();
            if ends >= 2 {
                out.insert((snap(pp), ni));
                pin_dots.insert((snap(pp), ni));
            }
        }
        // non-pin endpoint lying on another same-net segment => dot (branch)
        for pts in pls {
            for e in [pts.first().copied(), pts.last().copied()]
                .into_iter()
                .flatten()
            {
                if pin_pts.contains(&e) {
                    continue;
                }
                for &(a, b) in &segs {
                    if a == e || b == e {
                        continue; // own endpoint
                    }
                    if on_seg(e, a, b) {
                        out.insert((snap(e), ni));
                        break;
                    }
                }
            }
        }
        // same-net perpendicular crossings => dot (but not where segments
        // merely touch at a shared corner — that is one continuous wire)
        for i in 0..segs.len() {
            for j in (i + 1)..segs.len() {
                let (a1, a2) = segs[i];
                let (b1, b2) = segs[j];
                if a1 == b1 || a1 == b2 || a2 == b1 || a2 == b2 {
                    continue;
                }
                let a_h = a1.1 == a2.1 && a1.0 != a2.0;
                let b_v = b1.0 == b2.0 && b1.1 != b2.1;
                let (h, v) = if a_h && b_v {
                    (segs[i], segs[j])
                } else if b1.1 == b2.1 && b1.0 != b2.0 && a1.0 == a2.0 && a1.1 != a2.1 {
                    (segs[j], segs[i])
                } else {
                    continue;
                };
                let hx = (h.0.0.min(h.1.0)..=h.0.0.max(h.1.0)).contains(&v.0.0);
                let hy = (v.0.1.min(v.1.1)..=v.0.1.max(v.1.1)).contains(&h.0.1);
                if hx && hy {
                    out.insert((snap((v.0.0, h.0.1)), ni));
                }
            }
        }
    }
    // a pin dot right next to a same-net branch/crossing dot is redundant
    // (the branch dot already marks the junction) — drop the pin dot
    let non_pin: Vec<((u32, u32), usize)> = out
        .iter()
        .copied()
        .filter(|e| !pin_dots.contains(e))
        .collect();
    out.retain(|&(pt, ni)| {
        !pin_dots.contains(&(pt, ni))
            || !non_pin.iter().any(|&(pt2, ni2)| {
                ni == ni2 && (pt.0.abs_diff(pt2.0) as i32 + pt.1.abs_diff(pt2.1) as i32) <= 16
            })
    });
    out.into_iter()
        .map(|(s, ni)| Junction {
            at: (s.0 as f32, s.1 as f32),
            color: net_color[ni],
        })
        .collect()
}

#[cfg(test)]
mod hop_tests {
    use super::*;

    fn wire(net: usize, pts: Vec<(f32, f32)>) -> Wire {
        Wire {
            net,
            color: ColorRole::Ink,
            pts,
            arrow: false,
        }
    }

    #[test]
    fn vertical_hops_over_horizontal_across_nets() {
        let wires = vec![
            wire(0, vec![(0.0, 0.0), (100.0, 0.0)]), // horizontal net a
            wire(1, vec![(50.0, -50.0), (50.0, 50.0)]), // vertical net b
        ];
        let hops = compute_hops(&wires);
        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].wire, 1, "vertical wire hops");
        assert_eq!(hops[0].at, (50.0, 0.0));
    }

    #[test]
    fn same_net_crossing_gets_no_hop() {
        let wires = vec![
            wire(0, vec![(0.0, 0.0), (100.0, 0.0)]),
            wire(0, vec![(50.0, -50.0), (50.0, 50.0)]),
        ];
        assert!(compute_hops(&wires).is_empty());
    }

    #[test]
    fn no_hop_without_room_at_segment_end() {
        let wires = vec![
            wire(0, vec![(0.0, 0.0), (100.0, 0.0)]),
            wire(1, vec![(50.0, 0.0), (50.0, 50.0)]), // starts exactly on the other wire
        ];
        let hops = compute_hops(&wires);
        assert!(
            hops.iter().all(|h| h.wire == 0),
            "horizontal must hop instead, got {hops:?}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang;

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

    #[test]
    fn mark_nudged_off_part_labels() {
        // free mark on a net whose label midpoint lands on R1's value text
        let src = r#"
circuit "collide"
vsource V1 5V
resistor R1 10k
net a: V1.+ R1.1
net b: V1.- R1.2
place R1 at 4 1
mark a "callout"
"#;
        let (c, diags) = lang::parse(src);
        assert!(
            diags.iter().all(|d| d.severity != Severity::Error),
            "{diags:?}"
        );
        let l = schedule(&c).unwrap();
        // no mark may overlap any part's ref/value text box
        for m in l.labels.iter().filter(|m| m.mark) {
            let w = crate::layout::text_w(&m.text, 13.0);
            let mbox = if m.anchor_mid {
                (
                    m.at.0 - w / 2.0,
                    m.at.1 - 8.0,
                    m.at.0 + w / 2.0,
                    m.at.1 + 11.0,
                )
            } else {
                (m.at.0, m.at.1 - 8.0, m.at.0 + w, m.at.1 + 11.0)
            };
            for p in &l.parts {
                let sym = crate::symbols::lookup(&p.ty).unwrap();
                for kind in [
                    crate::symbols::LabelKind::Ref,
                    crate::symbols::LabelKind::Value,
                ] {
                    let text = match kind {
                        crate::symbols::LabelKind::Ref => p.designator.clone(),
                        crate::symbols::LabelKind::Value => p.value.clone().unwrap_or_default(),
                    };
                    if text.is_empty() {
                        continue;
                    }
                    let ((ax, ay), align) =
                        crate::symbols::label_anchor(sym, p.rot, p.cx, p.cy, p.hw, kind);
                    let (ax, ay) = (ax + p.label_dx, ay + p.label_dy);
                    let w = crate::layout::text_w(&text, 11.0);
                    let (x0, x1) = match align {
                        crate::symbols::Align::Start => (ax, ax + w),
                        crate::symbols::Align::End => (ax - w, ax),
                        crate::symbols::Align::Mid => (ax - w / 2.0, ax + w / 2.0),
                    };
                    let pbox = (x0, ay - 8.0, x1, ay + 13.0);
                    let clear = mbox.2 <= pbox.0
                        || mbox.0 >= pbox.2
                        || mbox.3 <= pbox.1
                        || mbox.1 >= pbox.3;
                    assert!(
                        clear,
                        "mark {:?} at {:?} overlaps {} {} box {pbox:?}",
                        m.text, m.at, p.designator, text
                    );
                }
            }
        }
    }
}
