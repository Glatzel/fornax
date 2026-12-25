# Architecture Overview

This document explains Fornax's crate boundaries, stage contracts, and end-to-end image-processing data flow.

## Purpose

Fornax is a Rust RAW-image pipeline with separate decode, preprocess, demosaic,
and post-process stages. Decoders return a raw mosaic plus normalized metadata;
preprocessing operates on the cropped mosaic, demosaicing reconstructs RGB, and
post-processing converts color spaces.

The active pipeline accepts conventional 2x2 RGB Bayer input only (`RGGB`,
`BGGR`, `GRBG`, `GBRG`). X-Trans, four-color, monochrome, and arbitrary CFAs are
rejected before preprocessing.

## Crate map

| Crate | Role | Internal dependencies |
| --- | --- | --- |
| `fornax-io` | Shared `ByteOrder` and owned/mapped `ByteSource` (`mmap` feature). | None |
| `fornax-core` | Shared `MonoImage`, `RgbImage`, `RgbaImage`, `UvImage`, `MultiPlaneImage`, and `Rect`. | None |
| `fornax-bmff` | Bounded ISO-BMFF boxes, FullBoxes, UUID payloads, and sample tables. | None |
| `fornax-large-alloc` | Linux `alloc_zeroed` + `MADV_HUGEPAGE` hints for large owned buffers. | None |
| `fornax-codec` | Format-neutral decode/encode requests, `SampleBuffer`, `ICodecDecode`/`ICodecEncode`, predictors, Huffman, generic codecs. | `fornax-core`, `fornax-io`, `fornax-large-alloc` |
| `fornax-colour` | Colourimetry primitives, CATs, transfer functions, RGB/CIE/Oklab/HSV/YCbCr models, automatic conversion graph with 3x3 fusion, and Mermaid/Unicode/DOT route printing. | `fornax-core` (opt) |
| `fornax-tiff` | Generic TIFF tags, values, directories, classic/BigTIFF parser, classic-TIFF writer, `raster` codec bridge, `image-io` (`TiffImage`). | `fornax-io`, `fornax-codec` (`raster`), `fornax-core` (`image-io`) |
| `fornax-raw` | Shared raw contracts, DNG decoder/writer, 7 unconditional vendor decoders, preprocess, demosaic, post-process, public facade. | `fornax-core`, `fornax-io`, `fornax-bmff`, `fornax-codec`, `fornax-colour`, `fornax-large-alloc`, `fornax-tiff` |
| `fornax` | High-level umbrella facade: `develop()`, `Frame`, `IOperator`/`IOperatorExt`, `ops`, `presets`, and low-level re-exports. | `fornax-io`, `fornax-core`, `fornax-bmff`, `fornax-codec`, `fornax-colour` (opt), `fornax-large-alloc`, `fornax-tiff` (opt), `fornax-raw` (opt) |
| `fornax-raw-cli` | Standalone `fornax-raw` batch CLI for DNG, TIFF/JPEG, and metadata JSON. | `fornax`, `fornax-raw` |
| `compare-demosaic` | Synthetic demosaic evaluation runner. | `fornax-raw`, `fornax-tiff`, `fornax-devtool` |
| `decoder-tracker` | Manual sharded raw.pixls.us regression tracker and golden manifest/hash tool. | `fornax-raw`, `fornax-tiff` |
| `fornax-devtool` | Benchmark config and image-saving helpers. | `fornax-bmff`, `fornax-tiff` |
| `fornax-py` | PyO3/Maturin binding source (`crates/fornax-raw-py`), excluded from workspace pending API redesign. | External Python |

## Decoder and codec contracts

`fornax_raw::protocol::IDecoder` separates parsing from sample/metadata access:

```rust
pub trait IDecoder: Send + Sync {
    fn decode(input: &Path) -> Result<Self, DecodeError> where Self: Sized;
    fn raw_mosaic(&self) -> Result<RawMosaic, DecodeError>;
    fn cropped_mosaic<T: RawFloat>(&self) -> Result<CroppedMosaic<T>, DecodeError>;
    fn process_metadata(&self) -> Result<ProcessMetadata, DecodeError>;
    fn encoding_metadata(&self) -> EncodingMetadata { EncodingMetadata::unknown() }
}
```

`fornax_raw::dng::metadata::IDecoderDng` extends `IDecoder` with
`dng_metadata(&self) -> Result<Directory, DecodeError>`. `Decoder` dispatches
DNG and the seven unconditional vendor modules (`canon`, `sony`, `nikon`,
`fujifilm`, `hasselblad`, `panasonic`, `phase_one`).

At the codec layer, `fornax_codec::ICodecDecode` decodes a `DecodeRequest` into
a single-band `SampleBuffer` (`U8`/`U16`/`U32`/`F32`/`F64` `MonoImage`).
`fornax-codec` owns format-neutral codecs (`DecodeCompression`/`EncodeCompression`)
and never depends on TIFF, DNG, or vendor raw types; vendor stream codecs stay
inside `fornax-raw`. `fornax-tiff`'s `raster` feature connects
`RasterLayout`/`RasterRequest` to `fornax-codec`, while `image-io` (enabled by
default) adds `TiffImage` IO via `fornax-core` and `image`;
`fornax_raw::dng::constants` owns DNG-specific compression IDs (`34892`,
`52546`) before falling back to `resolve_tiff_compression`.

## Pipeline flow

```text
RAW file -> IDecoder::decode -> raw_mosaic / process_metadata / normalized_mosaic<T>
         -> (CropCast -> NormalizeLevels | Preprocessor) -> NormalizedMosaic<T>
         -> IDemosaicPlan (render_into / render_into_mapped) -> RgbImage<T | u8 | u16>
```

- `RawMosaic::crop_and_normalize` (and `PendingMosaic` -> `NormalizeLevels`)
  fuses active-area cropping, float casting, and black/white level normalization
  into one parallel pass; `Preprocessor` remains available for already-cropped
  mosaics.
- `IDemosaicPlan` executes tiled and row-streaming demosaicers directly into
  caller-owned `T` (`render_into`) or mapped `Out` (`render_into_mapped`)
  buffers while fusing `WhiteBalance`, `ColorConvert`, `MapRows`, `EncodeOetf`,
  and `Quantize` in one parallel pass.
- `PostProcessor::default()` runs `Rcd` demosaicing and applies green-normalized
  white-balance coefficients when present; `fornax-raw-cli` also defaults to `Rcd`.
- `PostProcessor` can emit camera-native RGB (default) or convert scene-linear
  samples to `Srgb`, `AdobeRgb`, `WideGamutRgb`, `ProPhotoRgb`, `Xyz`,
  `Aces2065_1`, `AcesCg`, `DciP3`, or `Rec2020`.
- `ProcessMetadata` carries `active_area`, `default_crop` (advisory only),
  levels, active-area-relative `BayerPattern`, white-balance/level provenance,
  and optional DNG `ColorMatrix1/2`, `ForwardMatrix1/2`, and `CameraCalibration1/2`.

## Supported formats

| Format | Module | Summary | Reference |
| --- | --- | --- | --- |
| DNG | `dng` | Classic/BigTIFF, Uncompressed/LJPEG-92/Deflate/Lossy JPEG/JXL, `OpcodeList1`, `DngWriter`. | [dng-decoder.md](../reference/decoders/reference/dng-decoder.md) |
| Canon CR2/CR3/CRM | `decoder::canon` | CR2 classic TIFF + sliced LJPEG (`0xc640`); CR3/CRM ISO-BMFF lossless CRX (`sRAW`/`mRAW`/C-RAW rejected). | [canon-cr2.md](../reference/decoders/reference/canon-cr2.md), [canon-crx.md](../reference/decoders/reference/canon-crx.md) |
| Sony ARW/NRW | `decoder::sony` | Classic/BigTIFF, encrypted `DNGPrivateData`, 12p/14w/16w, ARW1/2/6, tiled/4-comp LJPEG. | [sony-arw.md](../reference/decoders/reference/sony-arw.md) |
| Nikon NEF | `decoder::nikon` | Uncompressed, packed, striped, and mode-3 Huffman with type-2 maker notes. | [nikon-nef.md](../reference/decoders/reference/nikon-nef.md) |
| Fujifilm RAF | `decoder::fujifilm` | Packed/word and block-lossless; GFX Bayer to pipeline, X-Trans to `raw_mosaic`/DNG only. | [fuji-raf.md](../reference/decoders/reference/fuji-raf.md) |
| Hasselblad 3FR | `decoder::hasselblad` | Little-endian TIFF, 16-bit words and predictor-8 LJPEG, explicit RGGB profiles. | [hasselblad-3fr.md](../reference/decoders/reference/hasselblad-3fr.md) |
| Phase One IIQ | `decoder::phase_one` | Private IFD at offset 8; modes 0/3/5/6/8 + sensor/flat-field correction (`BlackLevel=0`). | [phase-one-iiq.md](../reference/decoders/reference/phase-one-iiq.md) |
| Panasonic RW2 | `decoder::panasonic` | Magic 85 TIFF; single-shot V4/V5/V6/V8 and stamped 12-bit (V7 excluded). | [panasonic-rw2.md](../reference/decoders/reference/panasonic-rw2.md) |

See [decoder.md](decoder.md) for detailed per-format data flow, validation rules,
and writer invariants.

## Benchmarks and regression tracking

- Decoder benchmarks (`crates/fornax-raw/benches/decoder.rs`) compare Fornax,
  Rawler, and FlashRaw over the golden perf manifest (`decode`, `raw_mosaic`,
  `cropped_mosaic` in `f32`; see [benchmark.md](../reference/decoders/operations/benchmark.md)).
- `decoder-tracker` validates the pointer-only `raw.pixls.us` manifest and
  golden sets; see [corpus.md](../reference/decoders/operations/corpus.md) and
  [crates/decoder-tracker/AGENTS.md](../../crates/decoder-tracker/AGENTS.md).
