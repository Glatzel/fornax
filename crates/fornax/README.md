# `fornax`

High-level, composable Rust image-processing facade over the Fornax crates.

- `fornax::develop(path)`: fluent one-shot RAW development and TIFF export.
- `Frame<D, M>` + `IOperator<In>` / `IOperatorExt`: statically-typed, zero-overhead composable operators (`.then(...)`, `.tap(...)`) with compile-time demosaic + color + OETF fusion.
- Uniform re-exports of low-level crates: `fornax::{io, core, bmff, codec, tiff, raw, large_alloc}`.
