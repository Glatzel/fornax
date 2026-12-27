# Plan: Follow-Up SIMD and Algorithm Performance Roadmap

## Goal

Capture concrete, high-impact optimization opportunities identified during the 7-round `fearless_simd` campaign (`chore/simd-perf-improvements`, commits `f72db61`..`f30d710`, PR #818) for future performance sessions, especially for 60 MP+ multi-threaded RAW pipelines (e.g., Sony A7R V 9504×6336 = 60.22 MP).

## Scope

### Priority 1: Compute-Bound Demosaicers
- **Remaining AMaZE passes (`crates/fornax-raw/src/demosaic/amaze.rs`):**
  - Observed at 60.22 MP MT on synthetic noisy Bayer data: `amaze_f32` is ~1,849.5 ms (`1.63x` 1T speedup from Round 5, `1.00x` MT) because high-frequency noise triggers the Nyquist path and several large tile passes remain scalar: `interpolate_diagonal_red_blue`, `refine_green_from_red_blue`, `interpolate_chroma`, and follow-up Nyquist refinement loops.
  - Vectorize these remaining `f32` passes via `fearless_simd` with precomputed `rx` offsets (expected **3–5x** 1T & MT).
- **VNG / VNG4 8-pixel-wide SoA vectorization (`crates/fornax-raw/src/demosaic/vng.rs`):**
  - Observed at 60.22 MP MT: `vng_f32` / `vng4_f32` take ~609–635 ms (`1.53–1.59x` MT). Round 5 vectorized per-pixel 8-gradient accumulation and 4-channel blending, while the horizontal loop still iterates pixel-by-pixel with Bayer phase branches.
  - Vectorize across 8 same-parity pixels horizontally via deinterleaved even/odd `f32x8` loads from `strip` (expected **2.5–4x**).

### Priority 2: Beating 60 MP DRAM Bandwidth & Page-Fault Overhead
- **L2-resident fused row-band streaming pipeline (`fornax-raw` + `fornax-colour` + `fornax`):**
  - Observed at 60.22 MP MT: standalone `raw_preprocess_f32` (~233 ms), `demosaic_linear_f32` (~70 ms), `postprocessor`, `fornax-colour`, and `quantize` are DRAM-bandwidth bound (`1.00x–1.05x` MT) due to reading/writing 240–720 MB full-frame intermediates.
  - Fuse `postprocessor -> ConversionPlan -> TransferFunction -> quantize` per L2-resident tile/row-band inside `IDemosaicPlan::render_into` / `render_into_mapped` (expected **2–3x** end-to-end 60 MP throughput).
- **Caller-owned `decode_into` buffer-reuse APIs & `fornax-large-alloc` THP tuning:**
  - Observed in Round 6: `fornax_large_alloc::zeroed_samples` improved TLB locality for random-access buffers, but added ~5–7 ms of kernel `mmap` + `MADV_HUGEPAGE` + `munmap` page-fault overhead in tight 60.22 MP loops (`sony_arw2` MT: `32.04 -> 39.20 ms`).
  - Add `decode_into(&request, &mut [u16])` entry points for batch/burst callers and benchmark higher `MADV_HUGEPAGE` thresholds (e.g., 32–64 MiB) for linear single-pass decoders.

### Priority 3: Remaining Decoders, Codecs, `f64` Parity & Arch Specialization
- **Remaining vendor decoders (`crates/fornax-raw/src/decoder/`):**
  - Profile and optimize Canon CR2/CR3 (`canon/`), Nikon NEF (`nikon/codec.rs`), Phase One IIQ lossless (`phase_one/codec.rs`), Panasonic V4–V8 (`panasonic/codec/v4.rs..v8.rs`), Sony ARW1 (`sony/codec/arw1.rs`), and Fujifilm X-Trans (`fujifilm/codec.rs::decode_xtrans_lines`).
- **`fornax-codec` Huffman & compression codecs (`crates/fornax-codec/src/`):**
  - Speculative 2-symbol or branchless LJPEG Huffman table lookup + predictor reconstruction (`ljpeg.rs`), and Deflate/LZW/PackBits profiling on 60 MP strips.
- **`f64` SIMD parity & specialized 3-channel shuffles:**
  - Vectorize `f64` paths for `dht`, `lmmse`, and `amaze` (`fornax-raw/src/demosaic/`).
  - Add architecture-specialized 3-channel interleave/deinterleave kernels (`vpshufb`/`vpermd` on x86_64 AVX2, `vld3`/`vst3` on aarch64 NEON) in `crates/fornax-tiff/src/simd.rs` and verify AVX-512 / Apple Silicon NEON `fearless_simd` codegen.

## Checklist

- [ ] Vectorize remaining `amaze.rs` `f32` passes (`interpolate_diagonal_red_blue`, `refine_green_from_red_blue`, `interpolate_chroma`, Nyquist follow-ups)
- [ ] Vectorize `vng.rs` horizontally across 8 same-parity pixels (SoA `f32x8`)
- [ ] Fuse `postprocessor -> fornax-colour -> transfer -> quantize` into L2-resident `IDemosaicPlan` streaming sinks
- [ ] Add `decode_into` buffer-reuse APIs and tune `fornax-large-alloc` THP threshold
- [ ] Profile/vectorize remaining vendor decoders (CR2/CR3, NEF, Phase One IIQ, Panasonic V4–V8, ARW1, X-Trans)
- [ ] Optimize `ljpeg.rs` Huffman lookup, `f64` demosaic parity (`dht`/`lmmse`/`amaze`), and 3-channel TIFF/AVX-512/NEON kernels

## Files

- `crates/fornax-raw/src/demosaic/{amaze,vng,dht,lmmse}.rs`
- `crates/fornax-raw/src/decoder/{canon,nikon,phase_one,panasonic,sony,fujifilm}/`
- `crates/fornax-large-alloc/src/large_alloc.rs`
- `crates/fornax-codec/src/ljpeg.rs`
- `crates/fornax-tiff/src/simd.rs`
- `crates/fornax/src/`

## Validation

- Verify bit-exactness (or strict <= 1–2 ULP `f32` / `f64` parity) via unit tests on non-SIMD-multiple widths and edge cases.
- Run `scripts/agent-validation.sh --full` before final handoff.
- Benchmark 12.58 MP 1T and 60.22 MP (Sony A7R V 9504×6336) MT release runs sequentially (`RAYON_NUM_THREADS=1` then default) against `main`.

## Decisions

- Keep `fearless_simd` as the default portable SIMD layer with zero `unsafe`, isolating architecture intrinsics only where hardware instructions lack portable equivalents (e.g., bit-unpacking / 3-channel byte shuffles).
- Preserve separation between decode, preprocess, demosaic, and postprocess contracts while fusing memory passes through trait sinks (`IDemosaicPlan`).
