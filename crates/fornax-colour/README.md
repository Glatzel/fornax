# fornax-colour

Pure-Rust colourimetry and automatic colour-conversion graph crate for Fornax,
inspired by [`colour-science/colour`](https://github.com/colour-science/colour).

## Features

- **CIE 1931 2° Illuminants & Chromaticity**: `A`, `B`, `C`, `D50`, `D55`, `D60`, `D65`, `D75`, `E`, `Dci`, `Custom(Chromaticity)`, McCamy `xy_to_cct`, and Kim et al. `cct_to_xy`.
- **Chromatic Adaptation Transforms (CAT)**: `Bradford`, `Cat02`, `Cat16`, `VonKries`, `Sharp`, and `XyzScaling`.
- **Transfer Functions (OETF/EOTF)**: `Linear`, `Srgb`, `Gamma(f64)`, `AdobeRgb`, `ProPhotoRgb`, `Bt709`, `Bt2020`, `DciP3`, `Pq` (ST 2084), `Hlg`, and `AcesCct`.
- **RGB Colourspaces**: `Srgb`, `DisplayP3`, `DciP3`, `AdobeRgb`, `AdobeWideGamutRgb`, `ProPhotoRgb`, `Bt709`, `Bt2020`, `Aces2065_1`, `AcesCg`, `AcesCct`, plus custom `RgbColourspaceSpec`.
- **Perceptual, Cylindrical & Video Models**: `CIE xyY`, `CIE 1960 UCS`, `CIE L*a*b*`, `CIE L*C*h(ab)`, `CIE L*u*v*`, `CIE L*C*h(uv)`, `Oklab`, `Oklch`, `LMS`, `HSV`, `HSL`, `Y'CbCr`, plus `delta_e_cie1976` and `delta_e_cie2000`.
- **Automatic Conversion Graph & Route Printing**: `ConversionGraph` computes shortest conversion paths with Dijkstra, fuses consecutive 3x3 linear matrix hops, and formats routes as **Mermaid**, **Unicode**, **ASCII**, **Short**, **Detailed**, or **Graphviz DOT**.

## Quickstart

```rust
use fornax_colour::{ColourNode, RouteFormat, convert, describe_conversion_path};

let oklab = convert([1.0, 0.0, 0.0], &ColourNode::srgb(), &ColourNode::oklab())?;
assert!((oklab[0] - 0.627955).abs() < 1e-5);

let mermaid = describe_conversion_path(
    &ColourNode::prophoto_rgb(),
    &ColourNode::srgb(),
    RouteFormat::Mermaid,
)?;
println!("{mermaid}");
# Ok::<(), fornax_colour::ColourError>(())
```

### Generic `f32` / `f64` precision

All math, graphs, and plans are generic over `ColourFloat` (`f32` and `f64`, defaulting to `f64`), with constants built from exact `i128` ratios for future `f128` quad precision (see [the reference note](../../docs/reference/colour/fornax-colour.md)):

```rust
use fornax_colour::{ColourNode, convert_as};

let lab_f32 = convert_as::<f32>(
    [1.0_f32, 1.0, 1.0],
    &ColourNode::srgb(),
    &ColourNode::lab_d65(),
)?;
assert!((lab_f32[0] - 100.0).abs() < 1e-3);
# Ok::<(), fornax_colour::ColourError>(())
```
