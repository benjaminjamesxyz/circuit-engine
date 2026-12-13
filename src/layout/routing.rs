//! Pass 7 of the scheduler: wires.
//!
//! Ground nets route to a single common ground point (one symbol hosted by
//! the bottom-most pin). Source-driven power nets route as ordinary colored
//! wires; sourceless power taps draw per-pin bars. Everything else routes an
//! MST between its pins with flow arrows, and single-pin nets become
//! dangling stubs.

use super::placement::{Solved, net_has_source};
use super::*;
use crate::route::{CELL, Grid};

const RAIL_STUB: f32 = 30.0;

/// Routed wires plus everything the annotation pass needs from them.
pub(crate) struct Routed {
    pub wires: Vec<Wire>,
    pub rails: Vec<RailSym>,
    pub danglings: Vec<Dangling>,
    /// per-net polylines, indexed like `Circuit::nets`
    pub polylines: Vec<Vec<Vec<(f32, f32)>>>,
    pub warnings: Vec<String>,
}

/// Pin whose position equals `pt` on this net — its facing normal.
fn normal_for_pt(
    net: &Net,
    pt: (f32, f32),
    pin_pos: &BTreeMap<String, (f32, f32)>,
    pin_normal: &BTreeMap<String, (i32, i32)>,
) -> (i32, i32) {
    for p in &net.pins {
        let key = format!("{}.{}", p.designator, p.pin);
        if pin_pos.get(&key) == Some(&pt) {
            return pin_normal.get(&key).copied().unwrap_or((1, 0));
        }
    }
    (1, 0)
}

fn cmp_pt(a: &(f32, f32), b: &(f32, f32)) -> std::cmp::Ordering {
    a.0.partial_cmp(&b.0)
        .unwrap()
        .then(a.1.partial_cmp(&b.1).unwrap())
}

pub(crate) fn run(solved: &Solved) -> Routed {
    let circuit = solved.circuit;
    let net_rail = &solved.net_rail;
    let cells = &solved.cells;
    let net_color = &solved.net_color;
    let pin_pos = &solved.pin_pos;
    let pin_normal = &solved.pin_normal;
    let flow_of = &solved.flow_of;
    let (width, height) = (solved.width, solved.height);
    // ---- pass 7: routing
    let mut grid = Grid::new(width, height);
    let mut warnings: Vec<String> = Vec::new();
    for cell in cells.values() {
        grid.block_box(cell.cx, cell.cy, cell.hw, cell.hh);
        // label stacks are soft obstacles: a wire may cross text only when no
        // comparably short detour exists
        for b in super::annotate::label_boxes(cell, false, 0.0, 0.0)
            .into_iter()
            .skip(1)
        {
            grid.soft_box(b.0, b.1, b.2, b.3);
        }
    }
    for pos in pin_pos.values() {
        grid.unblock(pos.0, pos.1);
    }

    let mut wires: Vec<Wire> = Vec::new();
    let mut rails: Vec<RailSym> = Vec::new();
    let mut danglings: Vec<Dangling> = Vec::new();
    // rail symbol + its name label are obstacles for every later net
    let claim_rail = |grid: &mut Grid, at: (f32, f32), class: RailClass, name: &str| {
        let (x, y) = at;
        let w = super::text_w(name, 10.0);
        match class {
            RailClass::Ground => {
                grid.block_box(x, y + 5.0, 16.0, 7.0);
                grid.soft_box(x + 16.0, y, x + 22.0 + w, y + 16.0);
            }
            RailClass::Power => {
                grid.block_box(x, y, 16.0, 3.0);
                grid.soft_box(x - w / 2.0 - 4.0, y - 20.0, x + w / 2.0 + 4.0, y - 5.0);
            }
        }
    };
    // per-net polylines for junction analysis
    let mut polylines: Vec<Vec<Vec<(f32, f32)>>> = vec![Vec::new(); circuit.nets.len()];

    for (ni, net) in circuit.nets.iter().enumerate() {
        let color = net_color[ni];
        let pin_key = |p: &PinRef| format!("{}.{}", p.designator, p.pin);
        let mut pts_list: Vec<(Vec<(f32, f32)>, bool)> = Vec::new();

        if net_rail[ni] == Some(RailClass::Ground) && net.pins.len() >= 2 {
            // (common ground point below)
            // single common ground point: one symbol at the bottom-most pin,
            // every other ground pin wired to it
            let mut pins: Vec<&PinRef> = net.pins.iter().collect();
            pins.sort_by(|a, b| {
                let pa = pin_pos.get(&pin_key(a)).copied().unwrap_or((0.0, 0.0));
                let pb = pin_pos.get(&pin_key(b)).copied().unwrap_or((0.0, 0.0));
                pa.1.partial_cmp(&pb.1)
                    .or(pa.0.partial_cmp(&pb.0))
                    .or(Some(pin_key(a).cmp(&pin_key(b))))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let common = *pins.last().unwrap();
            let ckey = pin_key(common);
            let Some(&cfrom) = pin_pos.get(&ckey) else {
                continue;
            };
            let cnormal = pin_normal.get(&ckey).copied().unwrap_or((0, 1));
            // a signal_ground part hosts the symbol itself: attach at its pin,
            // glyph hangs below, no extra rail symbol
            let part_hosted = cells
                .get(common.designator.as_str())
                .is_some_and(|c| c.sym.name == "signal_ground");
            let rail_at = if part_hosted {
                cfrom
            } else {
                // find the symbol point below the common pin (beside as fallback)
                let mut found: Option<(f32, f32)> = None;
                for dx in [0.0f32, -40.0, 40.0] {
                    let x = cfrom.0 + dx;
                    let mut ty = cfrom.1 + RAIL_STUB;
                    let mut g2 = 0;
                    while g2 < 8 && (grid.blocked(x, ty) || grid.blocked(x, ty + 14.0)) {
                        ty += CELL;
                        g2 += 1;
                    }
                    if g2 < 8 {
                        found = Some((x, ty));
                        break;
                    }
                }
                let Some(rail_at) = found else {
                    warnings.push(format!(
                        "ground net {} found no free space for its symbol",
                        net.name
                    ));
                    continue;
                };
                rail_at
            };
            // common pin's own stub (none when the part hosts the symbol)
            if rail_at != cfrom {
                let pts = grid
                    .route(cfrom, cnormal, rail_at, (0, 0), ni as i32)
                    .unwrap_or_else(|| vec![cfrom, rail_at]);
                grid.commit(&pts, ni as i32);
                pts_list.push((pts, false));
            }
            // every other ground pin routes to the common point, approaching
            // along the bus level (horizontally) so no route ever crosses the
            // hanging symbol from below
            for pref in pins {
                if pref.designator == common.designator && pref.pin == common.pin {
                    continue;
                }
                let key = pin_key(pref);
                let Some(&from) = pin_pos.get(&key) else {
                    continue;
                };
                let normal = pin_normal.get(&key).copied().unwrap_or((0, 1));
                // prefer arriving traveling toward the symbol from the pin's side
                let dirs: [(i32, i32); 3] = if from.0 <= cfrom.0 {
                    [(1, 0), (-1, 0), (0, 0)]
                } else {
                    [(-1, 0), (1, 0), (0, 0)]
                };
                let pts = dirs
                    .iter()
                    .find_map(|d| grid.route(from, normal, rail_at, *d, ni as i32))
                    .unwrap_or_else(|| grid.fallback(from, rail_at));
                grid.commit(&pts, ni as i32);
                pts_list.push((pts, false));
            }
            if !part_hosted {
                rails.push(RailSym {
                    class: RailClass::Ground,
                    at: rail_at,
                    name: net.name.clone(),
                    color,
                });
                claim_rail(&mut grid, rail_at, RailClass::Ground, &net.name);
            }
        } else if net_rail[ni] == Some(RailClass::Ground)
            || net_rail[ni] == Some(RailClass::Power) && !net_has_source(cells, net)
        {
            // per-pin rail symbols: single-pin grounds, and power taps with no
            // driving source (multi-voltage diagrams stay neat). Power nets
            // WITH a source fall through and route as ordinary wires.
            for pref in &net.pins {
                let key = pin_key(pref);
                let Some(&from) = pin_pos.get(&key) else {
                    continue;
                };
                let normal = pin_normal.get(&key).copied().unwrap_or((0, 1));
                let class = net_rail[ni].unwrap();
                let dy: f32 = match class {
                    RailClass::Ground => 1.0,
                    RailClass::Power => -1.0,
                };
                // try straight down/up first, then beside the part; the glyph
                // needs ~14px of clearance beyond the attach point
                let mut found: Option<(f32, f32)> = None;
                for dx in [0.0f32, -40.0, 40.0] {
                    let x = from.0 + dx;
                    let mut ty = from.1 + dy * RAIL_STUB;
                    let mut g2 = 0;
                    while g2 < 8 && (grid.blocked(x, ty) || grid.blocked(x, ty + dy * 14.0)) {
                        ty += dy * CELL;
                        g2 += 1;
                    }
                    if g2 < 8 {
                        found = Some((x, ty));
                        break;
                    }
                }
                let (to, guard) = match found {
                    Some(pt) => (pt, 0),
                    None => {
                        // deep scan fallback
                        let mut ty = from.1 + dy * RAIL_STUB;
                        let mut g2 = 0;
                        while grid.blocked(from.0, ty) && g2 < 24 {
                            ty += dy * CELL;
                            g2 += 1;
                        }
                        ((from.0, ty), g2)
                    }
                };
                if guard >= 24 {
                    warnings.push(format!(
                        "rail for {}.{} (net {}) found no free space below/above",
                        pref.designator, pref.pin, net.name
                    ));
                }
                let arrival = (0, dy as i32);
                let pts = grid
                    .route(from, normal, to, arrival, ni as i32)
                    .unwrap_or_else(|| vec![from, to]);
                grid.commit(&pts, ni as i32);
                rails.push(RailSym {
                    class,
                    at: to,
                    name: net.name.clone(),
                    color,
                });
                claim_rail(&mut grid, to, class, &net.name);
                pts_list.push((pts, false));
            }
        } else if net.pins.len() == 1 {
            // dangling stub
            let key = pin_key(&net.pins[0]);
            if let (Some(&from), Some(&normal)) = (pin_pos.get(&key), pin_normal.get(&key)) {
                let to = (
                    from.0 + normal.0 as f32 * 20.0,
                    from.1 + normal.1 as f32 * 20.0,
                );
                danglings.push(Dangling { from, to, color });
                pts_list.push((vec![from, to], false));
            }
        } else {
            // MST over pins, route each edge
            let mut order: Vec<((f32, f32), String)> = net
                .pins
                .iter()
                .filter_map(|p| pin_pos.get(&pin_key(p)).map(|pos| (*pos, pin_key(p))))
                .collect();
            order.sort_by(|a, b| cmp_pt(&a.0, &b.0));
            let n = order.len();
            let flowed = flow_of.get(&ni).copied().unwrap_or((false, false));
            let pin_index = |key: &str| -> i32 {
                net.pins
                    .iter()
                    .position(|p| pin_key(p) == key)
                    .map(|i| i as i32)
                    .unwrap_or(i32::MAX)
            };
            let mut in_tree = vec![false; n];
            in_tree[0] = true;
            let mut tree_count = 1;
            while tree_count < n {
                let mut best: Option<(f32, usize, usize)> = None;
                for t in 0..n {
                    if !in_tree[t] {
                        continue;
                    }
                    for u in 0..n {
                        if in_tree[u] {
                            continue;
                        }
                        let dd = man(order[t].0, order[u].0);
                        if best.is_none_or(|(bd, _, _)| dd < bd) {
                            best = Some((dd, t, u));
                        }
                    }
                }
                let Some((_, t, u)) = best else { break };
                in_tree[u] = true;
                tree_count += 1;
                let (from, from_key) = (order[t].0, order[t].1.clone());
                let (to, to_key) = (order[u].0, order[u].1.clone());
                let from_dir = normal_for_pt(net, from, pin_pos, pin_normal);
                let to_dir = normal_for_pt(net, to, pin_pos, pin_normal);
                let mut pts = grid
                    .route(from, from_dir, to, (-to_dir.0, -to_dir.1), ni as i32)
                    .unwrap_or_else(|| grid.fallback(from, to));
                grid.commit(&pts, ni as i32);
                // flow arrows follow declaration order; `reverse` flips
                let mut arrow = flowed.0;
                if flowed.0 {
                    let dir_fwd = pin_index(&from_key) < pin_index(&to_key);
                    if dir_fwd == flowed.1 {
                        pts.reverse();
                    }
                } else {
                    arrow = false;
                }
                pts_list.push((pts, arrow));
            }
        }
        for (pts, arrow) in pts_list {
            polylines[ni].push(pts.clone());
            wires.push(Wire {
                net: ni,
                color,
                pts,
                arrow,
            });
        }
    }

    Routed {
        wires,
        rails,
        danglings,
        polylines,
        warnings,
    }
}
