//! CIR language front-end: tokenizer, line-oriented parser, validator.
//!
//! Design for AI authors: one fact per line, order-free, no coordinates,
//! every error cites `line:col` and lists valid alternatives so the author
//! can self-correct without round-trips.

use crate::model::*;
use crate::symbols;
use std::collections::{BTreeMap, BTreeSet};

/// Largest `place REF at COL ROW` coordinate: the grid the router allocates
/// grows with the packed canvas, so hints stay inside a sane cell range.
const PLACE_MAX: i32 = 50;

pub fn parse(src: &str) -> (Circuit, Vec<Diagnostic>) {
    let mut b = Builder::default();
    // a UTF-8 BOM is not part of the first word
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    for (idx, text) in src.lines().enumerate() {
        b.line(idx as u32 + 1, text);
    }
    b.finish()
}

// ---------------------------------------------------------------- tokens

#[derive(Debug, Clone)]
enum Tok {
    Word(String, u32),
    Quoted(String, u32),
    Colon(u32),
}

fn tokenize(text: &str) -> (Vec<Tok>, Option<(u32, String)>) {
    let mut toks = Vec::new();
    let mut chars = text.chars().peekable();
    let mut col = 0u32;
    while let Some(&c) = chars.peek() {
        col += 1;
        if c.is_whitespace() {
            chars.next();
        } else if c == '#' || (c == '/' && chars.peek() == Some(&'/')) {
            // comment: rest of line consumed by caller via remainder
            break;
        } else if c == '"' {
            chars.next();
            let start = col;
            let mut s = String::new();
            let mut closed = false;
            for c2 in chars.by_ref() {
                col += 1;
                if c2 == '"' {
                    closed = true;
                    break;
                }
                s.push(c2);
            }
            if !closed {
                return (toks, Some((start, "unterminated string".into())));
            }
            toks.push(Tok::Quoted(s, start));
        } else if c == ':' {
            chars.next();
            toks.push(Tok::Colon(col));
        } else {
            let start = col;
            let mut s = String::new();
            while let Some(&c2) = chars.peek() {
                if c2.is_whitespace() || c2 == '"' || c2 == ':' || c2 == '#' {
                    break;
                }
                if c2 == '/' && chars.clone().nth(1) == Some('/') {
                    break;
                }
                s.push(c2);
                col += 1;
                chars.next();
            }
            toks.push(Tok::Word(s, start));
        }
    }
    (toks, None)
}

fn pin_ref(word: &str, col: u32, line: u32) -> Result<PinRef, Diagnostic> {
    let (part, pin) = word.split_once('.').ok_or_else(|| {
        Diagnostic::error(line, col, format!("expected `part.pin`, got `{word}`"))
    })?;
    if part.is_empty() || pin.is_empty() {
        return Err(Diagnostic::error(
            line,
            col,
            format!("expected `part.pin`, got `{word}`"),
        ));
    }
    Ok(PinRef {
        designator: part.to_string(),
        pin: pin.to_string(),
        line,
    })
}

// ---------------------------------------------------------------- builder

struct NetAcc {
    pins: Vec<PinRef>,
    force: RailForce,
    named: bool,
    line: u32,
}

#[derive(Default)]
struct Builder {
    title: Option<String>,
    theme: Option<String>,
    parts: Vec<Part>,
    nets: BTreeMap<String, NetAcc>,
    auto_nets: u32,
    diags: Vec<Diagnostic>,
    hint_place: Vec<PlaceHint>,
    hint_orient: BTreeMap<String, Orient>,
    marks: Vec<Mark>,
    flows: Vec<Flow>,
    emph_nets: BTreeSet<String>,
    notes: Vec<(String, String, u32)>,
}

impl Builder {
    fn line(&mut self, no: u32, text: &str) {
        let (toks, comment_err) = tokenize(text);
        if let Some((col, msg)) = comment_err {
            self.diags.push(Diagnostic::error(no, col, msg));
        }
        if toks.is_empty() {
            return;
        }
        let head = match &toks[0] {
            Tok::Word(w, _) => w.to_ascii_lowercase(),
            Tok::Quoted(_, col) => {
                self.diags.push(Diagnostic::error(
                    no,
                    *col,
                    "expected a keyword or part type",
                ));
                return;
            }
            Tok::Colon(col) => {
                self.diags
                    .push(Diagnostic::error(no, *col, "unexpected ':'"));
                return;
            }
        };
        let rest = &toks[1..];
        let r = match head.as_str() {
            "circuit" | "title" => self.declare_title(no, rest),
            "theme" => self.declare_theme(no, rest),
            "net" => self.declare_net(no, rest),
            "connect" => self.declare_connect(no, rest),
            "rail" => self.declare_rail(no, rest),
            "place" => self.declare_place(no, rest),
            "orient" => self.declare_orient(no, rest),
            "mark" => self.declare_mark(no, rest),
            "flow" => self.declare_flow(no, rest),
            "emph" => self.declare_emph(no, rest),
            "note" => self.declare_note(no, rest),
            _ => self.declare_part(no, &toks),
        };
        if let Err(d) = r {
            self.diags.push(d);
        }
    }

    fn err(&self, no: u32, col: u32, msg: impl Into<String>) -> Diagnostic {
        Diagnostic::error(no, col, msg)
    }

    fn declare_title(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        match rest.first() {
            Some(Tok::Quoted(s, _)) | Some(Tok::Word(s, _)) => {
                self.title = Some(s.clone());
                Ok(())
            }
            t => Err(self.err_at(
                no,
                t.unwrap_or(&Tok::Colon(0)),
                "circuit/title expects a name string",
            )),
        }
    }

    /// `theme light|dark` — the look this circuit asks for. Validated here so
    /// a typo names the valid themes instead of silently drawing another one.
    fn declare_theme(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        let name = match rest.first() {
            Some(Tok::Word(w, _)) => w.to_ascii_lowercase(),
            Some(t) => return Err(self.err_at(no, t, "theme expects a name: theme light|dark")),
            None => return Err(self.err(no, 0, "theme expects a name: theme light|dark")),
        };
        if let Some(t) = rest.get(1) {
            return Err(self.err_at(no, t, "theme takes one name and nothing else"));
        }
        if crate::theme::by_name(&name).is_none() {
            return Err(self.err(
                no,
                0,
                format!(
                    "unknown theme `{name}` (use {})",
                    crate::theme::NAMES.join(" | ")
                ),
            ));
        }
        self.theme = Some(name);
        Ok(())
    }

    fn declare_net(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        let name = match rest.first() {
            Some(Tok::Word(w, _)) if !w.eq_ignore_ascii_case("as") => w.clone(),
            Some(t) => return Err(self.err_at(no, t, "expected a net name")),
            None => {
                return Err(self.err_at(
                    no,
                    &Tok::Colon(0),
                    "net needs a name and at least one pin",
                ));
            }
        };
        let after_name = &rest[1..];
        let body = match after_name.first() {
            Some(Tok::Colon(_)) => &after_name[1..],
            Some(Tok::Word(w, col)) if w.eq_ignore_ascii_case("as") => {
                // `net gnd as ground` (no pins yet)
                let class = after_name
                    .get(1)
                    .ok_or_else(|| self.err(no, *col, "expected rail class after 'as'"))?;
                let force = rail_force_word(class, no)?;
                self.force_entry(&name, force);
                return Ok(());
            }
            Some(t) => return Err(self.err_at(no, t, "expected ':' after net name")),
            None => {
                return Err(self.err(no, 0, format!("net {name}: needs at least one `part.pin`")));
            }
        };
        let mut pins = Vec::new();
        let mut i = 0;
        while i < body.len() {
            match &body[i] {
                Tok::Word(w, col) if w.eq_ignore_ascii_case("as") => {
                    let class = body.get(i + 1).ok_or_else(|| {
                        self.err(
                            no,
                            *col,
                            "expected rail class after 'as' (ground|power|plain)",
                        )
                    })?;
                    let force = rail_force_word(class, no)?;
                    self.acc(&name, no).force = force;
                    i += 2;
                }
                Tok::Word(w, col) => {
                    pins.push(pin_ref(w, *col, no)?);
                    i += 1;
                }
                t => return Err(self.err_at(no, t, "expected `part.pin`")),
            }
        }
        if pins.is_empty() {
            return Err(self.err(no, 0, format!("net {name}: needs at least one `part.pin`")));
        }
        let acc = self.acc(&name, no);
        acc.pins.extend(pins);
        Ok(())
    }

    fn declare_connect(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        let mut words = Vec::new();
        for t in rest {
            match t {
                Tok::Word(w, _) => words.push(w.clone()),
                t => return Err(self.err_at(no, t, "expected `part.pin`")),
            }
        }
        if words.len() < 2 {
            return Err(self.err(no, 0, "connect needs two `part.pin` endpoints"));
        }
        let a = pin_ref(&words[0], 0, no)?;
        let b = pin_ref(&words[1], 0, no)?;
        let (name, named) = if words.len() >= 4 && words[2].eq_ignore_ascii_case("as") {
            (words[3].clone(), true)
        } else if words.len() == 2 {
            self.auto_nets += 1;
            (format!("n{}", self.auto_nets), false)
        } else {
            return Err(self.err(no, 0, "connect syntax: connect part.pin part.pin [as NAME]"));
        };
        let acc = self.acc(&name, no);
        acc.named |= named;
        acc.pins.push(a);
        acc.pins.push(b);
        Ok(())
    }

    fn declare_rail(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        let name = match rest.first() {
            Some(Tok::Word(w, _)) => w.clone(),
            _ => return Err(self.err(no, 0, "rail expects: rail NAME (ground|power|plain)")),
        };
        let force = match rest.get(1) {
            Some(t) => rail_force_word(t, no)?,
            None => return Err(self.err(no, 0, "rail expects a class: ground|power|plain")),
        };
        self.force_entry(&name, force);
        Ok(())
    }

    fn declare_place(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        let words: Vec<(String, u32)> = rest
            .iter()
            .filter_map(|t| match t {
                Tok::Word(w, c) => Some((w.clone(), *c)),
                _ => None,
            })
            .collect();
        if words.len() < 3 {
            return Err(self.err(
                no,
                0,
                "place syntax: place REF (left|right|above|below) OTHER | place REF at COL ROW",
            ));
        }
        let part = words[0].0.clone();
        let mode = words[1].0.to_ascii_lowercase();
        let hint = match mode.as_str() {
            "right" | "left" | "above" | "over" | "below" | "under" => PlaceHint {
                part,
                mode: match mode.as_str() {
                    "right" => PlaceMode::Right,
                    "left" => PlaceMode::Left,
                    "above" | "over" => PlaceMode::Above,
                    _ => PlaceMode::Below,
                },
                target: words[2].0.clone(),
                col: 0,
                row: 0,
                line: no,
            },
            "at" => {
                let Some(row_tok) = words.get(3) else {
                    return Err(self.err(
                        no,
                        words[2].1,
                        "place at: expected `place REF at COL ROW`",
                    ));
                };
                if let Some((_, col4)) = words.get(4) {
                    return Err(self.err(no, *col4, "place at: unexpected extra argument"));
                }
                let col: i32 = words[2]
                    .0
                    .parse()
                    .map_err(|_| self.err(no, words[2].1, "place at: COL must be an integer"))?;
                let row: i32 = row_tok
                    .0
                    .parse()
                    .map_err(|_| self.err(no, row_tok.1, "place at: ROW must be an integer"))?;
                // the router allocates one A* state per grid cell: far-away
                // cells would allocate gigabytes, so bound the hint grid
                if !(-PLACE_MAX..=PLACE_MAX).contains(&col)
                    || !(-PLACE_MAX..=PLACE_MAX).contains(&row)
                {
                    return Err(self.err(
                        no,
                        words[2].1,
                        format!("place at: COL and ROW must be within ±{PLACE_MAX}"),
                    ));
                }
                PlaceHint {
                    part,
                    mode: PlaceMode::At,
                    target: String::new(),
                    col,
                    row,
                    line: no,
                }
            }
            other => {
                return Err(self.err(
                    no,
                    words[1].1,
                    format!("unknown placement '{other}' (use left|right|above|below|at)"),
                ));
            }
        };
        self.hint_place.push(hint);
        Ok(())
    }

    fn declare_orient(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        let part = match rest.first() {
            Some(Tok::Word(w, _)) => w.clone(),
            _ => {
                return Err(self.err(
                    no,
                    0,
                    "orient syntax: orient REF (auto|h|v|0|45|90|135|180|225|270|315)",
                ));
            }
        };
        let mode = match rest.get(1) {
            Some(Tok::Word(w, _)) => w.to_ascii_lowercase(),
            _ => {
                return Err(self.err(
                    no,
                    0,
                    "orient needs a mode: auto|h|v|0|45|90|135|180|225|270|315",
                ));
            }
        };
        let o = match mode.as_str() {
            "auto" => Orient::Auto,
            "h" | "horizontal" => Orient::Horiz,
            "v" | "vertical" => Orient::Vert,
            "0" | "45" | "90" | "135" | "180" | "225" | "270" | "315" => {
                Orient::Deg(mode.parse().unwrap())
            }
            other => {
                return Err(self.err(
                    no,
                    0,
                    format!(
                        "unknown orientation '{other}' (use auto|h|v|0|45|90|135|180|225|270|315)"
                    ),
                ));
            }
        };
        self.hint_orient.insert(part, o);
        Ok(())
    }

    fn declare_part(&mut self, no: u32, toks: &[Tok]) -> Result<(), Diagnostic> {
        let ty = match &toks[0] {
            Tok::Word(w, _) => w.clone(),
            t => return Err(self.err_at(no, t, "expected a part type")),
        };
        let designator = match toks.get(1) {
            Some(Tok::Word(w, _)) => w.clone(),
            Some(t) => return Err(self.err_at(no, t, "expected a reference designator (e.g. R1)")),
            None => return Err(self.err(no, 0, "part line needs: TYPE REF [value] [key=value]")),
        };
        let mut value: Option<String> = None;
        let mut note: Option<String> = None;
        let mut i = 2;
        while i < toks.len() {
            match &toks[i] {
                Tok::Word(w, col) => {
                    if w.ends_with('=') {
                        // value="10k 5%" splits into word + quoted token
                        if let Some(Tok::Quoted(q, _)) = toks.get(i + 1) {
                            let key = &w[..w.len() - 1];
                            set_attr(key, Some(q), &mut value, &mut note)
                                .map_err(|m| self.err(no, *col, m))?;
                            i += 2;
                            continue;
                        }
                    }
                    if let Some((key, val)) = w.split_once('=') {
                        set_attr(key, Some(val), &mut value, &mut note)
                            .map_err(|m| self.err(no, *col, m))?;
                    } else if value.is_none() {
                        value = Some(w.clone());
                    } else {
                        return Err(self.err(
                            no,
                            *col,
                            format!("unexpected `{w}` (attrs: value= note=)"),
                        ));
                    }
                    i += 1;
                }
                Tok::Quoted(s, col) => {
                    if value.is_none() {
                        value = Some(s.clone());
                    } else {
                        return Err(self.err(
                            no,
                            *col,
                            "unexpected string (quote values via value=\"...\")",
                        ));
                    }
                    i += 1;
                }
                Tok::Colon(col) => return Err(self.err(no, *col, "unexpected ':'")),
            }
        }
        self.parts.push(Part {
            ty,
            designator,
            value,
            note,
            line: no,
        });
        Ok(())
    }

    // ---- net accumulator helpers

    fn acc(&mut self, name: &str, line: u32) -> &mut NetAcc {
        self.nets.entry(name.to_string()).or_insert_with(|| NetAcc {
            pins: Vec::new(),
            force: RailForce::Auto,
            named: false,
            line,
        })
    }

    fn force_entry(&mut self, name: &str, force: RailForce) {
        self.acc(name, 0).force = force;
    }

    // ---- finalize: merge nets, validate against the symbol library

    fn finish(mut self) -> (Circuit, Vec<Diagnostic>) {
        let mut warnings = Vec::new();
        // duplicate designators
        let mut seen = std::collections::BTreeSet::new();
        self.parts.retain(|p| {
            if !seen.insert(p.designator.clone()) {
                self.diags.push(Diagnostic::error(
                    p.line,
                    0,
                    format!("duplicate designator `{}`", p.designator),
                ));
                false
            } else {
                true
            }
        });

        // part type + pin validation, dedupe net pins, cross-net pin conflicts
        let mut connected: std::collections::BTreeSet<String> = Default::default();
        let mut pin_owner: std::collections::BTreeMap<String, String> = Default::default();
        let mut nets = Vec::new();
        for (name, acc) in self.nets {
            let mut pins: Vec<PinRef> = Vec::new();
            let mut keyset = std::collections::BTreeSet::new();
            for pref in &acc.pins {
                let part = self.parts.iter().find(|p| p.designator == pref.designator);
                let Some(part) = part else {
                    self.diags.push(Diagnostic::error(
                        pref.line,
                        0,
                        format!(
                            "unknown part `{}` in net `{name}` (declared parts: {})",
                            pref.designator,
                            self.parts
                                .iter()
                                .map(|p| p.designator.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    ));
                    continue;
                };
                let Some(sym) = symbols::lookup(&part.ty) else {
                    // reported below in part validation
                    continue;
                };
                // canonical pin name: downstream passes key pins by
                // `designator.pin`, so aliases and case must resolve here
                let Some(canon) = sym.pin(&pref.pin).map(|p| p.name.clone()) else {
                    let mut list = sym.pin_names().join(" ");
                    let mut extra: Vec<&str> = sym.pin_aliases.keys().map(|s| s.as_str()).collect();
                    extra.sort_unstable();
                    if !extra.is_empty() {
                        list = format!("{list} (aliases: {})", extra.join(" "));
                    }
                    self.diags.push(Diagnostic::error(
                        pref.line,
                        0,
                        format!(
                            "{} ({}) has no pin `{}`; pins: {}",
                            part.designator, part.ty, pref.pin, list
                        ),
                    ));
                    continue;
                };
                let key = format!("{}.{}", pref.designator, canon);
                if !keyset.insert(key.clone()) {
                    warnings.push(Diagnostic::warning(
                        pref.line,
                        0,
                        format!("pin `{key}` listed twice in net `{name}`"),
                    ));
                    continue;
                }
                if let Some(other) = pin_owner.get(&key) {
                    self.diags.push(Diagnostic::error(
                        pref.line,
                        0,
                        format!("pin `{key}` is in nets `{other}` and `{name}` — a pin belongs to exactly one net"),
                    ));
                    continue;
                }
                pin_owner.insert(key.clone(), name.clone());
                connected.insert(part.designator.clone());
                pins.push(PinRef {
                    designator: pref.designator.clone(),
                    pin: canon,
                    line: pref.line,
                });
            }
            match pins.len() {
                0 => continue, // every pin invalid or none declared
                1 => warnings.push(Diagnostic::warning(
                    acc.line,
                    0,
                    format!(
                        "net `{name}` has a single pin ({}.{}) — nothing else connects to it",
                        pins[0].designator, pins[0].pin
                    ),
                )),
                _ => {}
            }
            nets.push(Net {
                name,
                pins,
                rail: acc.force,
                named: acc.named,
            });
        }

        // unknown part types (with edit-distance suggestion)
        for part in &self.parts {
            if symbols::lookup(&part.ty).is_none() {
                let candidates = symbols::library().keys().cloned().collect::<Vec<_>>();
                let best = closest(&part.ty, &candidates);
                let hint = best
                    .map(|b| format!(" — did you mean `{b}`?"))
                    .unwrap_or_default();
                self.diags.push(Diagnostic::error(
                    part.line,
                    0,
                    format!(
                        "unknown part type `{}`{hint}; run `cir parts` for the list",
                        part.ty
                    ),
                ));
            }
        }
        // floating parts, and 2-pin parts with one leg in mid-air (a pin with
        // no net gets neither a wire nor a symbol, so the part reads as
        // floating). Unused pins on 3+ pin symbols are normal: transformer
        // centre taps, unused IC control pins.
        for part in &self.parts {
            if !connected.contains(&part.designator) {
                warnings.push(Diagnostic::warning(
                    part.line,
                    0,
                    format!("part `{}` is not connected to any net", part.designator),
                ));
                continue;
            }
            if let Some(sym) = symbols::lookup(&part.ty) {
                if sym.pins.len() != 2 {
                    continue;
                }
                let loose: Vec<&str> = sym
                    .pins
                    .iter()
                    .filter(|p| !pin_owner.contains_key(&format!("{}.{}", part.designator, p.name)))
                    .map(|p| p.name.as_str())
                    .collect();
                if !loose.is_empty() {
                    warnings.push(Diagnostic::warning(
                        part.line,
                        0,
                        format!(
                            "part `{}` has no net on pin {}",
                            part.designator,
                            loose.join(", ")
                        ),
                    ));
                }
            }
        }
        // hint references
        for h in &self.hint_place {
            if !self.parts.iter().any(|p| p.designator == h.part) {
                self.diags.push(Diagnostic::error(
                    h.line,
                    0,
                    format!("place: unknown part `{}`", h.part),
                ));
            }
            if h.mode != PlaceMode::At && !self.parts.iter().any(|p| p.designator == h.target) {
                self.diags.push(Diagnostic::error(
                    h.line,
                    0,
                    format!("place: unknown target part `{}`", h.target),
                ));
            }
        }
        for r in self.hint_orient.keys() {
            if !self.parts.iter().any(|p| p.designator == *r) {
                self.diags.push(Diagnostic::error(
                    0,
                    0,
                    format!("orient: unknown part `{r}`"),
                ));
            }
        }

        // notes attach to parts (resolved here so order is free)
        for (part, text, line) in &self.notes {
            match self.parts.iter().position(|p| p.designator == *part) {
                Some(idx) => self.parts[idx].note = Some(text.clone()),
                None => self.diags.push(Diagnostic::error(
                    *line,
                    0,
                    format!(
                        "note: unknown part `{part}` (parts: {})",
                        self.parts
                            .iter()
                            .map(|p| p.designator.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )),
            }
        }

        // mark/flow/emph references
        let net_names: BTreeSet<String> = nets.iter().map(|n| n.name.clone()).collect();
        for m in &mut self.marks {
            if !net_names.contains(&m.net) {
                self.diags.push(Diagnostic::error(
                    m.line,
                    0,
                    format!(
                        "mark: unknown net `{}` (nets: {})",
                        m.net,
                        list_nets(&net_names)
                    ),
                ));
            }
            if let Some(key) = &m.at_pin {
                let Some((part, pin)) = key.split_once('.') else {
                    continue;
                };
                if let Some(p) = self.parts.iter().find(|p| p.designator == part) {
                    if let Some(sym) = symbols::lookup(&p.ty) {
                        // same canonicalisation as net pins: the layout keys
                        // positions by `designator.canonical_pin`
                        match sym.pin(pin) {
                            Some(canon) => m.at_pin = Some(format!("{part}.{}", canon.name)),
                            None => self.diags.push(Diagnostic::error(
                                m.line,
                                0,
                                format!(
                                    "mark at: {} ({}) has no pin `{}`; pins: {}",
                                    p.designator,
                                    p.ty,
                                    pin,
                                    sym.pin_names().join(" ")
                                ),
                            )),
                        }
                    }
                } else {
                    self.diags.push(Diagnostic::error(
                        m.line,
                        0,
                        format!("mark at: unknown part `{part}`"),
                    ));
                }
            }
        }
        for f in &self.flows {
            if !net_names.contains(&f.net) {
                self.diags.push(Diagnostic::error(
                    f.line,
                    0,
                    format!(
                        "flow: unknown net `{}` (nets: {})",
                        f.net,
                        list_nets(&net_names)
                    ),
                ));
            }
        }
        for e in &self.emph_nets {
            if !net_names.contains(e) {
                self.diags.push(Diagnostic::error(
                    0,
                    0,
                    format!("emph: unknown net `{e}` (nets: {})", list_nets(&net_names)),
                ));
            }
        }

        self.diags.extend(warnings);
        nets.sort_by(|a, b| a.name.cmp(&b.name));
        self.parts.sort_by(|a, b| a.designator.cmp(&b.designator));

        let circuit = Circuit {
            title: self.title,
            theme: self.theme,
            parts: self.parts,
            nets,
            hints: Hints {
                place: self.hint_place,
                orient: self.hint_orient,
            },
            marks: self.marks,
            flows: self.flows,
            emph: self.emph_nets,
        };
        (circuit, self.diags)
    }

    fn declare_mark(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        let net = match rest.first() {
            Some(Tok::Word(w, _)) => w.clone(),
            _ => return Err(self.err(no, 0, "mark syntax: mark NET \"text\" [at part.pin]")),
        };
        let text = match rest.get(1) {
            Some(Tok::Quoted(s, _)) => s.clone(),
            Some(Tok::Word(s, _)) => s.clone(),
            _ => {
                return Err(self.err(
                    no,
                    0,
                    "mark needs a text string (quote it if it has spaces)",
                ));
            }
        };
        let at_pin = match rest.get(2) {
            None => None,
            Some(Tok::Word(w, col)) if w.eq_ignore_ascii_case("at") => match rest.get(3) {
                Some(Tok::Word(p, _)) => {
                    let pr = pin_ref(p, 0, no)?;
                    Some(format!("{}.{}", pr.designator, pr.pin))
                }
                _ => return Err(self.err(no, *col, "at expects `part.pin`")),
            },
            Some(t) => return Err(self.err_at(no, t, "expected `at part.pin` (or nothing)")),
        };
        self.marks.push(Mark {
            net,
            text,
            at_pin,
            line: no,
        });
        Ok(())
    }

    fn declare_flow(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        let net = match rest.first() {
            Some(Tok::Word(w, _)) => w.clone(),
            _ => return Err(self.err(no, 0, "flow syntax: flow NET [reverse]")),
        };
        let reverse = match rest.get(1) {
            None => false,
            Some(Tok::Word(w, col)) if w.eq_ignore_ascii_case("reverse") => true,
            Some(t) => return Err(self.err_at(no, t, "expected `reverse` (or nothing)")),
        };
        self.flows.push(Flow {
            net,
            reverse,
            line: no,
        });
        Ok(())
    }

    fn declare_emph(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        let net = match rest.first() {
            Some(Tok::Word(w, _)) => w.clone(),
            _ => return Err(self.err(no, 0, "emph syntax: emph NET")),
        };
        self.emph_nets.insert(net);
        Ok(())
    }

    fn declare_note(&mut self, no: u32, rest: &[Tok]) -> Result<(), Diagnostic> {
        let part = match rest.first() {
            Some(Tok::Word(w, _)) => w.clone(),
            _ => return Err(self.err(no, 0, "note syntax: note PART \"text\"")),
        };
        let text = match rest.get(1) {
            Some(Tok::Quoted(s, _)) => s.clone(),
            Some(Tok::Word(s, _)) => s.clone(),
            _ => return Err(self.err(no, 0, "note needs a text string")),
        };
        self.notes.push((part, text, no));
        Ok(())
    }

    fn err_at(&self, no: u32, t: &Tok, msg: &str) -> Diagnostic {
        let col = match t {
            Tok::Word(_, c) | Tok::Quoted(_, c) | Tok::Colon(c) => *c,
        };
        Diagnostic::error(no, col, msg.to_string())
    }
}

fn list_nets(names: &BTreeSet<String>) -> String {
    let mut v: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    v.sort_unstable();
    v.join(", ")
}

fn set_attr(
    key: &str,
    val: Option<&str>,
    value: &mut Option<String>,
    note: &mut Option<String>,
) -> Result<(), String> {
    let v = val.unwrap_or("").to_string();
    match key.to_ascii_lowercase().as_str() {
        "value" | "val" => {
            *value = Some(v);
            Ok(())
        }
        "note" | "label" => {
            *note = Some(v);
            Ok(())
        }
        other => Err(format!(
            "unknown attribute `{other}=` (known: value= note=)"
        )),
    }
}

fn rail_force_word(t: &Tok, no: u32) -> Result<RailForce, Diagnostic> {
    let (w, col) = match t {
        Tok::Word(w, c) => (w.to_ascii_lowercase(), *c),
        _ => {
            return Err(Diagnostic::error(
                no,
                0,
                "expected rail class: ground|power|plain",
            ));
        }
    };
    match w.as_str() {
        "ground" | "gnd" => Ok(RailForce::Ground),
        "power" | "vcc" => Ok(RailForce::Power),
        "plain" | "signal" | "none" => Ok(RailForce::Plain),
        other => Err(Diagnostic::error(
            no,
            col,
            format!("unknown rail class `{other}` (use ground|power|plain)"),
        )),
    }
}

fn closest(word: &str, candidates: &[String]) -> Option<String> {
    let wl = word.to_ascii_lowercase();
    candidates
        .iter()
        .map(|c| (lev(&wl, &c.to_ascii_lowercase()), c))
        .filter(|(d, _)| *d <= 2.max(wl.len() / 3))
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c.clone())
}

fn lev(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + if ca == cb { 0 } else { 1 };
            let del = prev[j + 1] + 1;
            let ins = cur[j] + 1;
            cur.push(sub.min(del).min(ins));
        }
        prev = cur;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn parses_divider() {
        let (c, diags) = parse(DIVIDER);
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(c.title.as_deref(), Some("Voltage divider"));
        assert_eq!(c.parts.len(), 3);
        assert_eq!(c.nets.len(), 3);
        assert_eq!(c.net("supply").unwrap().pins.len(), 2);
        assert_eq!(c.net("gnd").unwrap().rail_class(), Some(RailClass::Ground));
        assert_eq!(c.net("out").unwrap().rail_class(), None);
        assert_eq!(c.part("R1").unwrap().value.as_deref(), Some("10k"));
    }

    #[test]
    fn connect_and_attrs() {
        let (c, diags) = parse(
            "vsource V1 9V\ncapacitor C1 value=\"100n 10%\" note=decoupling\nconnect V1.+ C1.1 as vraw\nconnect C1.2 V1.-\n",
        );
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(c.part("C1").unwrap().value.as_deref(), Some("100n 10%"));
        assert_eq!(c.part("C1").unwrap().note.as_deref(), Some("decoupling"));
        assert!(c.net("vraw").unwrap().named);
        assert!(!c.net("n1").unwrap().named);
        assert_eq!(c.net("n1").unwrap().pins.len(), 2);
    }

    #[test]
    fn explanatory_annotations_parse() {
        let (c, diags) = parse(
            "battery V1 9V\nresistor R1 10k\nresistor R2 10k\nnet out: R1.2 R2.1\nmark out \"6 V — half the input\" at R1.2\nmark out mid\nflow out\nemph out\n",
        );
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(c.marks.len(), 2);
        assert_eq!(c.marks[0].text, "6 V — half the input");
        assert_eq!(c.marks[0].at_pin.as_deref(), Some("R1.2"));
        assert_eq!(c.marks[1].text, "mid");
        assert_eq!(c.flows.len(), 1);
        assert!(!c.flows[0].reverse);
        assert!(c.emph.contains("out"));
    }

    #[test]
    fn annotation_errors_name_the_nets() {
        let (_, diags) = parse(
            "resistor R1 1k\nmark nowhere \"x\"\nflow nowhere reverse\nemph nowhere\nmark out \"y\" at R1.9\n",
        );
        let msgs: Vec<String> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| d.msg.clone())
            .collect();
        assert!(
            msgs.iter()
                .any(|m| m.contains("mark: unknown net `nowhere`")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("flow: unknown net `nowhere`")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("emph: unknown net `nowhere`")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter().any(|m| m.contains("has no pin `9`")),
            "{msgs:?}"
        );
    }

    #[test]
    fn errors_are_self_correcting() {
        let (_, diags) = parse("resistor R1 1k\nnet a: R1.9\nnpn Q1\nnet b: Q1.D\nresistr PX 1\n");
        let msgs: Vec<String> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| d.msg.clone())
            .collect();
        assert!(
            msgs.iter()
                .any(|m| m.contains("no pin `9`") && m.contains("pins: 1 2")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("no pin `D`") && m.contains("B C E")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter().any(|m| m.contains("did you mean `resistor`")),
            "{msgs:?}"
        );
    }

    #[test]
    fn theme_directive() {
        let (c, diags) = parse("theme dark\nresistor R1 1k\nnet a: R1.1 R1.2\n");
        assert!(
            diags.iter().all(|d| d.severity != Severity::Error),
            "{diags:?}"
        );
        assert_eq!(c.theme.as_deref(), Some("dark"));
        // case-insensitive; a later directive wins
        let (c, _) = parse("theme LIGHT\ntheme dark\nresistor R1 1k\nnet a: R1.1 R1.2\n");
        assert_eq!(c.theme.as_deref(), Some("dark"));
        // a typo names the valid themes instead of drawing another one
        let (_, diags) = parse("theme drak\nresistor R1 1k\nnet a: R1.1 R1.2\n");
        assert!(
            diags.iter().any(|d| d.severity == Severity::Error
                && d.msg.contains("unknown theme `drak`")
                && d.msg.contains("light | dark")),
            "{diags:?}"
        );
        let (_, diags) = parse("theme\nresistor R1 1k\nnet a: R1.1 R1.2\n");
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.msg.contains("theme expects a name")),
            "{diags:?}"
        );
        let (_, diags) = parse("theme dark extra\nresistor R1 1k\nnet a: R1.1 R1.2\n");
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.msg.contains("one name")),
            "{diags:?}"
        );
        // absent: the CLI default applies
        let (c, _) = parse("resistor R1 1k\nnet a: R1.1 R1.2\n");
        assert_eq!(c.theme, None);
    }

    #[test]
    fn place_hint_errors_instead_of_panicking() {
        let (_, diags) = parse("resistor R1 1k\nnet a: R1.1 R1.2\nplace R1 at 5\n");
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.msg.contains("place REF at COL ROW")),
            "{diags:?}"
        );
        let (_, diags) =
            parse("resistor R1 1k\nnet a: R1.1 R1.2\nplace R1 at 999999999 999999999\n");
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.msg.contains("within")),
            "{diags:?}"
        );
        let (_, diags) = parse("resistor R1 1k\nnet a: R1.1 R1.2\nplace R1 at 1 2 3\n");
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.msg.contains("extra")),
            "{diags:?}"
        );
    }

    #[test]
    fn pin_aliases_and_case_resolve_to_canonical_names() {
        let (c, diags) = parse("npn Q1\nnet a: Q1.b Q1.c Q1.e\nmark a \"x\" at Q1.e\n");
        assert!(
            diags.iter().all(|d| d.severity != Severity::Error),
            "{diags:?}"
        );
        let names: Vec<&str> = c
            .net("a")
            .unwrap()
            .pins
            .iter()
            .map(|p| p.pin.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["B", "C", "E"],
            "pins must be canonical for the layout passes"
        );
        assert_eq!(c.marks[0].at_pin.as_deref(), Some("Q1.E"));
    }

    #[test]
    fn unconnected_pin_warns() {
        // a 2-pin part with one leg floating is almost always an authoring slip
        let (_, diags) = parse("resistor R1 1k\nnet a: R1.1 R2.1\nresistor R2 1k\n");
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Warning
                    && d.msg.contains("`R1` has no net on pin 2")),
            "{diags:?}"
        );
        // unused pins on 3+ pin symbols (transformer CT, IC control pins) are normal
        let (_, diags) = parse("transformer T1\nnet a: T1.p1 T1.p2\nnet b: T1.s1 T1.s2\n");
        assert!(
            !diags.iter().any(|d| d.msg.contains("no net on pin")),
            "{diags:?}"
        );
    }

    #[test]
    fn utf8_bom_is_ignored() {
        // editors on Windows save a BOM; it must not become part of the word
        let (c, diags) = parse("\u{feff}resistor R1 1k\nnet a: R1.1 R1.2\n");
        assert!(
            diags.iter().all(|d| d.severity != Severity::Error),
            "{diags:?}"
        );
        assert_eq!(c.parts.len(), 1);
        assert_eq!(c.part("R1").unwrap().value.as_deref(), Some("1k"));
    }

    #[test]
    fn order_free_and_merging() {
        let (c, diags) = parse("net a: R1.1\nresistor R1 1k\nnet a: R1.2\nnet a: R1.1\n");
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(c.net("a").unwrap().pins.len(), 2); // merged, dup dropped
        assert!(diags.iter().any(|d| d.msg.contains("listed twice")));
    }
}
