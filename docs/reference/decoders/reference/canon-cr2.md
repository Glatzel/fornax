# Canon CR2 reference notes

This reference note records pinned sources, decoder behavior, and implementation boundaries for Canon CR2.

## Support summary

Tier 1 supports classic TIFF Canon CR2 (`CR\x02\x00`) with lossless JPEG (`SOF3`)
compression in 1-, 2-, and 4-component (`8..=16`-bit) Bayer streams, including
`0xc640` vertical slicing and automatic `double_line` row-doubling geometry.

Subsampled `sRAW`/`mRAW` (`CameraSettings[46]` in `1..=2`, 3-component scans, or
non-`0x11` sampling factors), Canon CIFF `.CRW` (`HEAPCCDR`), CHDK non-CR2 raw
dumps, lossy `DQT` streams, restart intervals (`DRI`), and Dual Pixel RAW
auxiliary subframes are outside scope and return typed unsupported or invalid
errors.

## Pinned behavioral references

- Canon CR2 container and `0xc640` slice layout notes:
  <https://lclevy.free.fr/cr2/>.
- ExifTool Canon MakerNote tag tables (`SensorInfo` `0x00e0`, `ColorData`
  `0x4001`, `WBInfo` `0x0029`, `WhiteBalanceTable` `0x00a4`):
  <https://exiftool.org/TagNames/Canon.html>.
- dnglab/Rawler at `62b77de1a206d467e910d55199191068b45a9cc1` (`LGPL-2.1`),
  files `rawler/src/decoders/cr2.rs` and `rawler/src/decoders/cr2/colordata.rs`,
  used as a behavioral reference only. Fornax implements CR2 parsing,
  unslicing, and metadata mapping independently in original Rust.

## Container, slicing, and metadata contracts

- **Header and IFDs:** Classic little-endian or big-endian TIFF (`magic == 42`)
  with `CR\x02\x00` at bytes `8..12` and the raw IFD pointer at bytes `12..16`
  (falling back to the first IFD containing `0xc5d8` when zero). `ExifIfdPointer`
  (`0x8769`) and `MakerNote` (`0x927c`) use file-absolute offsets.
- **Slicing (`0xc640`):** `[count, regular_width, last_width]` describes
  `count` vertical slices of `regular_width` samples followed by one slice of
  `last_width` samples. When `slice_total_width * 2 == ljpeg_width`, the decoder
  doubles height (`raw_height = ljpeg_height * 2`) to recover full-frame Bayer
  dimensions (`double_line` layout on 5D Mark IV, 5DS, 5DS R, and 6D Mark II).
- **Active area (`0x00e0`):** `SensorInfo` indices `5..=8` store inclusive
  `(left, top, right, bottom)` borders, converted once to half-open
  `ActiveArea` rectangles. Full-frame `GBRG` vs `RGGB` CFA profiles are shifted
  by `(active.x & 1, active.y & 1)`.
- **Levels and white balance (`0x4001`):** Supports versioned `SHORT` and
  `UNDEFINED` (`-4`, `-3`, `1..=15`) `ColorData` plus legacy unversioned arrays
  of length `582`, `653`, and `796`, with PowerShot `0x0029` / `0x00a4` WB
  fallbacks and `EOS 1000D` corrupt black-level suppression.
