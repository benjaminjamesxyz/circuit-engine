# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[semantic versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-13

First public release.

### Added

- **CIR language** — a net-centric, order-free circuit description language
  for AI authors: one fact per line, no coordinates, SPICE-adjacent vocabulary,
  and errors that cite `file:line:col` and list the valid pins and types.
- **Layered scheduler** — rail extraction, layering, tree placement, placement
  hints, orientation, packing, grid A* Manhattan routing with bend penalties,
  hop arcs at crossings, junction dots at same-net joins, and an annotation
  pass for labels, callouts and emphasis.
- **Explanatory layer** — `flow` direction arrows, `mark` callouts, `emph`
  highlighting, italic part notes.
- **Output** — SVG by default, PNG by file extension (embedded resvg, no
  external tools), light and dark themes, `--scale` and `--grid` options.
- **CLI** — `cir draw`, `cir check`, `cir parts`, `cir symbol`, `cir example`.
- **Symbol library** — 33 types with pin aliases, all in `src/symbols.lib`.
- **24 examples** covering rectifiers, amplifiers, oscillators, filters and
  transistor stages.
- **Quality gates** — a geometry auditor, a fuzzer and zoom contact sheets
  under `tools/`, all run in CI.
