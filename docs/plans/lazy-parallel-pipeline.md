# Plan: End-to-End Lazy Pipeline API & Tiled Demosaic Fusion

## Goal

Make the Fornax RAW development pipeline end-to-end lazy and cache-fused before SIMD kernel vectorization:
- Eliminate intermediate full-frame allocations and redundant DRAM passes (`CropCast -> NormalizeLevels` and `PendingRgb -> Quantize<u8/u16>`).
- Eliminate single-threaded tile scatter, full-image PPG pre-pass in RCD, single-threaded `normalization_scale`, and separate post-render passes in tiled demosaicers.
- Keep all existing public contracts compatible and all demosaic outputs bit-exact.

## Scope

### Phase 1 (`chore/lazy-parallel-pipeline` — current branch)
- `fornax-raw`:
  - Add `crop_and_normalize`, `RawMosaic::crop_and_normalize`, and defaulted `IDecoder::normalized_mosaic`.
  - Parallelize exact `normalization_scale` (and `normalization_scale_checked` for lazy AMaZE NaN validation).
  - Extend `IDemosaicPlan<T>` with `render_into` and `render_into_mapped`.
  - Add safe 2D `TileTarget` splitting and migrate `Rcd`, `Amaze`, `Dht`, `Lmmse` to direct parallel tile-row writes + fused `post` / `write_segment`.
  - Replace RCD's full-image PPG pre-pass with border-only `PpgPlan::fill_row_range`.
  - Inline measured CFA sample restoration in `Amaze` and `Dht`.
- `fornax`:
  - Add `PendingMosaic<T>` for lazy `CropCast -> NormalizeLevels` fusion.
  - Add `IRowOp<T>`, `IdentityRowOp`, `RowOpChain<A, B>`, and `MapRows<F>` for extensible, order-preserving fusion in `PendingRgb<'a, T, Post>`.
  - Fuse `PendingRgb -> Quantize<u8>` / `Quantize<u16>` via `render_into_mapped` and expose `render_into` / `render_into_u8` / `render_into_u16` buffer reuse.
  - Add `ColorConvert::with_white_balance` for unfused `WhiteBalance -> ColorConvert` parity.
  - Update `DevelopBuilder::run_frame` and `DevelopBuilder::save_tiff`.
- `fornax-raw-cli` & `docs`:
  - Update `convert::render_with` to use `normalized_mosaic` and `render_into_mapped` for TIFF (`u16`) and JPEG (parallel sRGB + `u8`).
  - Update `docs/architecture/overview.md`.

### Phase 2 (Next session — SIMD optimization worktree)
Deferred until Phase 1 is merged and CPU is idle for clean Criterion benchmarks:
- [ ] Vectorize `crop_and_normalize` and `Preprocessor::process` row normalization (`u16`/`f32`/`f64`).
- [ ] Vectorize `CastColorOp::apply_row` (3-channel RGB gains and 3x3 matrix multiply).
- [ ] Vectorize `TransferFunction::encode_slice` (sRGB, Rec.709, Gamma) and `quantize_slice_u8` / `quantize_slice_u16`.
- [ ] Vectorize demosaic hot loops behind `IDemosaicPlan` (`Rcd`, `Linear`, `Ppg`, `Amaze`, `Dht`, `Lmmse`, `Vng`).
- [ ] Run clean `cargo bench -p fornax-raw --bench demosaic` and `preprocessor` baselines on idle CPU.

## Checklist

- [x] Step 1: Worktree & plan doc (`docs/plans/lazy-parallel-pipeline.md`)
- [x] Step 2: Fused `crop_and_normalize` in `fornax-raw`
- [x] Step 3: Parallel exact `normalization_scale` in `fornax-raw`
- [x] Step 4: `IDemosaicPlan` sinks, safe `TileTarget`, and all 8 demosaicers
- [x] Step 5: `fornax` lazy `PendingMosaic`, extensible `PendingRgb`, and fused `Quantize`
- [x] Step 6: `fornax-raw-cli` and `docs/architecture/overview.md`
- [x] Step 7: Full workspace validation (`scripts/agent-validation.sh --full`) & bench compile check

## Files

- `crates/fornax-raw/src/preprocessor.rs`
- `crates/fornax-raw/src/crop_cast.rs`
- `crates/fornax-raw/src/primitive.rs`
- `crates/fornax-raw/src/protocol.rs`
- `crates/fornax-raw/src/demosaic/numerics.rs`
- `crates/fornax-raw/src/demosaic/protocol.rs`
- `crates/fornax-raw/src/demosaic/linear.rs`
- `crates/fornax-raw/src/demosaic/ppg.rs`
- `crates/fornax-raw/src/demosaic/vng.rs`
- `crates/fornax-raw/src/demosaic/rcd.rs`
- `crates/fornax-raw/src/demosaic/amaze.rs`
- `crates/fornax-raw/src/demosaic/dht.rs`
- `crates/fornax-raw/src/demosaic/lmmse.rs`
- `crates/fornax-raw/src/demosaic.rs`
- `crates/fornax/src/transfer.rs`
- `crates/fornax/src/ops/mod.rs`
- `crates/fornax/src/develop.rs`
- `crates/fornax/tests/pipeline.rs`
- `crates/fornax-raw-cli/src/convert.rs`
- `docs/architecture/overview.md`

## Validation

- `scripts/agent-validation.sh --full`
- `cargo check --workspace --benches`
- Note: Wall-clock Criterion benchmarks are deferred to Phase 2 due to concurrent CPU activity.

## Decisions

- Keep all new code 100% safe Rust and zero new dependencies.
- Preserve bit-exact demosaic outputs and existing snapshot tests.
- Move AMaZE's non-finite sample check from `plan_with_options` into `render_into` / `render_into_mapped` (piggybacked on `normalization_scale_checked`) so `plan` is O(1) across all 8 demosaicers.
