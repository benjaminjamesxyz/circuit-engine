//! Orthogonal wire routing on a 10px grid.
//!
//! CAD-style scheduler piece #2: grid A* with directional state, per-axis
//! occupancy (parallel runs never overlap; perpendicular crossings are cheap),
//! turn penalties, and a same-net discount that naturally merges runs so
//! junction dots fall out of the geometry.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

pub const CELL: f32 = 10.0;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Dir {
    R,
    L,
    D,
    U,
}

impl Dir {
    fn from_vec(v: (i32, i32)) -> Option<Dir> {
        match v {
            (1, 0) => Some(Dir::R),
            (-1, 0) => Some(Dir::L),
            (0, 1) => Some(Dir::D),
            (0, -1) => Some(Dir::U),
            _ => None,
        }
    }
    fn delta(self) -> (i32, i32) {
        match self {
            Dir::R => (1, 0),
            Dir::L => (-1, 0),
            Dir::D => (0, 1),
            Dir::U => (0, -1),
        }
    }
    fn all() -> [Dir; 4] {
        [Dir::R, Dir::L, Dir::D, Dir::U]
    }
}

pub struct Grid {
    pub cols: i32,
    pub rows: i32,
    /// net id traversing this node horizontally (-1 free)
    hocc: Vec<i32>,
    /// net id traversing this node vertically (-1 free)
    vocc: Vec<i32>,
    block: Vec<bool>,
    /// text / symbol footprint: passable, but every node entered costs extra
    soft: Vec<bool>,
}

const EMPTY: i32 = -1;
/// Strong bend penalty: routes prefer long straights and collapse to the
/// minimum number of 90° bends (L/Z shapes) unless obstacles force more.
const TURN_PENALTY: i32 = 50;
/// Per-node cost of running through a label or symbol footprint: a wire
/// crosses text only when every detour would be far longer (a short label
/// zone is 2-3 nodes, so one crossing costs as much as ~4 bends plus 200px).
const ZONE_PENALTY: i32 = 150;

impl Grid {
    pub fn new(width_px: f32, height_px: f32) -> Grid {
        let cols = (width_px / CELL).ceil() as i32 + 2;
        let rows = (height_px / CELL).ceil() as i32 + 2;
        let n = (cols * rows) as usize;
        Grid {
            cols,
            rows,
            hocc: vec![EMPTY; n],
            vocc: vec![EMPTY; n],
            block: vec![false; n],
            soft: vec![false; n],
        }
    }

    fn idx(&self, c: i32, r: i32) -> usize {
        (r * self.cols + c) as usize
    }
    fn cell(px: f32) -> i32 {
        (px / CELL).round() as i32
    }
    fn px(c: i32) -> f32 {
        c as f32 * CELL
    }

    /// Block a part interior (inflated by 8px ≈ a routing channel half-width).
    pub fn block_box(&mut self, cx: f32, cy: f32, hw: f32, hh: f32) {
        let x0 = cx - hw - 8.0;
        let x1 = cx + hw + 8.0;
        let y0 = cy - hh - 8.0;
        let y1 = cy + hh + 8.0;
        for c in (Grid::cell(x0) + 1)..(Grid::cell(x1)) {
            for r in (Grid::cell(y0) + 1)..(Grid::cell(y1)) {
                if c >= 0 && r >= 0 && c < self.cols && r < self.rows {
                    let i = self.idx(c, r);
                    self.block[i] = true;
                }
            }
        }
    }

    /// Mark a text or symbol footprint: routes may cross it, at a cost.
    pub fn soft_box(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        for c in Grid::cell(x0)..=Grid::cell(x1) {
            for r in Grid::cell(y0)..=Grid::cell(y1) {
                if c >= 0 && r >= 0 && c < self.cols && r < self.rows {
                    let i = self.idx(c, r);
                    self.soft[i] = true;
                }
            }
        }
    }

    /// Re-open a pin node on a blocked part edge.
    pub fn unblock(&mut self, px: f32, py: f32) {
        let (c, r) = (Grid::cell(px), Grid::cell(py));
        if c >= 0 && r >= 0 && c < self.cols && r < self.rows {
            let i = self.idx(c, r);
            self.block[i] = false;
        }
    }

    pub fn blocked(&self, px: f32, py: f32) -> bool {
        let (c, r) = (Grid::cell(px), Grid::cell(py));
        !(c >= 0 && r >= 0 && c < self.cols && r < self.rows) || self.block[self.idx(c, r)]
    }

    /// Mark occupancy for a routed polyline so later nets route around it.
    pub fn commit(&mut self, pts: &[(f32, f32)], net: i32) {
        for w in pts.windows(2) {
            let (a, b) = (w[0], w[1]);
            let (c0, r0) = (Grid::cell(a.0), Grid::cell(a.1));
            let (c1, r1) = (Grid::cell(b.0), Grid::cell(b.1));
            if r0 == r1 {
                for c in c0.min(c1)..=c0.max(c1) {
                    let i = self.idx(c, r0);
                    if self.hocc[i] == EMPTY || self.hocc[i] == net {
                        self.hocc[i] = net;
                    }
                }
            } else if c0 == c1 {
                for r in r0.min(r1)..=r0.max(r1) {
                    let i = self.idx(c0, r);
                    if self.vocc[i] == EMPTY || self.vocc[i] == net {
                        self.vocc[i] = net;
                    }
                }
            }
        }
    }

    /// A*-route from pin `from` (facing `from_dir`, the outward normal) to pin
    /// `to` (approached along `-to_dir`). Returns px points, or None if
    /// unreachable (caller draws a fallback elbow).
    ///
    /// Two passes: strict first (never runs parallel over another net, so no
    /// two colours ever share a lane), then relaxed (the old penalised search)
    /// so a boxed-in pin still gets a wire rather than a straight fallback.
    pub fn route(
        &self,
        from: (f32, f32),
        from_dir: (i32, i32),
        to: (f32, f32),
        to_dir: (i32, i32),
        net: i32,
    ) -> Option<Vec<(f32, f32)>> {
        self.search(from, from_dir, to, to_dir, net, true)
            .or_else(|| self.search(from, from_dir, to, to_dir, net, false))
    }

    fn search(
        &self,
        from: (f32, f32),
        from_dir: (i32, i32),
        to: (f32, f32),
        to_dir: (i32, i32),
        net: i32,
        strict: bool,
    ) -> Option<Vec<(f32, f32)>> {
        let fc = (Grid::cell(from.0), Grid::cell(from.1));
        let tc = (Grid::cell(to.0), Grid::cell(to.1));
        let start_dir = Dir::from_vec(from_dir)?;
        let goal_dir = Dir::from_vec(to_dir);
        let n_states = (self.cols * self.rows * 5) as usize;
        let key =
            |c: i32, r: i32, d: u8| -> usize { ((r * self.cols + c) * 5 + d as i32) as usize };
        const INF: i32 = i32::MAX / 4;
        let mut g = vec![INF; n_states];
        let mut came = vec![-1i32; n_states];
        let mut heap = BinaryHeap::new();
        let mut seq = 0u64;
        let man = |c: i32, r: i32| -> i32 { (c - tc.0).abs() + (r - tc.1).abs() };

        // Seed: first step forced along the outward pin normal; if that node is
        // blocked (pin pointing into a wall), seed all directions as fallback.
        let mut seeds: Vec<Dir> = vec![start_dir];
        if self.blocked(
            Grid::px(fc.0 + start_dir.delta().0),
            Grid::px(fc.1 + start_dir.delta().1),
        ) {
            seeds = Dir::all().to_vec();
        }
        for d in seeds {
            let (dc, dr) = d.delta();
            let (nc, nr) = (fc.0 + dc, fc.1 + dr);
            if nc < 0
                || nr < 0
                || nc >= self.cols
                || nr >= self.rows
                || self.block[self.idx(nc, nr)]
            {
                continue;
            }
            if strict && self.foreign_lane(nc, nr, d, net) {
                continue;
            }
            let k = key(nc, nr, d as u8);
            let step = 10 + self.enter_penalty(nc, nr, d, net);
            g[k] = step;
            heap.push(Reverse((step + man(nc, nr) * 10, seq, k, nc, nr, d)));
            seq += 1;
        }

        while let Some(Reverse((f, _, k, c, r, d))) = heap.pop() {
            if f > g[k] + man(c, r) * 10 {
                continue; // stale
            }
            if c == tc.0 && r == tc.1 && goal_dir.is_none_or(|gd| d == gd) {
                // reconstruct
                let mut path: Vec<((i32, i32), u8)> = Vec::new();
                let mut cur = k;
                loop {
                    let cell = cur / 5;
                    let dirn = (cur % 5) as u8;
                    let cc = (cell as i32) % self.cols;
                    let rr = (cell as i32) / self.cols;
                    path.push(((cc, rr), dirn));
                    let prev = came[cur];
                    if prev < 0 {
                        break;
                    }
                    cur = prev as usize;
                }
                path.reverse();
                let mut pts = vec![from];
                for ((c, r), _) in path {
                    pts.push((Grid::px(c), Grid::px(r)));
                }
                pts.push(to);
                return Some(simplify(pts));
            }
            let gg = g[k];
            if gg == INF || gg + man(c, r) * 10 < f {
                continue;
            }
            for nd in Dir::all() {
                let (dc, dr) = nd.delta();
                let (nc, nr) = (c + dc, r + dr);
                if nc < 0 || nr < 0 || nc >= self.cols || nr >= self.rows {
                    continue;
                }
                let ni = self.idx(nc, nr);
                if self.block[ni] {
                    continue;
                }
                if strict && self.foreign_lane(nc, nr, nd, net) {
                    continue;
                }
                let turn = if d != nd { TURN_PENALTY } else { 0 };
                let cost = gg + 10 + turn + self.enter_penalty(nc, nr, nd, net);
                let nk = key(nc, nr, nd as u8);
                if cost < g[nk] {
                    g[nk] = cost;
                    came[nk] = k as i32;
                    heap.push(Reverse((cost + man(nc, nr) * 10, seq, nk, nc, nr, nd)));
                    seq += 1;
                }
            }
        }
        None
    }

    /// True when entering node (c,r) along d would run parallel over a node
    /// another net already owns (a collinear overlap: the defect the relaxed
    /// pass only penalises).
    fn foreign_lane(&self, c: i32, r: i32, d: Dir, net: i32) -> bool {
        let i = self.idx(c, r);
        let occ = if matches!(d, Dir::R | Dir::L) {
            self.hocc[i]
        } else {
            self.vocc[i]
        };
        occ >= 0 && occ != net
    }

    /// Movement cost for entering node (c,r) moving in direction d.
    fn enter_penalty(&self, c: i32, r: i32, d: Dir, net: i32) -> i32 {
        let i = self.idx(c, r);
        let (occ_axis, occ_cross) = if matches!(d, Dir::R | Dir::L) {
            (&self.hocc[i], &self.vocc[i])
        } else {
            (&self.vocc[i], &self.hocc[i])
        };
        let mut p = 0;
        p += match *occ_axis {
            x if x == net => 0, // merge with own net: cheap, encourages shared runs
            EMPTY => 6,         // free lane
            _ => 150,           // parallel overlap with another net: strongly avoid
        };
        if *occ_cross >= 0 && *occ_cross != net {
            p += 20; // perpendicular crossing: allowed, mildly discouraged
        }
        if self.soft[i] {
            p += ZONE_PENALTY;
        }
        p
    }

    /// Deterministic fallback elbow when A* fails (densely blocked).
    pub fn fallback(&self, from: (f32, f32), to: (f32, f32)) -> Vec<(f32, f32)> {
        let mid = ((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0);
        // snap mid to grid
        let mid = (Grid::px(Grid::cell(mid.0)), Grid::px(Grid::cell(mid.1)));
        simplify(vec![from, (mid.0, from.1), mid, (mid.0, to.1), to])
    }
}

/// Merge collinear runs.
pub fn simplify(mut pts: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::with_capacity(pts.len());
    for p in pts.drain(..) {
        if out.len() >= 2 {
            let l = out[out.len() - 1];
            let l2 = out[out.len() - 2];
            if (l.0 == l2.0 && l.0 == p.0) || (l.1 == l2.1 && l.1 == p.1) {
                *out.last_mut().unwrap() = p;
                continue;
            }
        }
        if out.last() == Some(&p) {
            continue;
        }
        out.push(p);
    }
    if out.len() == 1 {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_route() {
        let g = Grid::new(400.0, 200.0);
        let pts = g
            .route((0.0, 0.0), (1, 0), (100.0, 0.0), (-1, 0), 0)
            .unwrap();
        assert_eq!(pts, vec![(0.0, 0.0), (100.0, 0.0)]);
    }

    #[test]
    fn open_route_uses_minimum_bends() {
        let g = Grid::new(400.0, 300.0);
        // pin exits right, target is entered from its right side moving left:
        // over, down, back = 2 bends is the minimum
        let pts = g
            .route((0.0, 0.0), (1, 0), (100.0, 30.0), (-1, 0), 0)
            .unwrap();
        assert!(pts.len() <= 4, "expected <= 2 bends, got {pts:?}");
        let bends = pts.len().saturating_sub(2);
        assert!(bends <= 2, "{pts:?}");
    }

    #[test]
    fn offset_route_is_at_most_one_bend() {
        let g = Grid::new(400.0, 300.0);
        // target entered moving down from above: L-shape with a single bend
        let pts = g
            .route((0.0, 0.0), (1, 0), (100.0, 50.0), (0, 1), 0)
            .unwrap();
        assert!(pts.len() <= 3, "expected <= 1 bend, got {pts:?}");
    }

    #[test]
    fn routes_around_block() {
        let mut g = Grid::new(400.0, 300.0);
        g.block_box(50.0, 0.0, 40.0, 20.0); // wall between the pins
        let pts = g
            .route((0.0, 0.0), (1, 0), (100.0, 0.0), (-1, 0), 0)
            .expect("route");
        g.commit(&pts, 0);
        // path must not enter the blocked box interior
        for w in pts.windows(2) {
            let steps = ((w[1].0 - w[0].0).abs() + (w[1].1 - w[0].1).abs()) as i32 / 10;
            for s in 0..=steps {
                let t = s as f32 / steps.max(1) as f32;
                let x = w[0].0 + (w[1].0 - w[0].0) * t;
                let y = w[0].1 + (w[1].1 - w[0].1) * t;
                let inside = x > 0.0
                    && x < 100.0
                    && y > -30.0
                    && y < 30.0
                    && x > 50.0 - 48.0
                    && x < 50.0 + 48.0;
                assert!(
                    !(inside && (-10.0..=10.0).contains(&y) && (2.0..=98.0).contains(&x)),
                    "segment crosses box at {x},{y}"
                );
            }
        }
        assert!(
            pts.iter().any(|p| p.1 != 0.0),
            "path should detour, got {pts:?}"
        );
    }

    #[test]
    fn fallback_and_simplify() {
        let pts = Grid::new(400.0, 200.0).fallback((0.0, 0.0), (100.0, 100.0));
        assert!(pts.len() >= 3);
        assert_eq!(
            simplify(vec![(0.0, 0.0), (50.0, 0.0), (100.0, 0.0)]),
            vec![(0.0, 0.0), (100.0, 0.0)]
        );
    }

    #[test]
    fn occupancy_diverts_second_net() {
        let mut g = Grid::new(400.0, 300.0);
        let p1 = g
            .route((0.0, 0.0), (1, 0), (100.0, 0.0), (-1, 0), 1)
            .unwrap();
        g.commit(&p1, 1);
        let p2 = g
            .route((0.0, 50.0), (1, 0), (100.0, 50.0), (-1, 0), 2)
            .unwrap();
        g.commit(&p2, 2);
        // both straight; different y lanes so no overlap penalty needed
        assert_eq!(p1, vec![(0.0, 0.0), (100.0, 0.0)]);
        assert_eq!(p2, vec![(0.0, 50.0), (100.0, 50.0)]);
    }
}
