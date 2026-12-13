//! Symbol library: IEEE-style glyphs with named pins, described in a small embedded
//! text format and parsed once at startup. Coordinates are px on a 10px grid,
//! origin at the symbol center. Box extents derive from pins + glyph geometry.

use std::collections::BTreeMap;

pub const CELL: f32 = 10.0;

pub type Pt = (f32, f32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Start,
    Mid,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelKind {
    Ref,
    Value,
}

#[derive(Debug, Clone)]
pub enum Shape {
    Line(Pt, Pt),
    Poly(Vec<Pt>),
    Pgon(Vec<Pt>),
    Circle {
        c: Pt,
        r: f32,
    },
    Dot(Pt),
    Arc {
        c: Pt,
        rx: f32,
        ry: f32,
        a0: f32,
        a1: f32,
    },
    Text(String, Pt, f32),
    Tri([Pt; 3]),
}

#[derive(Debug, Clone)]
pub struct Label {
    pub kind: LabelKind,
    pub pos: Pt,
    pub align: Align,
}

#[derive(Debug, Clone)]
pub struct Pin {
    pub name: String,
    pub pos: Pt,
}

#[derive(Debug, Clone)]
pub struct Symbol {
    pub name: String,
    pub pins: Vec<Pin>,
    /// alias -> canonical pin name
    pub pin_aliases: BTreeMap<String, String>,
    pub labels: Vec<Label>,
    pub shapes: Vec<Shape>,
    pub aliases: Vec<String>,
    /// Box half-extents (multiple of 10). Pins lie on the box edge along their dominant axis.
    pub hw: f32,
    pub hh: f32,
    /// Local bounding box of the drawn shapes, pins excluded: (x0, y0, x1, y1).
    /// Tighter than the pin box, so label placement can hug the real body.
    pub gfx: (f32, f32, f32, f32),
}

impl Symbol {
    /// Resolve a pin reference (`1`, `A`, `+`, ...) to the canonical pin and its position.
    pub fn pin(&self, name: &str) -> Option<&Pin> {
        let canon = self
            .pin_aliases
            .get(name)
            .map(|s| s.as_str())
            .unwrap_or(name);
        self.pins.iter().find(|p| p.name == canon)
    }
    pub fn pin_names(&self) -> Vec<&str> {
        self.pins.iter().map(|p| p.name.as_str()).collect()
    }
}

fn ceil10(v: f32) -> f32 {
    (v / CELL).ceil() * CELL
}

// ---------------------------------------------------------------- embedded data

const LIB: &str = include_str!("symbols.lib");

// ---------------------------------------------------------------- mini parser

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Num(f32),
    Str(String),
    LBrace,
    RBrace,
    LParen,
    RParen,
    Comma,
}

fn tokenize(src: &str) -> Vec<Tok> {
    let mut toks = Vec::new();
    let mut it = src.chars().peekable();
    while let Some(&c) = it.peek() {
        match c {
            '#' => {
                it.next();
                for c2 in it.by_ref() {
                    if c2 == '\n' {
                        break;
                    }
                }
            }
            '/' if it.peek() == Some(&'/') => {
                for c2 in it.by_ref() {
                    if c2 == '\n' {
                        break;
                    }
                }
            }
            '{' => {
                it.next();
                toks.push(Tok::LBrace);
            }
            '}' => {
                it.next();
                toks.push(Tok::RBrace);
            }
            '(' => {
                it.next();
                toks.push(Tok::LParen);
            }
            ')' => {
                it.next();
                toks.push(Tok::RParen);
            }
            ',' => {
                it.next();
                toks.push(Tok::Comma);
            }
            '"' => {
                it.next();
                let mut s = String::new();
                for c2 in it.by_ref() {
                    if c2 == '"' {
                        break;
                    }
                    s.push(c2);
                }
                toks.push(Tok::Str(s));
            }
            c if c.is_whitespace() => {
                it.next();
            }
            c if c.is_ascii_digit() || c == '-' || c == '+' || c == '.' => {
                // collect the whole token first; classify as number only if it fully parses,
                // so pin names ("1") and aliases ("1=+") stay words
                let mut s = String::new();
                while let Some(&c2) = it.peek() {
                    if c2.is_whitespace() || "{}()\",".contains(c2) || c2 == '#' {
                        break;
                    }
                    s.push(c2);
                    it.next();
                }
                match s.parse::<f32>() {
                    Ok(n) => toks.push(Tok::Num(n)),
                    Err(_) => toks.push(Tok::Word(s)),
                }
            }
            _ => {
                let mut s = String::new();
                while let Some(&c2) = it.peek() {
                    if c2.is_whitespace() || "{}()\",".contains(c2) || c2 == '#' {
                        break;
                    }
                    s.push(c2);
                    it.next();
                }
                toks.push(Tok::Word(s));
            }
        }
    }
    toks
}

struct P {
    toks: Vec<Tok>,
    i: usize,
}

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.i)
    }
    fn next(&mut self) -> Tok {
        let t = self
            .toks
            .get(self.i)
            .cloned()
            .unwrap_or_else(|| panic!("symbol lib: unexpected EOF"));
        self.i += 1;
        t
    }
    fn word(&mut self) -> String {
        match self.next() {
            Tok::Word(w) => w,
            Tok::Num(n) => {
                // numeric pin names like `pin 1`
                if n == n.trunc() && n.abs() < 1e15 {
                    format!("{}", n as i64)
                } else {
                    format!("{n}")
                }
            }
            t => panic!("symbol lib: expected word, got {t:?}"),
        }
    }
    fn num(&mut self) -> f32 {
        match self.next() {
            Tok::Num(n) => n,
            Tok::Word(w) => w
                .parse()
                .unwrap_or_else(|_| panic!("symbol lib: expected number, got {w}")),
            t => panic!("symbol lib: expected number, got {t:?}"),
        }
    }
    fn pt(&mut self) -> Pt {
        match self.next() {
            Tok::LParen => {}
            t => panic!("symbol lib: expected '(', got {t:?}"),
        }
        let x = self.num();
        match self.next() {
            Tok::Comma => {}
            t => panic!("symbol lib: expected ',', got {t:?}"),
        }
        let y = self.num();
        match self.next() {
            Tok::RParen => {}
            t => panic!("symbol lib: expected ')', got {t:?}"),
        }
        (x, y)
    }
    fn align(&mut self, d: Align) -> Align {
        match self.peek() {
            Some(Tok::Word(w)) => match w.as_str() {
                "start" => {
                    self.next();
                    Align::Start
                }
                "mid" => {
                    self.next();
                    Align::Mid
                }
                "end" => {
                    self.next();
                    Align::End
                }
                _ => d,
            },
            _ => d,
        }
    }
    fn nums_until_keyword(&mut self, keywords: &[&str]) -> Vec<f32> {
        let mut v = Vec::new();
        loop {
            let numeric = match self.peek() {
                Some(Tok::Num(_)) => true,
                Some(Tok::Word(w)) => w.parse::<f32>().is_ok(),
                _ => false,
            };
            if numeric {
                v.push(self.num());
                continue;
            }
            match self.peek() {
                Some(Tok::Word(w)) if keywords.contains(&w.as_str()) || w == "}" => break,
                _ => break,
            }
        }
        v
    }
}

fn parse_lib(src: &str) -> BTreeMap<String, Symbol> {
    let mut p = P {
        toks: tokenize(src),
        i: 0,
    };
    let mut out = BTreeMap::new();
    while p.peek().is_some() {
        let name = p.word();
        let mut sym = Symbol {
            name: name.clone(),
            pins: Vec::new(),
            pin_aliases: BTreeMap::new(),
            labels: Vec::new(),
            shapes: Vec::new(),
            aliases: Vec::new(),
            hw: 0.0,
            hh: 0.0,
            gfx: (0.0, 0.0, 0.0, 0.0),
        };
        match p.next() {
            Tok::LBrace => {}
            t => panic!("symbol lib: expected '{{' after {name}, got {t:?}"),
        }
        let draw_keywords = [
            "line", "poly", "pgon", "circle", "dot", "arc", "text", "tri",
        ];
        loop {
            match p.next() {
                Tok::RBrace => break,
                Tok::Word(w) => match w.as_str() {
                    "alias" => {
                        const SECTIONS: [&str; 6] =
                            ["pin", "palias", "ref", "val", "draw", "alias"];
                        while matches!(p.peek(), Some(Tok::Word(w)) if !SECTIONS.contains(&w.as_str()))
                        {
                            sym.aliases.push(p.word());
                        }
                    }
                    "pin" => {
                        let pname = p.word();
                        let pos = p.pt();
                        sym.pins.push(Pin { name: pname, pos });
                    }
                    "palias" => {
                        const SECTIONS: [&str; 6] =
                            ["pin", "palias", "ref", "val", "draw", "alias"];
                        while matches!(p.peek(), Some(Tok::Word(w)) if !SECTIONS.contains(&w.as_str()) && w.contains('='))
                        {
                            let a = p.word();
                            let (from, to) = a
                                .split_once('=')
                                .unwrap_or_else(|| panic!("symbol lib: bad palias {a}"));
                            sym.pin_aliases.insert(from.to_string(), to.to_string());
                        }
                    }
                    "ref" | "val" => {
                        let pos = p.pt();
                        let align = p.align(Align::Mid);
                        sym.labels.push(Label {
                            kind: if w == "ref" {
                                LabelKind::Ref
                            } else {
                                LabelKind::Value
                            },
                            pos,
                            align,
                        });
                    }
                    "draw" => {
                        match p.next() {
                            Tok::LBrace => {}
                            t => panic!("symbol lib: expected '{{' after draw, got {t:?}"),
                        }
                        loop {
                            let kw = match p.next() {
                                Tok::RBrace => break,
                                Tok::Word(w2) => w2,
                                t => panic!("symbol lib: expected shape keyword, got {t:?}"),
                            };
                            match kw.as_str() {
                                "line" => {
                                    let n = p.nums_until_keyword(&draw_keywords);
                                    assert!(n.len() == 4, "line needs 4 nums");
                                    sym.shapes.push(Shape::Line((n[0], n[1]), (n[2], n[3])));
                                }
                                "poly" | "pgon" => {
                                    let n = p.nums_until_keyword(&draw_keywords);
                                    assert!(
                                        n.len() >= 6 && n.len() % 2 == 0,
                                        "{kw} needs even >=6 nums"
                                    );
                                    let pts: Vec<Pt> = n.chunks(2).map(|c| (c[0], c[1])).collect();
                                    if kw == "poly" {
                                        sym.shapes.push(Shape::Poly(pts));
                                    } else {
                                        sym.shapes.push(Shape::Pgon(pts));
                                    }
                                }
                                "circle" => {
                                    let n = p.nums_until_keyword(&draw_keywords);
                                    assert!(n.len() == 3, "circle needs 3 nums");
                                    sym.shapes.push(Shape::Circle {
                                        c: (n[0], n[1]),
                                        r: n[2],
                                    });
                                }
                                "dot" => {
                                    let n = p.nums_until_keyword(&draw_keywords);
                                    assert!(n.len() == 2, "dot needs 2 nums");
                                    sym.shapes.push(Shape::Dot((n[0], n[1])));
                                }
                                "arc" => {
                                    let n = p.nums_until_keyword(&draw_keywords);
                                    assert!(n.len() == 6, "arc needs 6 nums");
                                    sym.shapes.push(Shape::Arc {
                                        c: (n[0], n[1]),
                                        rx: n[2],
                                        ry: n[3],
                                        a0: n[4],
                                        a1: n[5],
                                    });
                                }
                                "text" => {
                                    let s = match p.next() {
                                        Tok::Str(s) => s,
                                        Tok::Word(s) => s,
                                        t => panic!("symbol lib: text needs string, got {t:?}"),
                                    };
                                    let n = p.nums_until_keyword(&draw_keywords);
                                    assert!(n.len() >= 2, "text needs x y [size]");
                                    let size = n.get(2).copied().unwrap_or(12.0);
                                    sym.shapes.push(Shape::Text(s, (n[0], n[1]), size));
                                }
                                "tri" => {
                                    let n = p.nums_until_keyword(&draw_keywords);
                                    assert!(n.len() == 6, "tri needs 6 nums");
                                    sym.shapes.push(Shape::Tri([
                                        (n[0], n[1]),
                                        (n[2], n[3]),
                                        (n[4], n[5]),
                                    ]));
                                }
                                other => panic!("symbol lib: unknown shape keyword {other}"),
                            }
                        }
                    }
                    other => panic!("symbol lib: unknown section {other} in {name}"),
                },
                t => panic!("symbol lib: unexpected token {t:?} in {name}"),
            }
        }
        finalize(&mut sym);
        // index canonical name + type aliases
        out.insert(sym.name.clone(), sym.clone());
        for a in &sym.aliases {
            let prev = out.insert(a.clone(), sym.clone());
            assert!(prev.is_none(), "symbol lib: duplicate name/alias {a}");
        }
    }
    out
}

/// Compute box half-extents from pins + shapes; pins must lie on the box edge
/// along their dominant axis so wires exit cleanly.
fn finalize(sym: &mut Symbol) {
    fn bump(p: Pt, mx: &mut f32, my: &mut f32) {
        *mx = mx.max(p.0.abs());
        *my = my.max(p.1.abs());
    }
    let mut mx = 0.0f32;
    let mut my = 0.0f32;
    for pin in &sym.pins {
        bump(pin.pos, &mut mx, &mut my);
    }
    let (mut gx0, mut gy0, mut gx1, mut gy1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for s in &sym.shapes {
        let pts: Vec<Pt> = match s {
            Shape::Line(a, b) => vec![*a, *b],
            Shape::Poly(v) | Shape::Pgon(v) => v.clone(),
            Shape::Circle { c, r } => vec![(c.0 - r, c.1 - r), (c.0 + r, c.1 + r)],
            Shape::Dot(p) => vec![(p.0 - 3.0, p.1 - 3.0), (p.0 + 3.0, p.1 + 3.0)],
            Shape::Arc { c, rx, ry, .. } => vec![(c.0 - rx, c.1 - ry), (c.0 + rx, c.1 + ry)],
            Shape::Text(t, p, size) => {
                // rendered middle-anchored at baseline p.y + 0.35*size
                let w = t.chars().count() as f32 * size * 0.55 / 2.0;
                vec![(p.0 - w, p.1 - 0.4 * size), (p.0 + w, p.1 + 0.3 * size)]
            }
            Shape::Tri(v) => v.to_vec(),
        };
        for pt in pts {
            bump(pt, &mut mx, &mut my);
            gx0 = gx0.min(pt.0);
            gy0 = gy0.min(pt.1);
            gx1 = gx1.max(pt.0);
            gy1 = gy1.max(pt.1);
        }
    }
    sym.hw = ceil10(mx);
    sym.hh = ceil10(my);
    sym.gfx = if sym.shapes.is_empty() {
        (0.0, 0.0, 0.0, 0.0)
    } else {
        (gx0, gy0, gx1, gy1)
    };
    // Engine-side glyph guard: arcs on the same baseline must not intersect
    // (overlapping sweeps render as tangled loops, e.g. inductor coils).
    let mut arcs: Vec<(f32, f32, f32)> = sym
        .shapes
        .iter()
        .filter_map(|s| match s {
            Shape::Arc { c, rx, .. } => Some((c.1, c.0 - rx, c.0 + rx)),
            _ => None,
        })
        .collect();
    arcs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    for w in arcs.windows(2) {
        if w[0].0 == w[1].0 && w[0].2 > w[1].1 {
            panic!(
                "symbol lib: `{}` has overlapping arcs at y={}: x [{}, {}] and [{}, {}]",
                sym.name, w[0].0, w[0].1, w[0].2, w[1].1, w[1].2
            );
        }
    }
}

// ---------------------------------------------------------------- public API

static LIB_MAP: std::sync::LazyLock<BTreeMap<String, Symbol>> =
    std::sync::LazyLock::new(|| parse_lib(LIB));

pub fn library() -> &'static BTreeMap<String, Symbol> {
    &LIB_MAP
}

/// Look up a symbol by canonical name or type alias (case-insensitive).
pub fn lookup(ty: &str) -> Option<&'static Symbol> {
    library().get(&ty.to_ascii_lowercase())
}

/// List canonical symbol names (keys that are their own canonical name), stable order.
pub fn names() -> Vec<&'static str> {
    library()
        .iter()
        .filter(|(k, v)| **k == v.name)
        .map(|(k, _)| k.as_str())
        .collect()
}

/// Outward normal of a pin position: the dominant axis of its offset from
/// the symbol centre.
pub fn pin_normal_local(pos: Pt) -> (i32, i32) {
    let (sx, sy) = (
        if pos.0 < 0.0 { -1 } else { 1 },
        if pos.1 < 0.0 { -1 } else { 1 },
    );
    if pos.0.abs() >= pos.1.abs() {
        (if pos.0 == 0.0 { 1 } else { sx }, 0)
    } else {
        (0, if pos.1 == 0.0 { -1 } else { sy })
    }
}

/// Rotate a point by `rot` degrees clockwise on screen (SVG y-down).
pub fn rot_pt(p: Pt, rot: i32) -> Pt {
    // 45-degree families rotate by 0.71*[c s; -s c] style maps, then callers
    // snap pins to the grid — keeps 45° glyphs usable with the Manhattan router
    let d = |v: f32| (v / CELL).round() * CELL;
    let snap = |p: Pt| (d(p.0), d(p.1));
    match rot.rem_euclid(360) {
        90 => (-p.1, p.0),
        180 => (-p.0, -p.1),
        270 => (p.1, -p.0),
        45 => snap(((p.0 - p.1) * 0.71, (p.0 + p.1) * 0.71)),
        135 => snap((-(p.0 + p.1) * 0.71, (p.0 - p.1) * 0.71)),
        225 => snap(((p.1 - p.0) * 0.71, -(p.0 + p.1) * 0.71)),
        315 => snap(((p.0 + p.1) * 0.71, (p.1 - p.0) * 0.71)),
        _ => p,
    }
}

/// The symbol's drawn-body box in part coordinates for a 90°-family rotation.
pub fn gfx_rotated(sym: &Symbol, rot: i32, cx: f32, cy: f32) -> (f32, f32, f32, f32) {
    let (x0, y0, x1, y1) = sym.gfx;
    let (x0, y0, x1, y1) = match rot.rem_euclid(360) {
        90 => (-y1, x0, -y0, x1),
        180 => (-x1, -y1, -x0, -y0),
        270 => (y0, -x1, y1, -x0),
        _ => (x0, y0, x1, y1),
    };
    (cx + x0, cy + y0, cx + x1, cy + y1)
}

/// Where a part's ref/value label renders, given its placement. Single source
/// of truth shared by the renderer and the annotation collision pass.
/// Vertical parts (rot ±90) always label on the right; other rotations use
/// the symbol's own anchors (flipped for 180).
pub fn label_anchor(
    sym: &Symbol,
    rot: i32,
    cx: f32,
    cy: f32,
    hw: f32,
    kind: LabelKind,
) -> (Pt, Align) {
    if rot.rem_euclid(180) != 0 {
        let y = if kind == LabelKind::Ref { -6.0 } else { 14.0 };
        ((cx + hw + 10.0, cy + y), Align::Start)
    } else {
        let anchor = sym.labels.iter().find(|l| l.kind == kind);
        let (mut pos, mut align) = anchor
            .map(|l| (l.pos, l.align))
            .unwrap_or(((0.0, -20.0), Align::Mid));
        if rot.rem_euclid(360) == 180 {
            pos = (-pos.0, -pos.1);
            align = match align {
                Align::Start => Align::End,
                Align::End => Align::Start,
                a => a,
            };
        } else {
            pos = rot_pt(pos, 0);
        }
        let r = rot_pt(pos, rot);
        ((cx + r.0, cy + r.1), align)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_arcs_are_rejected() {
        let src = "coil {\n pin 1 (-40,0)\n pin 2 (40,0)\n draw {\n arc -27 0 13 13 180 360\n arc -9 0 13 13 180 360\n }\n }";
        let result = std::panic::catch_unwind(|| parse_lib(src));
        assert!(
            result.is_err(),
            "overlapping arcs must fail the library load"
        );
    }

    #[test]
    fn lib_parses_and_lookups() {
        let lib = library();
        assert!(
            lib.len() >= 20,
            "expected >=20 canonical symbols, got {}",
            lib.len()
        );
        for r in ["resistor", "res", "r", "RESISTOR"] {
            assert!(lookup(r).is_some(), "{r} should resolve");
        }
        let res = lookup("R").unwrap();
        assert_eq!(res.name, "resistor");
        assert_eq!(res.hw, 40.0);
        assert!(res.pin("1").is_some() && res.pin("2").is_some());
        let dio = lookup("diode").unwrap();
        assert_eq!(dio.pin("1").unwrap().name, "A");
        assert_eq!(dio.pin("K").unwrap().pos, (40.0, 0.0));
        let bat = lookup("battery").unwrap();
        assert_eq!(bat.pin("+").unwrap().pos, (0.0, -40.0));
    }

    #[test]
    fn pins_on_box_edge() {
        for sym in library().values() {
            for pin in &sym.pins {
                let on_x =
                    (pin.pos.0.abs() - sym.hw).abs() < 0.01 && pin.pos.1.abs() <= sym.hh + 0.01;
                let on_y =
                    (pin.pos.1.abs() - sym.hh).abs() < 0.01 && pin.pos.0.abs() <= sym.hw + 0.01;
                assert!(
                    on_x || on_y,
                    "{} pin {} at {:?} not on box edge hw={} hh={}",
                    sym.name,
                    pin.name,
                    pin.pos,
                    sym.hw,
                    sym.hh
                );
            }
        }
    }

    #[test]
    fn rotation() {
        assert_eq!(rot_pt((-40.0, 0.0), 90), (0.0, -40.0)); // pin1 left -> top
        assert_eq!(rot_pt((40.0, 0.0), 90), (0.0, 40.0)); // pin2 right -> bottom
        assert_eq!(rot_pt((-40.0, 0.0), 270), (0.0, 40.0)); // pin1 left -> bottom
        assert_eq!(rot_pt((1.0, 0.0), 90), (0.0, 1.0)); // right -> down (screen CW)
    }
}
