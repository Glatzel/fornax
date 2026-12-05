# Decoder Architecture

This document explains decoder dispatch, shared interfaces, per-format data flow, and validation contracts.

## Dispatch and adapters

The production decoder is pure-Rust `fornax_raw::Decoder`, dispatching DNG to
`fornax_raw::dng` and vendor containers to unconditional `canon`, `sony`,
`nikon`, `fujifilm`, `hasselblad`, `panasonic`, and `phase_one` modules. There
are no per-format Cargo features.

- `fornax_raw::decoder::dnc::DncDecoder` (Windows/macOS only) invokes Adobe DNG
  Converter and decodes the resulting DNG.
- Rawler and FlashRaw adapters live only in `crates/fornax-raw/benches/` and
  dev-only comparison paths.

## Format support matrix

| Tier | Format | Reference | Current state |
| --- | --- | --- | --- |
| 0 | DNG | [dng-decoder.md](../reference/decoders/reference/dng-decoder.md) | Default decoder implemented |
| 1 | Canon CR2 | [canon-cr2.md](../reference/decoders/reference/canon-cr2.md) | Lossless JPEG + `0xc640` unslicing; `sRAW`/`mRAW` rejected |
| 1 | Canon CR3/CRM | [canon-crx.md](../reference/decoders/reference/canon-crx.md) | Audited lossless CRX; C-RAW rejected |
| 1 | Sony ARW/NRW | [sony-arw.md](../reference/decoders/reference/sony-arw.md) | Uncompressed, ARW1, ARW2, ARW6, tiled LJPEG |
| 1 | Nikon NEF | [nikon-nef.md](../reference/decoders/reference/nikon-nef.md) | Uncompressed/packed/striped and mode-3 Huffman |
| 2 | Fujifilm RAF | [fuji-raf.md](../reference/decoders/reference/fuji-raf.md) | Uncompressed and block-lossless Bayer/X-Trans |
| 2 | Hasselblad 3FR | [hasselblad-3fr.md](../reference/decoders/reference/hasselblad-3fr.md) | 16-bit LE words and predictor-8 LJPEG |
| 2 | Panasonic RW2 | [panasonic-rw2.md](../reference/decoders/reference/panasonic-rw2.md) | Single-shot V4/V5/V6/V8 and stamped 12-bit |
| 2 | Phase One IIQ | [phase-one-iiq.md](../reference/decoders/reference/phase-one-iiq.md) | Modes 0, 3, 5, 6, and 8 |
| 3 | Other formats | [other-formats.md](../reference/decoders/reference/other-formats.md) | Unsupported-format policy |

## Module responsibilities

| Crate / module | Responsibility |
| --- | --- |
| `fornax-raw/src/protocol.rs` | `IDecoder`, `IDecoderEncoding`, `IPreprocessor`, `IPostProcessor` |
| `fornax-raw/src/primitive.rs` | `RawMosaic`, `CroppedMosaic`, `NormalizedMosaic`, image aliases |
| `fornax-raw/src/metadata.rs` | `ProcessMetadata`, `Levels`, `ColorCalibration` |
| `fornax-bmff` | Bounded ISO-BMFF boxes, FullBoxes, UUID payloads, sample tables |
| `fornax-tiff` | TIFF tags/values/directories, checked parsing, classic-TIFF writer |
| `fornax-codec` | `DecodeRequest`/`EncodeRequest`, `SampleBuffer`, generic codecs |
| `fornax-raw/src/dng/` | `DngTag`, `constants` (`34892`/`52546`), DNG decoder, `DngWriter` |
| `fornax-raw/src/decoder/{sony,canon,nikon,fujifilm,hasselblad,phase_one,panasonic}` | Vendor container parsing, private metadata, local `ICodecDecode`, DNG/Bayer mapping |
| `fornax-raw/src/decoder/mod.rs` | `Decoder` dispatch and `IDecoder` / `IDecoderDng` impls |

## Per-format contracts

- **DNG:** Classic/BigTIFF -> full-res CFA/`LinearRaw` IFD -> Rayon strip/tile
  decode (uncompressed, LJPEG-92, Deflate, lossy JPEG, JXL `52546`/`50002`) ->
  storage transforms + `OpcodeList1` + linearization -> `RawMosaic`.
  `OpcodeList2`/`3`, multi-channel `LinearRaw` (`1`/`7`/`34892`), 3-comp lossy
  JPEG, and multi-comp LJPEG tiles return typed errors. `ProcessMetadata.active_area`
  is full-frame; `BayerPattern` is relative to cropped mosaic; `default_crop` is
  advisory relative to active area.
- **Sony ARW/NRW:** Classic/BigTIFF -> full-res CFA IFD -> decrypted
  `DNGPrivateData` -> uncompressed 12-bit packed / 14/16-bit words, ARW1, ARW2,
  ARW6, or tiled/4-comp LJPEG (unpacked into 2 Bayer rows/JPEG row). Reduced-res
  YCbCr/`LinearRaw`, multi-sample ARQ, and non-Bayer CFAs return typed errors.
- **Fujifilm RAF:** Header pointers -> type-less RAF tags + Fuji IFD -> packed
  12-bit, 14/16-bit words, or Fuji 12/14/16-bit block-lossless. GFX Bayer uses
  explicit profiles; 36-plane X-Trans works through `raw_mosaic` and DNG export
  but is rejected at `process_metadata`/`cropped_mosaic`. Lossy RAF, SuperCCD,
  and FinePix DBP are rejected.
- **Hasselblad 3FR:** Classic LE TIFF -> root previews + CFA SubIFD -> 16-bit LE
  words (compression 1) or predictor-8 LJPEG (compression 7: 2 Huffman lengths/pair,
  per-row reset, `MSB32` 4-byte order, class-16 payload). Compression-7 strip
  byte counts are unreliable and do not bound payloads; checked strip offsets do.
  Explicit RGGB profiles (X1D/X1D II border removal); FFF, multi-shot, and tiled
  inputs are rejected.
- **Canon CR2:** Classic TIFF (`CR\x02\x00`) -> IFD3 (or `0xc5d8`) + Exif/MakerNote
  (`0x00e0` `SensorInfo`, `0x4001` `ColorData` / `0x0029` / `0x00a4`) -> 1/2/4-comp
  lossless JPEG (`SOF3`, `0x11` sampling) + `0xc640` vertical unslicing (including
  `double_line` height doubling) -> `RawMosaic::U16`. `sRAW`/`mRAW`, CRW/CIFF,
  restart intervals, and lossy `DQT` streams are rejected.
- **Canon CR3/CRM:** ISO-BMFF (`crx` brand; extension picks `Cr3`/`Crm`) -> CCTP
  first CRAW track -> CMT1-4 TIFF metadata + CMP1/IAD1 + CTMD ColorData ->
  lossless CRX (`RawMosaic::U16`). Pinned scope: CMP1 `0x0100`, 4 planes, encoding
  type 0, 0 transform levels, MDAT header `0x70`. IAD1 inclusive endpoints
  converted once; valid crop outside active area expands active area. C-RAW and
  non-2x2 layouts are rejected.
- **Phase One / Leaf IIQ:** Classic TIFF + private header at offset 8 -> maker-note
  IFD -> per-row IIQ modes `0`, `3`, `5`, `6`, `8` -> split black, curve,
  quadrant, bad-column, and flat-field correction -> `RawMosaic::U16` with
  `BlackLevel=0`, `WhiteLevel=65535`. Legacy Raw1/Raw2, `.MOS`, `.TIF`, and
  unknown profiles are rejected.
- **Panasonic RW2:** Classic TIFF magic 85 -> `RawDataOffset` IFD (fallback
  `StripOffsets`) -> single-shot V4/V5/V6/V8 or stamped 12-bit. Exclusive
  right/bottom crop/border coords, active-frame CFA shift, V4 black offset.
  Multi-shot, high-res, V7, and unknown CFAs are rejected before decode.

## Metadata, validation, and writer

- `fornax_tiff::Directory` (`BTreeMap<Tag, Value>`) preserves field types and
  unknown tags. Validation checks overflow/bounds, full-res selection,
  `ActiveArea`/`DefaultCrop`, black-level repeat shape, and 2x2 RGB Bayer
  conversion before preprocessing.
- `DngWriter` writes classic-TIFF uncompressed single-strip or lossless 256x256
  tiled (`LJPEG-92` for U8/U16, Deflate for U32/F32, `Zstd { level }` with
  `zstd` feature). Consumed frontend tags are omitted; outputs are regenerated,
  not byte-identical.

## References, licensing, and testing

- Primary specs: Adobe DNG 1.7.1.0, TIFF 6.0.
- `dnglab`/Rawler (LGPL-2.1), LibRaw (LGPL-2.1 / CDDL-1.0), darktable/RawTherapee
  (GPL) are behavioral references only; never copy incompatible source.
- Run `cargo test --workspace --all-features` and `cargo bench -p fornax-raw --no-run`
  for decoder/benchmark changes. Full corpus validation lives in `decoder-tracker`.
