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

## Precision model and future `f128` support

Because Fornax serves both colorimetric research and image-processing pipelines, `fornax-colour` is end-to-end generic over the sealed `ColourFloat` trait (defaulting to `f64`, implemented for `f32` and `f64`).

### How max-precision `f128` is preserved

1. **No `f64` constant bottlenecks**: Every standard constant in `fornax-colour` (illuminant `(x, y)` coordinates, RGB primaries, CAT matrices, Oklab `M1`/`M2`, CIE `216/24389` & `24389/27`, and transfer-function breakpoints) is constructed directly in `T` from exact `i128` fractions via `ColourFloat::from_ratio(num, den)`. An `i128` numerator/denominator preserves up to 38 decimal digits, exceeding IEEE 754 `binary128` (`f128`, 113-bit significand, ~34 decimal digits) with zero intermediate `f64` rounding.
2. **Precision-scaled numerical guards**: `mat3_inv`, division guards, and `Chromaticity` hashing use per-type constants (`EPSILON_DET`, `EPSILON_ZERO`, and canonical `u128` bit keys) rather than hardcoded `f64` epsilons.
3. **Research vs production guidance**:
   - Use `f64` (the default `T = f64`) for standard colorimetric reference calculations and ICC/DNG matrix pipelines.
   - Use `f32` (`ConversionGraph::<f32>`, `plan_as::<f32>`) for memory-bound or high-throughput pixel buffers when `f32` end-to-end execution is desired.
   - When Rust stabilizes `f128` on target platforms, enable an opt-in `f128` Cargo feature (kept out of `default` so production binaries avoid software-emulated `f128` codegen).

### Checklist for enabling `f128` when stabilized in Rust

1. Add an opt-in `f128 = []` feature in `crates/fornax-colour/Cargo.toml`.
2. In `crates/fornax-colour/src/scalar.rs`, add `#[cfg(feature = "f128")] impl sealed::Sealed for f128 {}` and `impl ColourFloat for f128` with `EPSILON_DET = 1e-24`, `EPSILON_ZERO = 1e-30`, `PI = core::f128::consts::PI`, `to_canonical_bits` returning `self.to_bits()`, and `DEFAULT_GRAPH_F128: OnceLock<ConversionGraph<f128>>`.
3. Keep `image` (`image::Primitive`) and `serde` feature bounds scoped so `fornax-colour` continues compiling cleanly with `--features f128 --no-default-features` even if upstream crates do not yet support `f128`.
