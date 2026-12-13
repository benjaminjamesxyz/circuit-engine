# circuit-engine

[![CI](https://github.com/benjaminjamesxyz/circuit-engine/actions/workflows/ci.yml/badge.svg)](https://github.com/benjaminjamesxyz/circuit-engine/actions/workflows/ci.yml)
[![release](https://img.shields.io/github/v/release/benjaminjamesxyz/circuit-engine)](https://github.com/benjaminjamesxyz/circuit-engine/releases)
[![license](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

**A circuit diagram, from a text file.**

<p align="center">
  <img src="docs/bridge_rectifier.svg" alt="A full-wave bridge rectifier drawn from CIR source" width="640">
</p>

`cir` turns a short, human-readable description of a circuit into a
conventional schematic: real component symbols, orthogonal wires, junction
dots, hop arcs where wires cross, and the annotation that makes a diagram
*explain* something — direction arrows, callouts, emphasis.

It exists for two audiences at once. An **AI author** writes the netlist and
never touches coordinates: no positions, no sizes, no drawing commands — just
parts, nets and the occasional hint. A **human reader** gets a figure that
looks like the one in a textbook, with the annotations that a tutorial needs.

The description language is called **CIR**. It is small on purpose.

```cir
circuit "Voltage divider"

battery V1 12V
resistor R1 10k
resistor R2 20k

net supply: V1.+ R1.1
net out: R1.2 R2.1
net gnd: V1.- R2.2
```

```sh
cir draw divider.cir -o divider.svg
```

---

## Install

Grab a prebuilt binary from the
[releases page](https://github.com/benjaminjamesxyz/circuit-engine/releases)
(Linux, macOS and Windows), or build it from source:

```sh
cargo install --git https://github.com/benjaminjamesxyz/circuit-engine
```

The binary is called `cir`, and it needs nothing else installed — the PNG path
draws with the fonts your system already has.

## Quick start

```sh
cir example > divider.cir        # a worked example to start from
cir draw divider.cir -o divider.svg
cir draw divider.cir -o divider.png    # the same drawing, rasterized
cir check divider.cir            # validate; exits 1 on errors
cir parts                        # the symbol library: types, aliases, pins
cir parts npn                    # one type in detail
cir symbol photodiode -o p.svg   # preview a single glyph
```

`examples/` holds 24 worked circuits — rectifiers, amplifiers, oscillators,
filters, transistor stages — each renderable with `cir draw`.


The output format follows the file extension: `.svg` writes vector, `.png`
writes a raster of the same drawing. Without `-o` the drawing goes to stdout
as SVG. The PNG path rasterizes with an embedded [resvg](https://github.com/linebender/resvg),
so there is nothing else to install.

Everything is deterministic: the same file always produces the same bytes, in
either theme.

<p align="center">
  <img src="docs/rc_filter.svg" alt="An RC low-pass filter with direction arrows and callouts" width="520">
</p>

## The CIR language

One fact per line. No coordinates, no parentheses, no drawing commands. A
longer file, showing every directive the language has (the parts named here
are illustrative):

```cir
circuit "Voltage divider"

battery V1 12V            # TYPE REF [VALUE] [value="..." note=...]
resistor R1 10k
resistor R2 20k

net supply: V1.+ R1.1     # net NAME: part.pin part.pin ...
net out: R1.2 R2.1
net gnd: V1.- R2.2        # names like gnd/vss/0 become ground rails,
                          # vcc/vdd/+5V/3V3/12V become power rails

connect C1.2 V1.- as vraw # two-pin net sugar, named
connect D1.K C2.1         # ...or auto-named n1, n2, ...

theme dark                # the look this circuit asks for: light | dark
rail gnd plain            # force a net to plain/ground/power
place R2 right R1         # hint: left|right|above|below OTHER, or at COL ROW
orient C1 vertical        # hint: auto|h|v|0|45|90|135|180|225|270|315

# --- explanatory layer ---
flow supply               # direction arrows along a net (declaration order)
flow out reverse          # ...or flipped
mark out "6 V — half" at R2.1   # callout near a pin
mark supply "12 V in"           # callout at the net's longest run
emph out                  # thicker wire in the theme accent color
```

- **Comments** run from `#` or `//` to the end of the line. Blank lines are free.
- **Order does not matter.** A net may name a part declared later, and the
  same circuit renders byte-identically however its lines were written.
- **Types are case-insensitive** and have aliases: `r`=resistor,
  `c`=capacitor, `ecap`=polarized capacitor, `l`=inductor, `d`=diode,
  `u`=opamp, `v`=vsource, `i`=isource, `sw`=switch, `xtal`=crystal,
  `xfmr`=transformer. `cir parts` lists all 33 types.
- **Pins have aliases** too: a diode is `A`/`K` (also `1`/`2`, `an`/`ka`),
  a transistor is `B`/`C`/`E` (also `b`/`c`/`e`), an op-amp is `+`/`-`/`out`
  (also `p`/`n`/`o`), a source is `+`/`-`. `cir parts <type>` shows the lot.
- **Values are labels**, not numbers to compute with: `10k`, `4.7uF`,
  `"100n 10%"` (quote it if it has spaces).
- **Errors teach.** They cite `file:line:col`, name the valid pins or types,
  and offer a "did you mean" for a mistyped type — so an author can fix a
  circuit in one retry instead of guessing.

### Explaining, not capturing

This is a figure for people learning a circuit, not a netlist capture tool.
Four annotations carry the explanation:

- **`flow`** draws direction arrows along a wire. The arrow follows the order
  the pins were declared in; `flow net reverse` flips it. Use it for signal
  or current direction.
- **`mark`** puts a callout near a pin (`at part.pin`) or on the net's longest
  run — a voltage, a description, a "here is what happens" moment.
- **`emph`** draws a net's wires thicker in the accent color, to steer the eye
  along the signal path.
- **`note=`** on a part adds an italic remark under its value.

Everything else stays conventional: real glyph shapes, junction dots where
wires join, hop arcs where they cross, and power and ground rail symbols.

<p align="center">
  <img src="docs/astable.svg" alt="An astable multivibrator with annotated parts" width="640">
</p>

## How the drawing is made

The scheduler is a pipeline of deterministic passes. Hints always win over
inference, so an author who cares about the arrangement can say so and
everyone else can ignore the details.

1. **Rail extraction** — nets named like grounds (`gnd`, `vss`, `0`) become a
   single common-point ground symbol hosted by the bottom-most ground pin,
   with every other ground pin wired to it. Power-named nets (`vcc`, `vdd`,
   `+5V`) draw in the power color when a source drives them, and as tidy
   per-pin power bars when nothing does. `rail` overrides all of it.
2. **Layering** — a min-distance fixpoint from the source-like parts assigns
   columns; feedback edges simply route backwards.
3. **Tree placement** — a breadth-first walk over the netlist chains two-pin
   nets rightward, hangs ground-ended branches below, and gives other
   branches fresh columns.
4. **Hints** — `place` and `orient` override the inferred cell and rotation.
5. **Orientation** — two-terminal parts that end in a rail turn vertical;
   sources stay vertical.
6. **Packing** — columns and rows are sized to their content, with routing
   channels and padding for labels, which sets the canvas size.
7. **Routing** — grid A* on a 10px grid with a strong bend penalty, so routes
   collapse to straight runs and L and Z shapes. Per-axis lane occupancy
   keeps parallel runs apart, same-net runs merge, and a multi-pin net routes
   as a Manhattan minimum spanning tree.
8. **Annotation** — wires of different nets that cross get a hop arc on one of
   them; same-net junctions get a dot; named nets are labelled on their
   longest run; power is red, ground green, named nets cycle a palette.
9. **Render** — SVG, in the light or dark theme, with an optional alignment
   grid and a scale factor.

## Themes

```sh
cir draw examples/astable.cir --theme dark -o astable-dark.svg
```

A circuit can also carry its own look with a `theme light|dark` directive
inside the file. Precedence: `--theme` on the command line, then the file's
directive, then light. An unknown name is an error, not a silent fallback.

Both themes restyle the whole figure — background, ink, rail colors, accent,
net palette, label tones.

<p align="center">
  <img src="docs/astable.svg" alt="The astable multivibrator in the light theme" width="420">
  &nbsp;
  <img src="docs/astable-dark.svg" alt="The same circuit in the dark theme" width="420">
</p>

## Adding a symbol

Symbols live in `src/symbols.lib`, a small declarative format parsed at
startup. No Rust required:

```
photodiode { alias pd
  pin A (-40,0)
  pin K (40,0)
  palias 1=A 2=K
  ref (0,-24) mid
  val (0,26) mid
  draw {
    line -40 0 -18 0
    pgon -18 -14 -18 14 14 0
    line 14 -14 14 14
    line 14 0 40 0
    line -6 -20 -6 -26
  }
}
```

- **`pin NAME (x, y)`** — position on the 10px grid, origin at the symbol
  centre. The pin must sit on the box edge along its dominant axis, so wires
  leave cleanly.
- **`palias from=to …`** — alternate names for a pin (`1=A`).
- **`alias name …`** — type aliases usable in circuit files.
- **`ref` / `val`** — where the designator and the value label sit.
- **`draw { … }`** — the shapes: `line`, `poly`, `pgon`, `circle`, `dot`,
  `arc`, `text`, `tri`.

Preview it before using it:

```sh
cir symbol photodiode -o preview.svg   # glyph, pin dots and pin names
cir parts photodiode                   # the same thing as text
```

Then write a circuit that uses it — `cir check` will tell you if a pin name
does not resolve.

## Development

```sh
cargo test              # parser, symbols, router, scheduler, determinism
cargo build --release
```

The toolchain is pinned in `rust-toolchain.toml`; `Cargo.toml` keeps the
lower MSRV. Beyond `cargo test`, three gates run in CI
(`.github/workflows/ci.yml`) and work locally:

```sh
python3 tools/geom_audit.py --max 4 ./target/release/cir examples/*.cir
python3 tools/fuzz.py ./target/release/cir 200 5
python3 tools/zoom.py <svg-dir> <png-dir> <sheet-dir>
```

`geom_audit.py` re-renders every example and checks the SVG geometry — labels
over wires or glyphs, overlapping wires, missing junction dots, elements off
the canvas. `fuzz.py` throws random and malformed circuits at the binary.
`zoom.py` cuts 3× contact sheets of the label-densest region of every example,
for eyeballing what a machine cannot judge.

### Architecture

```
.cir ──▶ lang.rs ──▶ model.rs ──▶ layout/ ──▶ render.rs ──▶ .svg ──▶ .png
        parse+check   data types   scheduler    SVG emission   raster
```

`layout/` is the scheduler, split so each concern is one module:

| Module | Passes |
|---|---|
| `layout/mod.rs` | public types + the `schedule()` pipeline |
| `layout/placement.rs` | rail extraction, layering, rows, hints, orientation, packing, wire-length refinement |
| `layout/routing.rs` | ground common point, rail taps, per-net MST wires, flow arrows, dangling stubs |
| `layout/annotate.rs` | hop arcs, junction dots, net labels, marks, emphasis, label sides, canvas sizing |

To add a feature: extend the DSL in `lang.rs` (one command, one validator),
carry it through a field in `model.rs`, consume it in one `layout/` pass,
render it in `render.rs`.

### Releasing

Every push builds a release binary and uploads it as an artifact. A `v*` tag
runs `.github/workflows/release.yml`, which builds the binaries for Linux
(x86_64, aarch64), macOS (Apple silicon, Intel) and Windows, packages each
with the README, LICENSE and CHANGELOG, checksums them, and publishes a
GitHub release.

```sh
# bump the version in Cargo.toml, add a CHANGELOG entry, commit
git tag v0.2.0 && git push origin v0.2.0
```

Every release is described in [CHANGELOG.md](CHANGELOG.md).

The same workflow publishes to crates.io when a `CARGO_REGISTRY_TOKEN`
repository secret is configured; without it, that step is skipped.

## Known limitations

- Multi-branch circuits — transistor amplifiers, say — get a readable but not
  always textbook-perfect arrangement.
- In dense drawings a wire can run one grid cell (10px) alongside a wire of
  another net; the two colours meet in a short seam.
- Big circuits get slow, because a chain of parts is laid out left to right
  and the canvas grows with it: a 100-part chain draws in ~3s, a 500-part
  chain in ~2min, a 1000-pin net in ~20s. Small figures stay in the
  millisecond range.
- PNG output rasterizes with the system fonts. On a machine with thousands of
  installed fonts the first PNG pays a one-off font scan. The SVG path never
  touches fonts.

## License

MIT — see [LICENSE](LICENSE).
