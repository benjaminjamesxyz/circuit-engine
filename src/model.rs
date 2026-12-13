//! Core data model: the parsed circuit, diagnostics, and layout hints.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// A parse or validation problem, located in the source file.
/// Rendered as `file:line:col: error: msg` — machines (and agents) self-correct from these.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub severity: Severity,
    pub line: u32,
    pub col: u32,
    pub msg: String,
}

impl Diagnostic {
    pub fn error(line: u32, col: u32, msg: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Error,
            line,
            col,
            msg: msg.into(),
        }
    }
    pub fn warning(line: u32, col: u32, msg: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Warning,
            line,
            col,
            msg: msg.into(),
        }
    }
    pub fn render(&self, file: &str) -> String {
        let kind = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        format!("{file}:{}:{}: {kind}: {}", self.line, self.col, self.msg)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailClass {
    Ground,
    Power,
}

impl RailClass {
    pub fn from_name(name: &str) -> Option<RailClass> {
        let n = name.to_ascii_lowercase();
        // Ground-ish names: gnd, vss, vee, earth, agg, 0, 0v
        if n == "gnd"
            || n == "vss"
            || n == "vee"
            || n == "earth"
            || n == "agg"
            || n == "0"
            || n == "0v"
            || n.ends_with("gnd")
            || n.contains("ground")
        {
            return Some(RailClass::Ground);
        }
        // Power-ish names: vcc, vdd, +5V, 3V3, 1V8, 12V, avdd, vbat, vin
        let stripped = n.trim_start_matches('+');
        let has_v = stripped.contains('v');
        let compact = stripped.replace('v', "");
        let is_voltage =
            has_v && !compact.is_empty() && compact.chars().all(|c| c.is_ascii_digit());
        if is_voltage
            || n.starts_with('+')
            || ["vcc", "vdd", "avdd", "vbat", "vin", "vpwr", "v+", "vswing"]
                .iter()
                .any(|k| {
                    n == *k
                        || n.starts_with(&format!("{k}_"))
                        || n.starts_with(*k) && n.len() <= k.len() + 2
                })
        {
            return Some(RailClass::Power);
        }
        None
    }
}

#[derive(Debug, Clone)]
pub struct Part {
    /// Symbol type name, e.g. `resistor`, `npn`.
    pub ty: String,
    /// Reference designator, e.g. `R1`. Unique in the circuit.
    pub designator: String,
    pub value: Option<String>,
    pub note: Option<String>,
    pub line: u32,
}

#[derive(Debug, Clone)]
pub struct PinRef {
    pub designator: String,
    /// Canonical pin name after alias resolution (e.g. `+`, `B`, `1`).
    pub pin: String,
    pub line: u32,
}

/// Rail classification: user override (`as ground|power|plain`) or name inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RailForce {
    #[default]
    Auto,
    Ground,
    Power,
    /// Forced ordinary net even if the name looks like a rail.
    Plain,
}

#[derive(Debug, Clone)]
pub struct Net {
    pub name: String,
    pub pins: Vec<PinRef>,
    /// User-forced rail class; otherwise inferred from the name.
    pub rail: RailForce,
    /// True when the user gave the net a name (drawn with a label and a palette color).
    pub named: bool,
}

impl Net {
    pub fn rail_class(&self) -> Option<RailClass> {
        match self.rail {
            RailForce::Ground => Some(RailClass::Ground),
            RailForce::Power => Some(RailClass::Power),
            RailForce::Plain => None,
            RailForce::Auto => RailClass::from_name(&self.name),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orient {
    Auto,
    Horiz,
    Vert,
    Deg(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceMode {
    Right,
    Left,
    Above,
    Below,
    At,
}

/// Placement hint: `place REF (right|left|above|below) OTHER` or `place REF at COL ROW`.
/// Cells are resolved after auto-placement; hints win over the scheduler.
#[derive(Debug, Clone)]
pub struct PlaceHint {
    pub part: String,
    pub mode: PlaceMode,
    pub target: String,
    pub col: i32,
    pub row: i32,
    pub line: u32,
}

#[derive(Debug, Default)]
pub struct Hints {
    pub place: Vec<PlaceHint>,
    pub orient: BTreeMap<String, Orient>,
}

#[derive(Debug, Default)]
pub struct Circuit {
    pub title: Option<String>,
    /// `theme NAME` directive: the look this circuit asks for. A CLI
    /// `--theme` overrides it; light when neither is given.
    pub theme: Option<String>,
    pub parts: Vec<Part>,
    pub nets: Vec<Net>,
    pub hints: Hints,
    /// `mark` callouts: explanatory labels attached to nets (optionally near a pin).
    pub marks: Vec<Mark>,
    /// `flow` directives: draw direction arrows along a net's wires.
    pub flows: Vec<Flow>,
    /// `emph` directives: highlight a net's wires.
    pub emph: BTreeSet<String>,
}

/// A free-text callout attached to a net, optionally anchored near one pin.
#[derive(Debug, Clone)]
pub struct Mark {
    pub net: String,
    pub text: String,
    pub at_pin: Option<String>, // "part.pin"
    pub line: u32,
}

/// Direction arrows along a net's wires (declaration order = forward).
#[derive(Debug, Clone)]
pub struct Flow {
    pub net: String,
    pub reverse: bool,
    pub line: u32,
}

impl Circuit {
    /// Lookup helpers (used by tests and embedders).
    #[allow(dead_code)]
    pub fn part(&self, designator: &str) -> Option<&Part> {
        self.parts.iter().find(|p| p.designator == designator)
    }
    #[allow(dead_code)]
    pub fn net(&self, name: &str) -> Option<&Net> {
        self.nets.iter().find(|n| n.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rail_name_inference() {
        assert_eq!(RailClass::from_name("gnd"), Some(RailClass::Ground));
        assert_eq!(RailClass::from_name("GND"), Some(RailClass::Ground));
        assert_eq!(RailClass::from_name("VSS"), Some(RailClass::Ground));
        assert_eq!(RailClass::from_name("0"), Some(RailClass::Ground));
        assert_eq!(RailClass::from_name("vcc"), Some(RailClass::Power));
        assert_eq!(RailClass::from_name("+5V"), Some(RailClass::Power));
        assert_eq!(RailClass::from_name("3V3"), Some(RailClass::Power));
        assert_eq!(RailClass::from_name("12V"), Some(RailClass::Power));
        assert_eq!(RailClass::from_name("out"), None);
        assert_eq!(RailClass::from_name("in"), None);
    }
}
