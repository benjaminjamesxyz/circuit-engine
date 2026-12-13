//! `cir` — circuit description language with a CAD-style layout scheduler.

mod lang;
mod layout;
mod model;
mod render;
mod route;
mod symbols;
mod theme;

use clap::{Parser, Subcommand};
use model::Severity;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "cir",
    version,
    about = "Draw explanatory circuit diagrams from the CIR circuit description language",
    after_help = "Run `cir example` for a starting point and `cir parts` to list the symbol library."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Draw a .cir file to an SVG or PNG schematic
    Draw {
        input: PathBuf,
        /// Output path; the format follows the extension (.svg or .png).
        /// Without it the drawing goes to stdout as SVG.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Color theme override: light | dark (default: the file's `theme`
        /// directive, else light)
        #[arg(long)]
        theme: Option<String>,
        /// Scale factor for width/height attributes
        #[arg(long, default_value_t = 1.0)]
        scale: f32,
        /// Draw the 20px alignment grid
        #[arg(long)]
        grid: bool,
    },
    /// Validate .cir files; exit 1 on errors (warnings reported, not fatal)
    Check { inputs: Vec<PathBuf> },
    /// List the symbol library: types, aliases, pins
    Parts {
        /// Show details for one type only
        ty: Option<String>,
    },
    /// Preview one symbol glyph with its pins as SVG or PNG
    Symbol {
        name: String,
        /// Output path; the format follows the extension (.svg or .png).
        /// Without it the preview goes to stdout as SVG.
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long, default_value = "light")]
        theme: String,
    },
    /// Print an example .cir file (divider | led_driver | opamp_amp)
    Example {
        #[arg(default_value = "divider")]
        name: String,
    },
}

const EXAMPLES: &[(&str, &str)] = &[
    ("divider", include_str!("../examples/divider.cir")),
    ("led_driver", include_str!("../examples/led_driver.cir")),
    ("opamp_amp", include_str!("../examples/opamp_amp.cir")),
];

fn main() -> ExitCode {
    match Cli::parse().cmd {
        Cmd::Draw {
            input,
            output,
            theme,
            scale,
            grid,
        } => cmd_draw(&input, output.as_deref(), theme.as_deref(), scale, grid),
        Cmd::Check { inputs } => cmd_check(&inputs),
        Cmd::Parts { ty } => cmd_parts(ty.as_deref()),
        Cmd::Symbol {
            name,
            output,
            theme,
        } => cmd_symbol(&name, output.as_deref(), &theme),
        Cmd::Example { name } => cmd_example(&name),
    }
}

/// `--scale` must give the SVG a positive finite size that still renders.
fn check_scale(scale: f32) -> Result<f32, String> {
    if scale.is_finite() && scale > 0.0 && scale <= 1000.0 {
        Ok(scale)
    } else {
        Err(format!(
            "--scale must be a positive finite number up to 1000, got {scale}"
        ))
    }
}

/// Output format, taken from the output file's extension.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Format {
    Svg,
    Png,
}

/// `.svg` draws vector, `.png` rasterizes the same drawing.
fn format_for(path: &Path) -> Result<Format, String> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("svg") => Ok(Format::Svg),
        Some("png") => Ok(Format::Png),
        Some(other) => Err(format!(
            "cannot tell the output format from `.{other}` — use .svg or .png"
        )),
        None => Err(format!(
            "cannot tell the output format from `{}` — use .svg or .png",
            path.display()
        )),
    }
}

/// Rasterize an SVG drawing to PNG bytes. The drawing's own width/height
/// attributes carry the scale, so the image comes out at the scaled size.
fn rasterize(svg: &str) -> Result<Vec<u8>, String> {
    let mut options = usvg::Options::default();
    // usvg starts with an empty font database: without the system fonts the
    // labels would silently vanish from the raster
    options.fontdb_mut().load_system_fonts();
    let tree = usvg::Tree::from_str(svg, &options)
        .map_err(|e| format!("cannot read the drawing for rasterizing: {e}"))?;
    let size = tree.size();
    let w = size.width().ceil().max(1.0) as u64;
    let h = size.height().ceil().max(1.0) as u64;
    // a raster of a huge canvas would eat gigabytes of memory
    const MAX_PIXELS: u64 = 80_000_000;
    if w.saturating_mul(h) > MAX_PIXELS {
        return Err(format!(
            "the drawing is {w}x{h} pixels — too large to rasterize (lower --scale)"
        ));
    }
    let (w, h) = (w as u32, h as u32);
    let mut pixmap = tiny_skia::Pixmap::new(w, h)
        .ok_or_else(|| format!("cannot allocate a {w}x{h} pixel canvas"))?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    pixmap
        .encode_png()
        .map_err(|e| format!("cannot encode the PNG: {e}"))
}

fn render_file(
    path: &Path,
    theme: Option<&str>,
    scale: f32,
    grid: bool,
) -> Result<(String, Vec<String>), String> {
    let scale = check_scale(scale)?;
    let src = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let (circuit, diags) = lang::parse(&src);
    let file = path.display().to_string();
    let mut lines: Vec<String> = Vec::new();
    let mut n_errors = 0;
    for d in &diags {
        if d.severity == Severity::Error {
            n_errors += 1;
        }
        lines.push(d.render(&file));
    }
    if n_errors > 0 {
        return Err(lines.join("\n"));
    }
    // an unknown CLI theme is reported before layout work is thrown away
    let t = theme::resolve(theme, circuit.theme.as_deref())
        .map_err(|e| format!("{file}: error: {e}"))?;
    let layout = layout::schedule(&circuit).map_err(|e| {
        let mut m = lines.clone();
        m.push(format!("{file}: error: {e}"));
        m.join("\n")
    })?;
    lines.extend(
        layout
            .warnings
            .iter()
            .map(|w| format!("{file}: warning: {w}")),
    );
    let svg = render::render(&layout, t, &render::Options { scale, grid });
    Ok((svg, lines))
}

fn cmd_draw(
    input: &Path,
    output: Option<&Path>,
    theme: Option<&str>,
    scale: f32,
    grid: bool,
) -> ExitCode {
    match render_file(input, theme, scale, grid) {
        Ok((svg, notes)) => {
            for n in &notes {
                eprintln!("{n}");
            }
            // the output extension picks the format; stdout is always SVG
            let format = match output {
                Some(p) if p != Path::new("-") => match format_for(p) {
                    Ok(f) => f,
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::FAILURE;
                    }
                },
                _ => Format::Svg,
            };
            let bytes = match format {
                Format::Svg => svg.into_bytes(),
                Format::Png => match rasterize(&svg) {
                    Ok(b) => b,
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::FAILURE;
                    }
                },
            };
            match output {
                Some(p) if p != Path::new("-") => {
                    if let Err(e) = std::fs::write(p, &bytes) {
                        eprintln!("error: cannot write {}: {e}", p.display());
                        return ExitCode::FAILURE;
                    }
                }
                _ => {
                    let mut out = std::io::stdout();
                    let _ = out.write_all(&bytes);
                }
            }
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_check(inputs: &[PathBuf]) -> ExitCode {
    if inputs.is_empty() {
        eprintln!("error: check needs at least one input file");
        return ExitCode::FAILURE;
    }
    let mut bad = false;
    let mut ok = 0usize;
    for path in inputs {
        let src = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: cannot read {}: {e}", path.display());
                bad = true;
                continue;
            }
        };
        let file = path.display().to_string();
        let (circuit, diags) = lang::parse(&src);
        for d in &diags {
            eprintln!("{}", d.render(&file));
            if d.severity == Severity::Error {
                bad = true;
            }
        }
        if diags.iter().all(|d| d.severity != Severity::Error) {
            match layout::schedule(&circuit) {
                Ok(l) => {
                    for w in &l.warnings {
                        eprintln!("{file}: warning: {w}");
                    }
                    eprintln!(
                        "{file}: ok ({} parts, {} nets, {}x{})",
                        circuit.parts.len(),
                        circuit.nets.len(),
                        l.width,
                        l.height
                    );
                    ok += 1;
                }
                Err(e) => {
                    eprintln!("{file}: error: {e}");
                    bad = true;
                }
            }
        }
    }
    if inputs.len() > 1 {
        eprintln!("{ok} of {} files ok", inputs.len());
    }
    if bad {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn cmd_parts(ty: Option<&str>) -> ExitCode {
    let lib = symbols::library();
    match ty {
        Some(t) => match symbols::lookup(t) {
            Some(sym) => {
                println!("{} ({}x{} box)", sym.name, sym.hw * 2.0, sym.hh * 2.0);
                let aliases: Vec<&str> = sym.aliases.iter().map(|s| s.as_str()).collect();
                if !aliases.is_empty() {
                    println!("  aliases: {}", aliases.join(", "));
                }
                for pin in &sym.pins {
                    let pal: Vec<&str> = sym
                        .pin_aliases
                        .iter()
                        .filter(|(_, v)| v.as_str() == pin.name)
                        .map(|(k, _)| k.as_str())
                        .collect();
                    let pal = if pal.is_empty() {
                        String::new()
                    } else {
                        format!("  (alias: {})", pal.join(", "))
                    };
                    println!(
                        "  pin {:>4} at ({}, {}){}",
                        pin.name, pin.pos.0, pin.pos.1, pal
                    );
                }
                ExitCode::SUCCESS
            }
            None => {
                eprintln!("error: unknown type `{t}`; run `cir parts` for the list");
                ExitCode::FAILURE
            }
        },
        None => {
            let names = symbols::names();
            println!(
                "Symbol library ({} types). Use as the first word of a part line:",
                names.len()
            );
            for name in symbols::names() {
                let sym = &lib[name];
                let aliases = sym.aliases.join(", ");
                let pins = sym.pin_names().join(" ");
                println!(
                    "  {:<15} {:<18} pins: {}",
                    sym.name,
                    if aliases.is_empty() {
                        String::from("-")
                    } else {
                        aliases
                    },
                    pins
                );
            }
            ExitCode::SUCCESS
        }
    }
}

fn cmd_symbol(name: &str, output: Option<&Path>, theme: &str) -> ExitCode {
    let t = match theme::resolve(Some(theme), None) {
        Ok(t) => t,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::FAILURE;
        }
    };
    match symbols::lookup(name) {
        Some(sym) => {
            let svg = render::render_symbol(sym, t);
            let format = match output {
                Some(p) if p != Path::new("-") => match format_for(p) {
                    Ok(f) => f,
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::FAILURE;
                    }
                },
                _ => Format::Svg,
            };
            let bytes = match format {
                Format::Svg => svg.into_bytes(),
                Format::Png => match rasterize(&svg) {
                    Ok(b) => b,
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::FAILURE;
                    }
                },
            };
            match output {
                Some(p) if p != Path::new("-") => {
                    if let Err(e) = std::fs::write(p, &bytes) {
                        eprintln!("error: cannot write {}: {e}", p.display());
                        return ExitCode::FAILURE;
                    }
                }
                _ => {
                    let mut out = std::io::stdout();
                    let _ = out.write_all(&bytes);
                }
            }
            ExitCode::SUCCESS
        }
        None => {
            eprintln!("error: unknown symbol `{name}`; run `cir parts` for the list");
            ExitCode::FAILURE
        }
    }
}

fn cmd_example(name: &str) -> ExitCode {
    match EXAMPLES.iter().find(|(n, _)| *n == name) {
        Some((_, src)) => {
            print!("{src}");
            ExitCode::SUCCESS
        }
        None => {
            eprintln!(
                "error: unknown example `{name}`; available: {}",
                EXAMPLES
                    .iter()
                    .map(|(n, _)| *n)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG file: 8-byte signature, then an IHDR chunk with the size.
    fn png_size(bytes: &[u8]) -> (u32, u32) {
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "not a PNG");
        assert_eq!(&bytes[12..16], b"IHDR", "no IHDR chunk");
        let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        (w, h)
    }

    #[test]
    fn output_format_follows_the_extension() {
        assert_eq!(format_for(Path::new("out.svg")).unwrap(), Format::Svg);
        assert_eq!(format_for(Path::new("out.png")).unwrap(), Format::Png);
        assert_eq!(format_for(Path::new("out.PNG")).unwrap(), Format::Png);
        assert!(format_for(Path::new("out.svgz")).is_err());
        assert!(format_for(Path::new("out")).is_err());
    }

    #[test]
    fn rasterizing_keeps_the_drawing_size() {
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 120 60\" \
                   width=\"240\" height=\"120\"><rect width=\"240\" height=\"120\" fill=\"#fff\"/>\
                   <text x=\"10\" y=\"30\" font-family=\"sans-serif\" font-size=\"12\">Hi</text></svg>";
        let png = rasterize(svg).unwrap();
        assert_eq!(png_size(&png), (240, 120));
        assert!(png.len() > 100, "suspiciously small PNG");
    }

    #[test]
    fn draw_writes_a_png_when_asked_for_one() {
        let dir = std::env::temp_dir().join(format!("cir-png-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cir = dir.join("t.cir");
        std::fs::write(
            &cir,
            "circuit \"t\"\nresistor R1 10k\nresistor R2 20k\n\
             net out: R1.2 R2.1\nnet gnd: R1.1 R2.2\n",
        )
        .unwrap();
        let png = dir.join("t.png");
        let code = cmd_draw(&cir, Some(&png), None, 1.0, false);
        assert_eq!(code, ExitCode::SUCCESS);
        let bytes = std::fs::read(&png).unwrap();
        let (w, h) = png_size(&bytes);
        assert!(w > 100 && h > 100, "unexpected PNG size {w}x{h}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn scale_must_be_renderable() {
        assert!(check_scale(1.0).is_ok());
        assert!(check_scale(0.5).is_ok());
        assert!(check_scale(2.0).is_ok());
        assert!(check_scale(0.0).is_err());
        assert!(check_scale(-1.0).is_err());
        assert!(check_scale(f32::NAN).is_err());
        assert!(check_scale(f32::INFINITY).is_err());
        // a scale this large would emit an unrenderable canvas
        assert!(check_scale(1e30).is_err());
    }
}
