//! Color themes. The scheduler assigns color *roles*; the theme resolves them to hex.

pub struct Theme {
    pub bg: &'static str,
    pub ink: &'static str,
    pub muted: &'static str,
    pub grid: &'static str,
    /// Power rail color (conventionally red).
    pub power: &'static str,
    /// Ground rail color (conventionally green in CAD tools).
    pub ground: &'static str,
    /// Cycle for named signal nets, chosen by the scheduler for contrast.
    pub palette: [&'static str; 8],
    /// `emph` highlight and mark callouts.
    pub accent: &'static str,
    pub title: &'static str,
}

pub const LIGHT: Theme = Theme {
    bg: "#ffffff",
    ink: "#232936",
    muted: "#5b6472",
    grid: "#e9edf2",
    power: "#d64545",
    ground: "#2e8b57",
    accent: "#6d28d9",
    palette: [
        "#7b5cc4", // violet
        "#2f7bbf", // blue
        "#c77d2e", // amber
        "#b8547e", // magenta
        "#2aa198", // teal
        "#8a9a2e", // olive
        "#4f63d2", // indigo
        "#b26a00", // copper
    ],
    title: "#39414e",
};

pub const DARK: Theme = Theme {
    bg: "#10141c",
    ink: "#dde3ec",
    muted: "#9aa4b5",
    grid: "#1d2430",
    power: "#ff7a70",
    ground: "#4cc38a",
    accent: "#a78bfa",
    palette: [
        "#a48bdb", "#5ba7e8", "#e3a04f", "#e07da3", "#4cc9c0", "#aebf4a", "#7d8ef0", "#d99a3d",
    ],
    title: "#c6ccd8",
};

/// Resolve a theme by name. `None` for unknown names, so the CLI can reject
/// them instead of silently drawing in another theme.
pub fn by_name(name: &str) -> Option<&'static Theme> {
    match name {
        "light" => Some(&LIGHT),
        "dark" => Some(&DARK),
        _ => None,
    }
}

pub const NAMES: [&str; 2] = ["light", "dark"];

/// Effective theme for a draw: an explicit CLI choice wins, else the file's
/// `theme` directive, else light.
pub fn resolve(cli: Option<&str>, directive: Option<&str>) -> Result<&'static Theme, String> {
    let name = cli.or(directive).unwrap_or("light");
    by_name(name).ok_or_else(|| {
        let src = if cli.is_some() {
            "--theme"
        } else {
            "theme directive"
        };
        format!(
            "unknown theme `{name}` in {src} (use {})",
            NAMES.join(" | ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_theme_overrides_directive() {
        assert_eq!(resolve(None, None).unwrap().bg, LIGHT.bg);
        assert_eq!(resolve(None, Some("dark")).unwrap().bg, DARK.bg);
        assert_eq!(resolve(Some("light"), Some("dark")).unwrap().bg, LIGHT.bg);
        assert_eq!(resolve(Some("dark"), None).unwrap().bg, DARK.bg);
        // an unknown name is an error, and says where it came from
        let e = resolve(Some("drak"), None).err().unwrap();
        assert!(e.contains("--theme") && e.contains("light | dark"), "{e}");
        let e = resolve(None, Some("drak")).err().unwrap();
        assert!(e.contains("theme directive"), "{e}");
    }
}
