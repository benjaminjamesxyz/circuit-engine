# circuit-engine (`cir`)

Draws **explanatory circuit diagrams** — for tutorials, documentation,
teaching and walkthroughs — from **CIR**, a small circuit description
language designed for AI authors. A CAD-style scheduler decides placement,
wire routing, canvas size and colors; an annotation layer adds the
explanatory parts: flow arrows, callout marks, and emphasis. Output is SVG or
PNG.

This is not EDA netlist capture: the goal is a correct-looking figure that
explains a circuit, with conventional glyphs, junction dots and hop arcs so
it reads like a textbook drawing.

Agents are bad at coordinates and good at code and text. CIR has no
coordinates (they are optional hints at most), one fact per line, order-free
declarations, SPICE-adjacent vocabulary, and error messages that cite
`file:line` and list the valid alternatives so the author can self-correct
in one retry.

## Quickstart

```sh
cargo run -- example > divider.cir
cargo run -- draw divider.cir -o divider.svg
cargo run -- draw divider.cir -o divider.png   # same drawing, rasterized
cargo run -- draw divider.cir --theme dark --scale 2
cargo run -- check divider.cir      # validate, exit 1 on errors
cargo run -- parts                  # symbol library: types, aliases, pins
cargo run -- parts npn              # pin positions and aliases for one type
```

**Output format** follows the file extension: `-o out.svg` writes vector,
`-o out.png` writes a raster of the same drawing (`--scale` applies to both).
Without `-o` the drawing goes to stdout as SVG. The PNG path rasterizes with
the embedded [resvg](https://github.com/linebender/resvg) — no external tools
needed — and loads the system fonts, so the first PNG on a machine pays a
one-off font scan.

## The CIR language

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
orient C1 vertical        # hint: auto|h|v|0|90|180|270

# --- explanatory layer ---
flow supply               # direction arrows along a net (declaration order)
flow out reverse          # ...or flipped
mark out "6 V — half" at R2.1   # callout near a pin
mark supply "12 V in"           # callout at the net's longest run
emph out                  # thicker wire in the theme accent color
```

- **Comments**: `#` or `//` to end of line. Blank lines free.
- **Order-free**: nets may reference parts declared later; lines can come in
  any order. The same circuit renders byte-identically whatever order its
  lines were written in.
- **Types are case-insensitive** with aliases: `r`=resistor, `c`=capacitor,
  `ecap`=polarized capacitor, `l`=inductor, `d`=diode, `u`=opamp,
  `v`=vsource, `i`=isource, `sw`=switch, `xtal`=crystal, `xfmr`=transformer…
  `cir parts` lists all 33 types.
- **Pins have aliases**: see `cir parts <type>` for the list of each type.
  Diode/LED/zener use `A`/`K` (aliases `1`/`an`, `2`/`ka`), transistors
  `B`/`C`/`E` (aliases `b`/`c`/`e`), MOSFETs `G`/`D`/`S`, opamps `+`/`-`/`out`
  (aliases `p`/`n`/`o`), sources `+`/`-`, capacitors `1`/`2` (aliases `p`/`n`).
- **Values are labels**: `10k`, `4.7uF`, `"100n 10%"` (quote spaces).
- **Errors** cite `file:line:col`, and for unknown types/pins list the valid
  ones (with an edit-distance "did you mean" for types).

Library: resistor, capacitor, capacitor_pol, inductor, diode, led, zener,
npn, pnp, nmos, pmos, opamp, battery, vsource, isource, switch, lamp, fuse,
potentiometer, crystal, transformer.

## Explaining, not capturing

The output is a figure for humans learning a circuit:

- **`flow`** draws direction arrows along wires (arrow follows net pin
  declaration order; `reverse` flips) — show signal or current direction.
- **`mark`** places callout text near a pin (`at part.pin`) or on the net's
  longest run — voltages, descriptions, "here" moments.
- **`emph`** makes a net's wires thicker in the theme accent color — guide
  the reader's eye.
- `note=` on a part adds an italic remark under its value.

Everything stays deterministic and conventional: real glyph shapes, junction
dots where wires join, hop arcs where they cross, power/ground rail symbols.

## The scheduler

Each pass is deterministic; hints win over inference.

1. **Rail extraction** — nets named like grounds (`gnd`, `vss`, `0`, …)
   become rail handling: a **single common-point ground symbol** hosted by
   the bottom-most ground pin, every other ground pin wired to it with a
   junction dot at the join. Power-named nets (`vcc`, `vdd`, `+5V`, `12V`, …)
   route as ordinary wires in the power color **when a source part (battery,
   vsource, isource) drives them**; sourceless supply taps (multi-voltage
   diagrams) draw per-pin power bars instead, keeping the figure neat.
   `rail`/`as plain` overrides.
2. **Layering** — min-distance fixpoint from source-like parts
   (battery/vsource/isource) assigns columns; feedback edges simply route
   backward.
3. **Tree placement** — BFS over the netlist: 2-pin nets chain rightward;
   ground-ended branches hang below; other branches take fresh columns.
   Unreached components seed at a power-rail part and stack below.
4. **Hints** — `place`/`orient` override the inferred cell/orientation.
5. **Orientation** — 2-terminal parts rotate vertical when a rail terminates
   them and their flow arrives from the left/above; sources stay vertical.
6. **Packing** — columns/rows sized to content, 40px routing channels,
   title band, side-label and rail pads → **canvas size**.
7. **Routing** — 10px grid A* with a strong bend penalty (routes collapse to
   the minimum number of 90° bends — straight runs, L and Z shapes only),
   per-axis lane occupancy (parallel runs never overlap, crossings are
   cheap), same-net discount that merges runs; multi-pin nets route a
   Manhattan MST; rail stubs and dangling pins route too.
8. **Annotation** — where wires of different nets cross, the vertical one
   bridges over with a **hop arc**; same-net junctions (3+ wire ends, T
   branches, same-net crossings) get **junction dots**; net labels on each
   named net's longest run; **colors**: power rails red, grounds green,
   named nets cycle an 8-color palette, unnamed nets take the theme ink.
9. **SVG render** — themes `light`/`dark`, optional 20px alignment grid,
   scale factor via width/height attributes.

## Architecture

```
.cir ──▶ lang.rs ──▶ model.rs ──▶ layout/ ──▶ render.rs ──▶ .svg ──▶ .png
        parse+check   data types   scheduler    SVG emission   raster
```

`layout/` is the CAD scheduler, split by pass so each concern is one module:

| Module | Passes |
|---|---|
| `layout/mod.rs` | public types + `schedule()` pipeline orchestration |
| `layout/placement.rs` | rail extraction, layering, row assignment, hints, orientation, packing, wire-length refinement |
| `layout/routing.rs` | ground common point, rail taps, per-net MST wires, flow arrows, dangling stubs |
| `layout/annotate.rs` | hop arcs, junction dots, net labels, marks, emphasis, wire-aware label sides, canvas sizing |

Adding a feature: extend the DSL in `lang.rs` (one command, one validator),
carry it through a field in `model.rs`, consume it in one `layout/` pass,
render it in `render.rs`. Every pass is deterministic; tests pin the
behaviour (`cargo test`).

## Adding a symbol

Symbols live in `src/symbols.lib` — a small declarative format parsed at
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
  centre; the pin must sit on the box edge along its dominant axis.
- **`palias from=to …`** — alternate pin names (`1=A`).
- **`alias name …`** — type aliases usable in circuit files.
- **`ref`/`val`** — label anchor points and alignment.
- **`draw { … }`** — shapes: `line`, `poly`, `pgon`, `circle`, `dot`,
  `arc`, `text`, `tri`.

Preview it instantly:

```sh
cir symbol photodiode > preview.svg     # glyph + accent pin dots + names
cir symbol photodiode -o preview.png    # the same preview, rasterized
cir parts photodiode                    # pins and aliases as text
```

Then write a circuit that uses it — `cir check` will tell you if a pin name
doesn't resolve.

## Themes

```sh
cir draw examples/astable.cir --theme dark -o astable-dark.svg
```

A circuit can carry its own look with a `theme light|dark` directive (shown
in the language block above). Precedence: `--theme` on the command line, then
the file's directive, then light. An unknown name in either place is an error,
not a silent fallback.

Both themes restyle the whole figure: background, ink, power/ground rail
colors, accent, net palette and label tones. `--grid` overlays a 20px
alignment grid; `--scale` multiplies the output size.

## Known limitations

- Multi-branch circuits (e.g. transistor amplifiers) get a readable but not
  always textbook-perfect arrangement; part labels can overlap wires in
  dense areas.
- In dense drawings a wire can run one grid cell (10px) along a wire of
  another net; the two colours meet in a short seam.
- Big circuits get slow, because a chain of parts is laid out left to right
  and the canvas grows with it: a 100-part chain draws in ~3s, a 500-part
  chain in ~2min, a 1000-pin net in ~20s. Small explanatory figures stay in
  the millisecond range.
- PNG output rasterizes with the system fonts; on a machine with thousands of
  installed fonts the first PNG pays a font-scan cost (seconds), later ones
  are fast. The SVG path never touches fonts.

## Development

```sh
cargo test     # parser, symbols, router, layout scheduler, determinism
cargo build --release
```

The toolchain is pinned in `rust-toolchain.toml`; `Cargo.toml` keeps the
lower MSRV.

Quality gates beyond `cargo test`, all runnable locally and in CI
(`.github/workflows/ci.yml`):

```sh
python3 tools/geom_audit.py --max 4 ./target/release/cir examples/*.cir
python3 tools/fuzz.py ./target/release/cir 200 5
python3 tools/zoom.py <svg-dir> <png-dir> <sheet-dir>   # zoom contact sheets
```

`tools/geom_audit.py` re-renders every example and checks the SVG geometry
(labels over wires or glyphs, overlapping wires, missing junction dots,
off-canvas elements); `tools/fuzz.py` throws random and malformed circuits at
the binary; `tools/zoom.py` cuts 3x contact sheets of the label-densest
region of every example for eyeballing. `tools/crop.py` crops one region out
of a rendered SVG.

## Releasing

Every push builds a host release binary and uploads it as an artifact. A
`v*` tag runs `.github/workflows/release.yml`, which builds the release
binaries for Linux (x86_64, aarch64), macOS (Apple silicon, Intel) and
Windows, packages each with the README, LICENSE and CHANGELOG, checksums
them, and publishes a GitHub release with the archives attached.

```sh
# 1. bump the version in Cargo.toml, add a CHANGELOG entry, commit
# 2. tag and push
git tag v0.1.0 && git push origin v0.1.0
```

The same workflow publishes to crates.io when a `CARGO_REGISTRY_TOKEN`
repository secret is configured; without it that step is skipped.

Layout lives in `src/layout/` (passes above), routing in `src/route.rs`,
symbols in `src/symbols.lib` (a small embedded glyph format: pins, label
anchors, shapes), parser in `src/lang.rs`, renderer in `src/render.rs`, PNG
rasterizing in `src/main.rs` (resvg).
