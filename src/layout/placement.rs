//! Passes 1–6.5 of the scheduler: resolve symbols, classify rails, assign
//! columns (layering) and rows (spanning tree), apply hints and orientation,
//! pack columns/rows, refine placement, and compute pin/color tables.
//!
//! To add a placement behaviour (e.g. a new alignment rule), extend
//! [`place`] — each `// ---- pass N` block is one deterministic step.

use super::*;
use crate::symbols::{self, Symbol};
use std::collections::{BTreeMap, BTreeSet};

/// Everything downstream passes need after placement settles.
pub(crate) struct Solved<'a> {
    pub circuit: &'a Circuit,
    pub cells: BTreeMap<String, Cell<'a>>,
    pub net_rail: Vec<Option<RailClass>>,
    pub net_color: Vec<ColorRole>,
    pub pin_pos: BTreeMap<String, (f32, f32)>,
    pub pin_normal: BTreeMap<String, (i32, i32)>,
    pub flow_of: BTreeMap<usize, (bool, bool)>,
    pub width: f32,
    pub height: f32,
}

pub(crate) fn rotated_dims(sym: &Symbol, rot: i32) -> (f32, f32) {
    match rot.rem_euclid(180) {
        90 => (sym.hh * 2.0, sym.hw * 2.0),
        _ => (sym.hw * 2.0, sym.hh * 2.0),
    }
}

/// True when a source-type part (battery/vsource/isource) drives this net —
/// such power nets route as wires; sourceless taps get power symbols.
pub(crate) fn net_has_source(cells: &BTreeMap<String, Cell>, net: &Net) -> bool {
    const SRC: [&str; 3] = ["battery", "vsource", "isource"];
    net.pins.iter().any(|p| {
        cells
            .get(&p.designator)
            .is_some_and(|c| SRC.contains(&c.part.ty.to_ascii_lowercase().as_str()))
    })
}

pub(crate) fn place(circuit: &Circuit) -> Result<Solved<'_>, String> {
    // ---- resolve symbols
    let mut cells: BTreeMap<String, Cell> = BTreeMap::new();
    for part in &circuit.parts {
        let sym =
            symbols::lookup(&part.ty).ok_or_else(|| format!("unknown part type `{}`", part.ty))?;
        let d = part.designator.clone();
        cells.insert(
            d,
            Cell {
                part,
                sym,
                col: 0,
                row: 0,
                rot: 0,
                cx: 0.0,
                cy: 0.0,
                hw: sym.hw,
                hh: sym.hh,
            },
        );
    }

    // ---- pass 1: rail classification
    let net_rail: Vec<Option<RailClass>> = circuit.nets.iter().map(|n| n.rail_class()).collect();

    // ---- pin -> net index
    let mut pin_net: BTreeMap<String, usize> = BTreeMap::new();
    for (ni, net) in circuit.nets.iter().enumerate() {
        for p in &net.pins {
            pin_net.insert(format!("{}.{}", p.designator, p.pin), ni);
        }
    }

    // ---- pass 2: layering (columns) — longest-path relaxation from sources
    let seed_types = ["battery", "vsource", "isource"];
    let mut layer: BTreeMap<String, u32> = BTreeMap::new();
    let mut seeds: BTreeSet<String> = BTreeSet::new();
    for (d, c) in &cells {
        if seed_types.contains(&c.part.ty.to_ascii_lowercase().as_str()) {
            layer.insert(d.clone(), 0);
            seeds.insert(d.clone());
        }
    }
    if layer.is_empty() {
        if let Some(first) = circuit.parts.first() {
            layer.insert(first.designator.clone(), 0);
        }
    }
    // undirected adjacency over non-rail nets
    let mut links: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (ni, net) in circuit.nets.iter().enumerate() {
        if net_rail[ni].is_some() {
            continue;
        }
        let parts: BTreeSet<&str> = net.pins.iter().map(|p| p.designator.as_str()).collect();
        for a in &parts {
            for b in &parts {
                if a != b {
                    links
                        .entry((*a).to_string())
                        .or_default()
                        .insert((*b).to_string());
                }
            }
        }
    }
    let mut queue: Vec<String> = layer.keys().cloned().collect();
    // min-distance fixpoint (monotone decreasing — immune to feedback cycles)
    while let Some(d) = queue.pop() {
        let l = layer[&d];
        if let Some(nb) = links.get(&d) {
            for q in nb {
                if seeds.contains(q) {
                    continue; // sources stay in column 0
                }
                let cand = l + 1;
                let better = layer.get(q).map(|cur| cand < *cur).unwrap_or(true);
                if better && cand <= cells.len() as u32 {
                    layer.insert(q.clone(), cand);
                    queue.push(q.clone());
                }
            }
        }
    }
    // ---- pass 3: rows via BFS spanning tree
    let mut occupied: BTreeSet<(i32, i32)> = BTreeSet::new();
    fn free_cell(occupied: &mut BTreeSet<(i32, i32)>, col: i32, mut row: i32) -> i32 {
        while occupied.contains(&(col, row)) {
            row += 1;
        }
        occupied.insert((col, row));
        row
    }

    // children grouped by the net they arrive through; groups with ground
    // pins hang below (single child) or take a fresh column (multi), ordered
    // power-first / ground-last so rail stubs land at the stack ends
    fn child_rank(circuit: &Circuit, net_rail: &[Option<RailClass>], d: &str) -> i32 {
        let mut gnd = false;
        let mut pwr = false;
        let mut dangling = false;
        for (ni, net) in circuit.nets.iter().enumerate() {
            if !net.pins.iter().any(|p| p.designator == d) {
                continue;
            }
            match net_rail[ni] {
                Some(RailClass::Ground) => gnd = true,
                Some(RailClass::Power) => pwr = true,
                _ if net.pins.len() == 1 => dangling = true,
                _ => {}
            }
        }
        if pwr {
            0
        } else if dangling {
            2
        } else if gnd {
            3
        } else {
            1
        }
    }

    fn child_groups(
        d: &str,
        circuit: &Circuit,
        net_rail: &[Option<RailClass>],
    ) -> Vec<(i32, String, Vec<String>)> {
        let mut groups: Vec<(i32, String, Vec<String>)> = Vec::new();
        for (ni, net) in circuit.nets.iter().enumerate() {
            if net_rail[ni].is_some() || !net.pins.iter().any(|p| p.designator == d) {
                continue;
            }
            let mut dedup = std::collections::BTreeSet::new();
            let mut others: Vec<String> = net
                .pins
                .iter()
                .map(|p| p.designator.clone())
                .filter(|x| x != d && dedup.insert(x.clone()))
                .collect();
            if others.is_empty() {
                continue;
            }
            let class = match net_rail[ni] {
                Some(RailClass::Ground) => 0,
                Some(RailClass::Power) => 1,
                _ => 2,
            };
            // a ground-terminated child makes the whole group a ground branch
            let class =
                if class == 2 && others.iter().any(|c| child_rank(circuit, net_rail, c) == 3) {
                    0
                } else {
                    class
                };
            // power parts to the top of a stack, ground parts to the bottom,
            // dangling parts near the top, flow-through in the middle
            others.sort_by_key(|c| child_rank(circuit, net_rail, c));
            groups.push((class, net.name.clone(), others));
        }
        groups.sort_by(|a, b| {
            let ka = (a.0 == 0, a.0 == 1, a.1.clone());
            let kb = (b.0 == 0, b.0 == 1, b.1.clone());
            ka.cmp(&kb)
        });
        groups
    }

    fn assign_tree(
        roots: Vec<(String, i32, i32)>,
        visited: &mut BTreeSet<String>,
        occupied: &mut BTreeSet<(i32, i32)>,
        cells: &mut BTreeMap<String, Cell>,
        circuit: &Circuit,
        net_rail: &[Option<RailClass>],
    ) {
        // cells claimed by queued-but-not-yet-placed branch children, so two
        // branches never scan into the same fresh column
        let mut reserved: BTreeSet<(i32, i32)> = BTreeSet::new();
        let take = |occupied: &mut BTreeSet<(i32, i32)>,
                    reserved: &mut BTreeSet<(i32, i32)>,
                    col: i32,
                    mut row: i32|
         -> i32 {
            while occupied.contains(&(col, row)) || reserved.contains(&(col, row)) {
                row += 1;
            }
            occupied.insert((col, row));
            reserved.remove(&(col, row));
            row
        };
        let mut queue: Vec<(String, i32, i32)> = roots;
        let mut qi = 0;
        while qi < queue.len() {
            let (d, col, row) = queue[qi].clone();
            qi += 1;
            if visited.contains(&d) {
                continue;
            }
            visited.insert(d.clone());
            let assigned = take(occupied, &mut reserved, col, row);
            let c = cells.get_mut(&d).unwrap();
            c.col = col;
            c.row = assigned;
            for (class, _net, others) in child_groups(&d, circuit, net_rail) {
                let unvisited: Vec<&String> =
                    others.iter().filter(|q| !visited.contains(*q)).collect();
                if unvisited.is_empty() {
                    continue;
                }
                let ground_branch = class == 0 && unvisited.len() > 1;
                if class == 2 && unvisited.len() == 1 {
                    // simple chain: continue to the right on the same row
                    reserved.insert((col + 1, assigned));
                    queue.push((unvisited[0].clone(), col + 1, assigned));
                } else if class == 0 && !ground_branch {
                    // single ground-terminated part: hangs straight below
                    reserved.insert((col, assigned + 1));
                    queue.push((unvisited[0].clone(), col, assigned + 1));
                } else {
                    // branch: fresh column, stacked. Ground-only branches
                    // (all terminating parts) start a row below the parent so
                    // their stubs stay short; signal branches continue the row.
                    let start_row = if ground_branch
                        && !unvisited
                            .iter()
                            .any(|q| child_rank(circuit, net_rail, q) == 1)
                    {
                        assigned + 1
                    } else {
                        assigned
                    };
                    let mut c2 = col + 1;
                    while occupied.contains(&(c2, start_row)) || reserved.contains(&(c2, start_row))
                    {
                        c2 += 1;
                    }
                    for (k, q) in unvisited.iter().enumerate() {
                        reserved.insert((c2, start_row + k as i32));
                        queue.push(((*q).clone(), c2, start_row + k as i32));
                    }
                }
            }
        }
    }

    let mut visited: BTreeSet<String> = BTreeSet::new();
    let roots: Vec<(String, i32, i32)> = layer
        .iter()
        .filter(|(d, _)| seeds.contains(*d))
        .map(|(d, l)| (d.clone(), *l as i32, 0))
        .collect();
    assign_tree(
        roots,
        &mut visited,
        &mut occupied,
        &mut cells,
        circuit,
        &net_rail,
    );

    // parts not reached (rail-only or floating components): seed each component
    // at a power-rail part if it has one (chains then flow downward), else the
    // first sorted part; place below everything so far
    let mut handled: BTreeSet<String> = visited.clone();
    for part in &circuit.parts {
        if handled.contains(&part.designator) {
            continue;
        }
        // collect the component
        let mut comp: Vec<String> = vec![part.designator.clone()];
        let mut ci = 0;
        while ci < comp.len() {
            let d = comp[ci].clone();
            ci += 1;
            if let Some(nb) = links.get(&d) {
                for q in nb {
                    if !comp.contains(q) {
                        comp.push(q.clone());
                    }
                }
            }
        }
        for d in &comp {
            handled.insert(d.clone());
        }
        let seed = comp
            .iter()
            .find(|d| {
                // part has a power rail pin?
                circuit.nets.iter().enumerate().any(|(ni, n)| {
                    net_rail[ni] == Some(RailClass::Power)
                        && n.pins.iter().any(|p| &p.designator == *d)
                })
            })
            .cloned()
            .unwrap_or_else(|| comp[0].clone());
        // whole component shares one column, stacked below existing rows
        for m in &comp {
            layer.entry(m.clone()).or_insert(1);
        }
        let below = cells.values().map(|c| c.row).max().unwrap_or(0) + 1;
        let root = (seed.clone(), layer[&seed] as i32, below);
        assign_tree(
            vec![root],
            &mut visited,
            &mut occupied,
            &mut cells,
            circuit,
            &net_rail,
        );
    }

    // ---- pass 4: placement hints win
    for hint in &circuit.hints.place {
        let (tcol, trow) = match hint.mode {
            PlaceMode::At => (hint.col, hint.row),
            _ => {
                let Some(target) = cells.get(&hint.target) else {
                    continue;
                };
                let (tc, tr) = (target.col, target.row);
                match hint.mode {
                    PlaceMode::Right => (tc + 1, tr),
                    PlaceMode::Left => (tc - 1, tr),
                    PlaceMode::Above => (tc, tr - 1),
                    PlaceMode::Below => (tc, tr + 1),
                    PlaceMode::At => unreachable!(),
                }
            }
        };
        let Some(cell) = cells.get_mut(&hint.part) else {
            continue;
        };
        occupied.remove(&(cell.col, cell.row));
        cell.col = tcol;
        cell.row = free_cell(&mut occupied, tcol, trow);
    }

    // ---- pass 5: orientation (re-applied after refinement, since moves
    // change what vertical/horizontal means for a part)
    /// A part whose pins include exactly one power and one ground rail
    /// (potentiometers, load resistors, pass transistors…) orient vertical:
    /// power pin up, ground pin down. Returns None otherwise.
    fn rail_pair_rot(
        cell: &Cell,
        _circuit: &Circuit,
        pin_net: &BTreeMap<String, usize>,
        net_rail: &[Option<RailClass>],
    ) -> Option<i32> {
        let mut power: Option<(String, (f32, f32))> = None;
        let mut ground: Option<(String, (f32, f32))> = None;
        for pin in &cell.sym.pins {
            let key = format!("{}.{}", cell.part.designator, pin.name);
            let Some(&ni) = pin_net.get(&key) else {
                continue;
            };
            match net_rail[ni] {
                Some(RailClass::Power) => power = Some((pin.name.clone(), pin.pos)),
                Some(RailClass::Ground) => ground = Some((pin.name.clone(), pin.pos)),
                _ => {}
            }
        }
        let (p_pos, g_pos) = (power?.1, ground?.1);
        // rot90 maps left -> top; keep whichever half-turn puts power above ground
        let up90 = symbols::rot_pt(p_pos, 90).1 < symbols::rot_pt(g_pos, 90).1;
        Some(if up90 { 90 } else { 270 })
    }

    fn apply_orientations(
        cells: &mut BTreeMap<String, Cell>,
        circuit: &Circuit,
        pin_net: &BTreeMap<String, usize>,
        net_rail: &[Option<RailClass>],
    ) {
        let native_vertical = |ty: &str| {
            ["battery", "vsource", "isource"].contains(&ty.to_ascii_lowercase().as_str())
        };
        let mut rots: BTreeMap<String, i32> = BTreeMap::new();
        for (d, cell) in &*cells {
            let hint = circuit.hints.orient.get(d).copied().unwrap_or(Orient::Auto);
            let rot = match hint {
                Orient::Deg(v) => v,
                Orient::Horiz => {
                    if native_vertical(&cell.part.ty) {
                        270 // battery: + terminal to the left
                    } else {
                        0
                    }
                }
                Orient::Vert => {
                    if native_vertical(&cell.part.ty) {
                        0
                    } else {
                        90 // pin 1 (left) becomes top
                    }
                }
                Orient::Auto => {
                    if native_vertical(&cell.part.ty) {
                        0
                    } else if let Some(rot) = rail_pair_rot(cell, circuit, pin_net, net_rail) {
                        rot
                    } else if cell.sym.pins.len() == 2 {
                        orient_two_pin(cell, cells, circuit, pin_net, net_rail)
                    } else {
                        0
                    }
                }
            };
            rots.insert(d.clone(), rot);
        }
        for (d, rot) in rots {
            cells.get_mut(&d).unwrap().rot = rot;
        }
    }

    apply_orientations(&mut cells, circuit, &pin_net, &net_rail);

    // ---- pass 6: packing (run before refinement for candidate coordinates,
    // then again after cells settle)
    fn packing(cells: &BTreeMap<String, Cell>, title_h: f32) -> (Vec<f32>, Vec<f32>, f32, f32) {
        let ncols = cells.values().map(|c| c.col).max().unwrap_or(0).max(0) + 1;
        let nrows = cells.values().map(|c| c.row).max().unwrap_or(0).max(0) + 1;
        let mut col_w = vec![0.0f32; ncols as usize];
        let mut row_h = vec![0.0f32; nrows as usize];
        for cell in cells.values() {
            let (w, h) = rotated_dims(cell.sym, cell.rot);
            let (ci, ri) = (cell.col.max(0) as usize, cell.row.max(0) as usize);
            // a vertical part's labels sit beside its body and may reach into
            // the routing channel: widen the column once the stack outgrows
            // the channel plus the next column's narrowest body half-width
            let stack = if cell.rot.rem_euclid(180) != 0 {
                super::text_w_bold(&cell.part.designator, 13.0)
                    .max(
                        cell.part
                            .value
                            .as_deref()
                            .map_or(0.0, |s| super::text_w(s, 12.0)),
                    )
                    .max(
                        cell.part
                            .note
                            .as_deref()
                            .map_or(0.0, |s| super::text_w(s, 10.0)),
                    )
            } else {
                0.0
            };
            // round to 20 so column centres (and every pin) stay on the 10px grid
            let need = w + 2.0 * (stack - (CH_X + 6.0)).max(0.0);
            col_w[ci] = col_w[ci].max((need / 20.0).ceil() * 20.0);
            row_h[ri] = row_h[ri].max(h);
        }
        let mut x = MARGIN;
        let mut center_x = Vec::with_capacity(ncols as usize);
        for w in &col_w {
            center_x.push(x + w / 2.0);
            x += w + CH_X;
        }
        let width = x - CH_X + MARGIN + 60.0; // +60: side labels on vertical parts
        if std::env::var("CIR_DEBUG_PACK").is_ok() {
            for (name, cell) in cells {
                eprintln!("cell {name} col={} row={} cx={} cy={}", cell.col, cell.row, cell.cx, cell.cy);
            }
            eprintln!("ncols={ncols} col_w={col_w:?} width={width}");
        }
        let mut y = MARGIN + title_h;
        let mut center_y = Vec::with_capacity(nrows as usize);
        for h in &row_h {
            center_y.push(y + h / 2.0);
            y += h + CH_Y;
        }
        let height = y - CH_Y + MARGIN + PAD_BOTTOM;
        (center_x, center_y, width, height)
    }

    fn apply_centers(cells: &mut BTreeMap<String, Cell>, center_x: &[f32], center_y: &[f32]) {
        for cell in cells.values_mut() {
            cell.cx = center_x[cell.col.max(0) as usize];
            cell.cy = center_y[cell.row.max(0) as usize];
            let (w, h) = rotated_dims(cell.sym, cell.rot);
            cell.hw = w / 2.0;
            cell.hh = h / 2.0;
        }
    }

    let title_h = if circuit.title.is_some() {
        TITLE_H
    } else {
        0.0
    };
    let (center_x, center_y, _pw, _ph) = packing(&cells, title_h);
    apply_centers(&mut cells, &center_x, &center_y);

    // ---- pass 6.5: greedy placement refinement — slide parts to neighbouring
    // cells when it shortens the estimated wire length (hints are fixed)
    let hinted: BTreeSet<String> = circuit.hints.place.iter().map(|h| h.part.clone()).collect();
    // parts with no signal nets have nothing to optimize
    let rail_only_part = |d: &str| -> bool {
        !circuit
            .nets
            .iter()
            .enumerate()
            .any(|(ni, n)| net_rail[ni].is_none() && n.pins.iter().any(|p| p.designator == d))
    };
    let pin_world = |cell: &Cell, pin_name: &str, cx: f32, cy: f32| -> (f32, f32) {
        let local = cell
            .sym
            .pins
            .iter()
            .find(|p| p.name == pin_name)
            .map(|p| p.pos)
            .unwrap_or((0.0, 0.0));
        let r = symbols::rot_pt(local, cell.rot);
        (cx + r.0, cy + r.1)
    };
    let objective = |cells: &BTreeMap<String, Cell>,
                     center_x: &[f32],
                     center_y: &[f32],
                     d: &str,
                     c: i32,
                     r: i32|
     -> f32 {
        let (ci, ri) = (c.max(0) as usize, r.max(0) as usize);
        if ci >= center_x.len() || ri >= center_y.len() {
            return f32::MAX; // outside the packed grid
        }
        let cell = &cells[d];
        let (ncx, ncy) = (center_x[ci], center_y[ri]);
        let mut total = 0.0f32;
        for (ni, net) in circuit.nets.iter().enumerate() {
            if net_rail[ni].is_some() {
                continue;
            }
            // the moved part's pin on this net, at the candidate position
            let mut reference: Option<(f32, f32)> = None;
            let mut others: Vec<(f32, f32)> = Vec::new();
            for p in &net.pins {
                let Some(other) = cells.get(&p.designator) else {
                    continue;
                };
                let world = if p.designator == d {
                    pin_world(cell, &p.pin, ncx, ncy)
                } else {
                    pin_world(other, &p.pin, other.cx, other.cy)
                };
                if p.designator == d {
                    reference = Some(world);
                } else {
                    others.push(world);
                }
            }
            if let Some(rf) = reference {
                for o in others {
                    total += man(rf, o);
                }
            }
        }
        total
    };
    for _pass in 0..2 {
        for d in cells.keys().cloned().collect::<Vec<_>>() {
            if hinted.contains(&d) || rail_only_part(&d) {
                continue; // hint-fixed parts and pure-rail parts stay put
            }
            let (cur_c, cur_r) = {
                let c = &cells[&d];
                (c.col, c.row)
            };
            let mut best = (
                objective(&cells, &center_x, &center_y, &d, cur_c, cur_r),
                cur_c,
                cur_r,
            );
            for (dc, dr) in [
                (1i32, 0i32),
                (-1, 0),
                (0, 1),
                (0, -1),
                (1, 1),
                (-1, -1),
                (1, -1),
                (-1, 1),
            ] {
                let (c2, r2) = (cur_c + dc, cur_r + dr);
                if c2 < 0 || r2 < 0 {
                    continue;
                }
                if occupied.contains(&(c2, r2)) {
                    continue;
                }
                let o = objective(&cells, &center_x, &center_y, &d, c2, r2);
                if o < best.0 - 0.5 {
                    best = (o, c2, r2);
                }
            }
            if best.1 != cur_c || best.2 != cur_r {
                occupied.remove(&(cur_c, cur_r));
                occupied.insert((best.1, best.2));
                let c = cells.get_mut(&d).unwrap();
                c.col = best.1;
                c.row = best.2;
            }
        }
    }
    apply_orientations(&mut cells, circuit, &pin_net, &net_rail);
    let (center_x, center_y, width, height) = packing(&cells, title_h);
    apply_centers(&mut cells, &center_x, &center_y);

    // ---- world pin positions and normals
    let mut pin_pos: BTreeMap<String, (f32, f32)> = BTreeMap::new();
    let mut pin_normal: BTreeMap<String, (i32, i32)> = BTreeMap::new();
    for cell in cells.values() {
        for pin in &cell.sym.pins {
            let local = pin.pos;
            let r = symbols::rot_pt(local, cell.rot);
            let world = (cell.cx + r.0, cell.cy + r.1);
            let nl = symbols::pin_normal_local(local);
            let nw = symbols::rot_pt((nl.0 as f32, nl.1 as f32), cell.rot);
            pin_pos.insert(format!("{}.{}", cell.part.designator, pin.name), world);
            pin_normal.insert(
                format!("{}.{}", cell.part.designator, pin.name),
                (nw.0 as i32, nw.1 as i32),
            );
        }
    }

    // ---- color assignment (scheduler output: rails semantic, named nets palette)
    let mut palette_i = 0usize;
    let mut net_color: Vec<ColorRole> = Vec::with_capacity(circuit.nets.len());
    for (ni, net) in circuit.nets.iter().enumerate() {
        net_color.push(match net_rail[ni] {
            Some(RailClass::Ground) => ColorRole::Ground,
            Some(RailClass::Power) => ColorRole::Power,
            _ if circuit.emph.contains(&net.name) => ColorRole::Accent,
            _ if net.named => {
                let c = ColorRole::Palette(palette_i % 8);
                palette_i += 1;
                c
            }
            _ => ColorRole::Ink,
        });
    }
    // flow directives: net index -> (flowed, reverse)
    let mut flow_of: BTreeMap<usize, (bool, bool)> = BTreeMap::new();
    for f in &circuit.flows {
        if let Some(ni) = circuit.nets.iter().position(|n| n.name == f.net) {
            flow_of.insert(ni, (true, f.reverse));
        }
    }

    // ---- world pin positions and normals
    let mut pin_pos: BTreeMap<String, (f32, f32)> = BTreeMap::new();
    let mut pin_normal: BTreeMap<String, (i32, i32)> = BTreeMap::new();
    for cell in cells.values() {
        for pin in &cell.sym.pins {
            let local = pin.pos;
            let r = symbols::rot_pt(local, cell.rot);
            let world = (cell.cx + r.0, cell.cy + r.1);
            let nl = symbols::pin_normal_local(local);
            let nw = symbols::rot_pt((nl.0 as f32, nl.1 as f32), cell.rot);
            pin_pos.insert(format!("{}.{}", cell.part.designator, pin.name), world);
            pin_normal.insert(
                format!("{}.{}", cell.part.designator, pin.name),
                (nw.0 as i32, nw.1 as i32),
            );
        }
    }

    // ---- color assignment (scheduler output: rails semantic, named nets palette)
    let mut palette_i = 0usize;
    let mut net_color: Vec<ColorRole> = Vec::with_capacity(circuit.nets.len());
    for (ni, net) in circuit.nets.iter().enumerate() {
        net_color.push(match net_rail[ni] {
            Some(RailClass::Ground) => ColorRole::Ground,
            Some(RailClass::Power) => ColorRole::Power,
            _ if circuit.emph.contains(&net.name) => ColorRole::Accent,
            _ if net.named => {
                let c = ColorRole::Palette(palette_i % 8);
                palette_i += 1;
                c
            }
            _ => ColorRole::Ink,
        });
    }
    // flow directives: net index -> (flowed, reverse)
    let mut flow_of: BTreeMap<usize, (bool, bool)> = BTreeMap::new();
    for f in &circuit.flows {
        if let Some(ni) = circuit.nets.iter().position(|n| n.name == f.net) {
            flow_of.insert(ni, (true, f.reverse));
        }
    }

    Ok(Solved {
        circuit,
        cells,
        net_rail,
        net_color,
        pin_pos,
        pin_normal,
        flow_of,
        width,
        height,
    })
}

/// Orientation rule for 2-terminal parts (rot 0 = horizontal, pin1 left).
/// rot90: pin1 top, pin2 bottom. rot270: pin1 bottom, pin2 top.
fn orient_two_pin(
    cell: &Cell,
    cells: &BTreeMap<String, Cell>,
    circuit: &Circuit,
    pin_net: &BTreeMap<String, usize>,
    net_rail: &[Option<RailClass>],
) -> i32 {
    let p1 = &cell.sym.pins[0];
    let p2 = &cell.sym.pins[1];
    let n1 = pin_net
        .get(&format!("{}.{}", cell.part.designator, p1.name))
        .copied();
    let n2 = pin_net
        .get(&format!("{}.{}", cell.part.designator, p2.name))
        .copied();
    let rail1 = n1.and_then(|n| net_rail[n]);
    let rail2 = n2.and_then(|n| net_rail[n]);
    let cols_of = |n: Option<usize>| -> Vec<i32> {
        let mut v = Vec::new();
        if let Some(n) = n {
            for p in &circuit.nets[n].pins {
                if p.designator != cell.part.designator {
                    if let Some(other) = cells.get(&p.designator) {
                        v.push(other.col);
                    }
                }
            }
        }
        v
    };
    let rows_of = |n: Option<usize>| -> Vec<i32> {
        let mut v = Vec::new();
        if let Some(n) = n {
            for p in &circuit.nets[n].pins {
                if p.designator != cell.part.designator {
                    if let Some(other) = cells.get(&p.designator) {
                        v.push(other.row);
                    }
                }
            }
        }
        v
    };
    // vertical when rail above/below terminates the part, and the flow arrives
    // from the left or from the same column
    match (rail1, rail2) {
        (Some(r1), Some(r2)) => {
            // both ends are rails: power up, ground down
            let power_pin = if r1 == RailClass::Power {
                1
            } else if r2 == RailClass::Power {
                2
            } else {
                1
            };
            if power_pin == 1 { 90 } else { 270 }
        }
        (Some(r), None) | (None, Some(r)) => {
            // convention: power pin faces up, ground pin faces down — always
            // vertical, so rail-terminated resistors hang from the rail
            match (rail1.is_some(), r) {
                (true, RailClass::Power) | (false, RailClass::Ground) => 90,
                _ => 270,
            }
        }
        (None, None) => {
            let mut cols = cols_of(n1);
            cols.extend(cols_of(n2));
            if !cols.is_empty() && cols.iter().all(|&c| c == cell.col) {
                // vertical chain: pin1 faces its own net's ends
                let r1 = rows_of(n1);
                if r1.iter().all(|&r| r < cell.row) {
                    90 // pin1 side above
                } else if r1.iter().all(|&r| r > cell.row) {
                    270 // pin1 side below
                } else {
                    90
                }
            } else {
                0
            }
        }
    }
}
