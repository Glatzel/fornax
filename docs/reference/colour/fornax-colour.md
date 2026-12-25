# fornax-colour Reference

This note records the colorimetric standards, provenance, and automatic conversion graph design of `fornax-colour`.

## Provenance and licence

`fornax-colour` is an original pure-Rust implementation inspired by the architecture and datasets of [`colour-science/colour`](https://github.com/colour-science/colour) (BSD-3-Clause). No Python code or GPL/LGPL source code is copied; all Rust modules are written from the published colorimetric specifications and verified against standard test vectors.

## Standards and datasets

- **SMPTE RP 177-1993**: Normalised Primary Matrix (NPM) derivation from CIE 1931 `(x, y)` primaries and reference whitepoint.
- **CIE 15:2004**: CIE 1931 2-degree standard observer illuminants (`A`, `B`, `C`, `D50`, `D55`, `D60`, `D65`, `D75`, `E`), CIE `xyY`, CIE `L*a*b*`, CIE `L*u*v*`, and CIE 1960 `UCS`.
- **Chromatic Adaptation Transforms**: `Bradford`, `CAT02`, `CAT16`, `Von Kries`, `Sharp`, and `XYZ Scaling`.
- **Transfer Functions**: IEC 61966-2-1 (`sRGB`), Adobe RGB (1998), ROMM/ProPhoto RGB, ITU-R BT.709, ITU-R BT.2020, SMPTE ST 2084 (`PQ`), ITU-R BT.2100 (`HLG`), and Academy S-2016-001 (`ACEScct`).
- **Oklab / Oklch**: Björn Ottosson's D65-referenced perceptual space (`MATRIX_1_XYZ_TO_LMS`, `MATRIX_2_LMS_TO_LAB`).
- **CIEDE2000**: Sharma, Wu, and Dalal (2005) colour-difference implementation.

## Automatic conversion graph and route printing

`ConversionGraph` models colour spaces and representations as nodes (`ColourNode`) connected by directed transformation edges (`StepKind`). Shortest-path routing uses Dijkstra's algorithm, and `ConversionPlan` automatically collapses contiguous runs of 3x3 linear matrix edges (such as `RGB_to_XYZ -> CAT -> XYZ_to_RGB`) into a single fused 3x3 matrix (`FusionGroup`).

Routes can be inspected and printed via `RouteFormat`:

- `Mermaid`: `flowchart LR` / `TD` with category-based node shapes and `subgraph fused_N` blocks.
- `Unicode` / `Ascii`: Vertical terminal box-flow diagrams with fused-step annotations.
- `Short` / `Detailed`: Text summaries mirroring `colour.describe_conversion_path`.
- `Dot`: Graphviz `digraph` output.
