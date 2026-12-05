use fornax_tiff::constants::TiffTag;
use fornax_tiff::{ByteOrder, Directory, ParsedTiff, Tag, TiffSource, Value};
use image::math::Rect;

use crate::decoder::canon::color_data::{self, ColorDataStatus};
use crate::decoder::canon::{CanonCrxHeader, invalid};
use crate::error::DecodeError;

const CR2_ID_TAG: Tag = Tag(0xc5d8);
const CR2_SLICES_TAG: Tag = Tag(0xc640);
const MAKER_CAMERA_SETTINGS_TAG: Tag = Tag(0x0001);
const MAKER_POWERSHOT_WB_TAG: Tag = Tag(0x0029);
const MAKER_WB_TABLE_TAG: Tag = Tag(0x00a4);
const MAKER_SENSOR_INFO_TAG: Tag = Tag(0x00e0);
const MAKER_COLOR_DATA_TAG: Tag = Tag(0x4001);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cr2Slices {
    pub count: usize,
    pub regular_width: usize,
    pub last_width: usize,
}

#[derive(Clone, Debug)]
pub struct RawLayout {
    pub offset: usize,
    pub byte_count: usize,
    pub compression: u16,
    pub precision: u8,
    pub predictor: u8,
    pub ljpeg_width: usize,
    pub ljpeg_height: usize,
    pub width: usize,
    pub height: usize,
    pub slices: Option<Cr2Slices>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LegacyWb {
    pub tag: u16,
    pub gains: [u32; 3],
}

pub struct ParsedCr2 {
    pub parsed: ParsedTiff,
    pub exif_ifd: Option<Directory>,
    pub makernote: Option<Directory>,
    pub layout: RawLayout,
    pub active_area: Rect,
    pub color_data: ColorDataStatus,
    pub legacy_wb: Option<LegacyWb>,
}

pub fn parse(source: TiffSource) -> Result<ParsedCr2, DecodeError> {
    let (byte_order, raw_ifd_offset) = parse_cr2_header(source.as_ref())?;
    let parsed = fornax_tiff::parse_source(source)
        .map_err(|error| invalid(format!("parsing Canon CR2 TIFF failed: {error}")))?;

    let raw_ifd = if raw_ifd_offset != 0 {
        fornax_tiff::parse_ifd_at(&parsed.source, u64::from(raw_ifd_offset), byte_order, 0)
            .map_err(|error| invalid(format!("parsing Canon CR2 raw IFD failed: {error}")))?
    } else {
        parsed
            .directories
            .iter()
            .find(|dir| dir.contains_key(&CR2_ID_TAG))
            .cloned()
            .ok_or_else(|| invalid("Canon CR2 raw IFD is missing"))?
    };

    let exif_offset = unsigned_scalar_opt(parsed.root().get(&Tag::from(TiffTag::ExifIfdPointer)))?;
    let exif_ifd = exif_offset
        .map(|offset| {
            fornax_tiff::parse_ifd_at(&parsed.source, u64::from(offset), byte_order, 0)
                .map_err(|error| invalid(format!("parsing Canon CR2 Exif IFD failed: {error}")))
        })
        .transpose()?;

    let makernote = if let Some(exif_off) = exif_offset {
        parse_makernote_from_exif(&parsed.source, exif_off, byte_order)?
    } else {
        None
    };

    if let Some(cs) = makernote
        .as_ref()
        .and_then(|mn| mn.get(&MAKER_CAMERA_SETTINGS_TAG))
    {
        let values = unsigned_vec_value(cs)?;
        if let Some(&mode) = values.get(46)
            && (mode == 1 || mode == 2)
        {
            return Err(DecodeError::Unsupported(
                "Canon CR2 sRAW/mRAW is unsupported".into(),
            ));
        }
    }

    let compression = raw_ifd
        .get(&Tag::from(TiffTag::Compression))
        .map(unsigned_scalar)
        .transpose()?
        .unwrap_or(6);
    if !matches!(compression, 6 | 7) {
        return Err(DecodeError::Unsupported(
            format!("Canon CR2 compression {compression} is unsupported").into(),
        ));
    }
    let compression =
        u16::try_from(compression).map_err(|_| invalid("Canon CR2 compression exceeds u16"))?;

    let offsets = raw_ifd
        .get(&Tag::from(TiffTag::StripOffsets))
        .ok_or_else(|| invalid("Canon CR2 StripOffsets is missing"))
        .and_then(unsigned_vec_value)?;
    let offset = usize::try_from(
        *offsets
            .first()
            .ok_or_else(|| invalid("Canon CR2 StripOffsets is empty"))?,
    )
    .map_err(|_| invalid("Canon CR2 StripOffsets exceeds usize"))?;
    if offset >= parsed.source.len() {
        return Err(invalid("Canon CR2 strip offset is out of bounds"));
    }

    let byte_count = match raw_ifd.get(&Tag::from(TiffTag::StripByteCounts)) {
        Some(value) => {
            let counts = unsigned_vec_value(value)?;
            let count = usize::try_from(
                *counts
                    .first()
                    .ok_or_else(|| invalid("Canon CR2 StripByteCounts is empty"))?,
            )
            .map_err(|_| invalid("Canon CR2 StripByteCounts exceeds usize"))?;
            if count == 0 {
                return Err(invalid("Canon CR2 StripByteCounts is zero"));
            }
            let end = offset
                .checked_add(count)
                .ok_or_else(|| invalid("Canon CR2 strip range overflow"))?;
            if end > parsed.source.len() {
                return Err(invalid("Canon CR2 strip data exceeds file length"));
            }
            count
        }
        None => parsed.source.len() - offset,
    };

    let ljpeg = fornax_codec::ljpeg::inspect_header(&parsed.source[offset..offset + byte_count])
        .map_err(map_ljpeg_header_error)?;
    if ljpeg.components == 3
        || ljpeg.sampling_factors[..ljpeg.components]
            .iter()
            .any(|&factor| factor != 0x11)
    {
        return Err(DecodeError::Unsupported(
            "Canon CR2 sRAW/mRAW subsampled YCbCr is unsupported".into(),
        ));
    }
    if !matches!(ljpeg.components, 1 | 2 | 4) {
        return Err(DecodeError::Unsupported(
            format!(
                "Canon CR2 LJPEG component count {} is unsupported",
                ljpeg.components
            )
            .into(),
        ));
    }
    if !(8..=16).contains(&ljpeg.precision) {
        return Err(invalid(format!(
            "Canon CR2 bit depth {} is outside 8..=16",
            ljpeg.precision
        )));
    }

    let ljpeg_width = ljpeg
        .frame_width
        .checked_mul(ljpeg.components)
        .ok_or_else(|| invalid("Canon CR2 LJPEG width overflow"))?;
    let ljpeg_height = ljpeg.frame_height;
    let total_samples = ljpeg_width
        .checked_mul(ljpeg_height)
        .ok_or_else(|| invalid("Canon CR2 sample count overflow"))?;
    if total_samples == 0 || (total_samples as u64) > CanonCrxHeader::MAX_PIXELS {
        return Err(invalid("Canon CR2 mosaic dimensions exceed limits"));
    }

    let sensor_info = makernote
        .as_ref()
        .and_then(|mn| mn.get(&MAKER_SENSOR_INFO_TAG))
        .map(unsigned_vec_value)
        .transpose()?;

    let (width, height, slices) = resolve_geometry(
        raw_ifd.get(&CR2_SLICES_TAG),
        sensor_info.as_deref(),
        ljpeg_width,
        ljpeg_height,
        total_samples,
    )?;

    let active_area = parse_active_area(sensor_info.as_deref(), width, height)?;

    let color_data = match makernote
        .as_ref()
        .and_then(|mn| mn.get(&MAKER_COLOR_DATA_TAG))
    {
        Some(value) => color_data::parse_color_data(value)?,
        None => ColorDataStatus::Missing,
    };

    let legacy_wb = if matches!(color_data, ColorDataStatus::Parsed(_)) {
        None
    } else {
        parse_legacy_wb(makernote.as_ref())?
    };

    Ok(ParsedCr2 {
        parsed,
        exif_ifd,
        makernote,
        layout: RawLayout {
            offset,
            byte_count,
            compression,
            precision: ljpeg.precision,
            predictor: ljpeg.predictor,
            ljpeg_width,
            ljpeg_height,
            width,
            height,
            slices,
        },
        active_area,
        color_data,
        legacy_wb,
    })
}

fn parse_cr2_header(bytes: &[u8]) -> Result<(ByteOrder, u32), DecodeError> {
    if bytes.len() >= 14 && &bytes[6..14] == b"HEAPCCDR" {
        return Err(DecodeError::Unsupported(
            "Canon CRW (CIFF) is unsupported".into(),
        ));
    }
    if bytes.len() < 16 {
        return Err(invalid("Canon CR2 header is shorter than 16 bytes"));
    }
    let byte_order = match &bytes[..2] {
        b"II" => ByteOrder::Little,
        b"MM" => ByteOrder::Big,
        _ => return Err(invalid("missing CR2 TIFF byte-order marker")),
    };
    let magic = read_u16(bytes, 2, byte_order)?;
    if magic != 42 {
        return Err(invalid(format!("unexpected CR2 TIFF magic {magic}")));
    }
    if &bytes[8..10] != b"CR" {
        return Err(DecodeError::Unsupported(
            "file does not have a Canon CR2 signature".into(),
        ));
    }
    if bytes[10] != 2 || bytes[11] != 0 {
        return Err(DecodeError::Unsupported(
            format!(
                "Canon CR2 header version {}.{} is unsupported",
                bytes[10], bytes[11]
            )
            .into(),
        ));
    }
    let raw_ifd_offset = read_u32(bytes, 12, byte_order)?;
    Ok((byte_order, raw_ifd_offset))
}

fn parse_makernote_from_exif(
    source: &[u8],
    exif_offset: u32,
    byte_order: ByteOrder,
) -> Result<Option<Directory>, DecodeError> {
    let base = usize::try_from(exif_offset)
        .map_err(|_| invalid("Canon CR2 Exif IFD offset exceeds usize"))?;
    let count = usize::from(read_u16(source, base, byte_order)?);
    let entries_start = base
        .checked_add(2)
        .ok_or_else(|| invalid("Canon CR2 Exif IFD overflow"))?;
    let entries_bytes = count
        .checked_mul(12)
        .ok_or_else(|| invalid("Canon CR2 Exif IFD entry count overflow"))?;
    if entries_start
        .checked_add(entries_bytes)
        .is_none_or(|end| end > source.len())
    {
        return Err(invalid("Canon CR2 Exif IFD entries are truncated"));
    }

    for i in 0..count {
        let entry = entries_start + i * 12;
        let tag = read_u16(source, entry, byte_order)?;
        if tag != u16::from(TiffTag::MakerNote) {
            continue;
        }
        let field_type = read_u16(source, entry + 2, byte_order)?;
        let value_count = read_u32(source, entry + 4, byte_order)?;
        let unit_size = match field_type {
            1 | 2 | 6 | 7 => 1_u64,
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            5 | 10 | 12 => 8,
            _ => return Err(invalid("Canon CR2 MakerNote has unknown TIFF field type")),
        };
        let byte_count = u64::from(value_count) * unit_size;
        if byte_count <= 4 {
            return Err(invalid("Canon CR2 MakerNote offset is inline"));
        }
        let offset = read_u32(source, entry + 8, byte_order)?;
        if offset == 0 || usize::try_from(offset).is_ok_and(|o| o >= source.len()) {
            return Err(invalid("Canon CR2 MakerNote offset is out of bounds"));
        }
        let mn = fornax_tiff::parse_ifd_at(source, u64::from(offset), byte_order, 0)
            .map_err(|error| invalid(format!("parsing Canon CR2 MakerNote failed: {error}")))?;
        return Ok(Some(mn));
    }
    Ok(None)
}

fn resolve_geometry(
    slices_value: Option<&Value>,
    sensor_info: Option<&[u32]>,
    ljpeg_width: usize,
    ljpeg_height: usize,
    total_samples: usize,
) -> Result<(usize, usize, Option<Cr2Slices>), DecodeError> {
    if let Some(value) = slices_value {
        let vals = unsigned_vec_value(value)?;
        let [count, regular_width, last_width]: [u32; 3] = vals
            .try_into()
            .map_err(|_| invalid("Canon CR2 slices tag 0xc640 must have three values"))?;
        let count = usize::try_from(count).map_err(|_| invalid("CR2 slice count exceeds usize"))?;
        if count > 0 {
            let regular_width = usize::try_from(regular_width)
                .map_err(|_| invalid("CR2 regular slice width exceeds usize"))?;
            let last_width = usize::try_from(last_width)
                .map_err(|_| invalid("CR2 last slice width exceeds usize"))?;
            if regular_width == 0 || last_width == 0 {
                return Err(invalid("Canon CR2 slice widths must not be zero"));
            }
            let slice_total_width = count
                .checked_mul(regular_width)
                .and_then(|value| value.checked_add(last_width))
                .ok_or_else(|| invalid("Canon CR2 slice width overflow"))?;
            let (width, height) = if slice_total_width == ljpeg_width {
                (ljpeg_width, ljpeg_height)
            } else if slice_total_width.checked_mul(2) == Some(ljpeg_width) {
                (
                    slice_total_width,
                    ljpeg_height
                        .checked_mul(2)
                        .ok_or_else(|| invalid("Canon CR2 double-line height overflow"))?,
                )
            } else if total_samples.is_multiple_of(slice_total_width) {
                (slice_total_width, total_samples / slice_total_width)
            } else {
                return Err(invalid(
                    "Canon CR2 slice widths do not match LJPEG sample count",
                ));
            };
            return Ok((
                width,
                height,
                Some(Cr2Slices {
                    count,
                    regular_width,
                    last_width,
                }),
            ));
        }
    }

    if let Some(info) = sensor_info
        && info.len() >= 3
    {
        let sensor_w = usize::try_from(info[1]).unwrap_or(0);
        let sensor_h = usize::try_from(info[2]).unwrap_or(0);
        if sensor_w > 0
            && sensor_h > 0
            && sensor_w.checked_mul(2) == Some(ljpeg_width)
            && ljpeg_height.checked_mul(2) == Some(sensor_h)
        {
            return Ok((sensor_w, sensor_h, None));
        }
    }

    Ok((ljpeg_width, ljpeg_height, None))
}

fn parse_active_area(
    sensor_info: Option<&[u32]>,
    raw_width: usize,
    raw_height: usize,
) -> Result<Rect, DecodeError> {
    let raw_w = u32::try_from(raw_width).map_err(|_| invalid("Canon CR2 width exceeds u32"))?;
    let raw_h = u32::try_from(raw_height).map_err(|_| invalid("Canon CR2 height exceeds u32"))?;
    let Some(info) = sensor_info else {
        return Ok(Rect {
            x: 0,
            y: 0,
            width: raw_w,
            height: raw_h,
        });
    };
    if info.len() < 9 {
        return Ok(Rect {
            x: 0,
            y: 0,
            width: raw_w,
            height: raw_h,
        });
    }
    let left = info[5];
    let top = info[6];
    let right = info[7];
    let bottom = info[8];
    if left > right || top > bottom {
        return Err(invalid("Canon CR2 SensorInfo crop borders are inverted"));
    }
    let right_excl = right
        .checked_add(1)
        .ok_or_else(|| invalid("Canon CR2 SensorInfo right border overflow"))?;
    let bottom_excl = bottom
        .checked_add(1)
        .ok_or_else(|| invalid("Canon CR2 SensorInfo bottom border overflow"))?;
    if right_excl > raw_w || bottom_excl > raw_h {
        return Err(invalid(format!(
            "Canon CR2 SensorInfo active area ({left}, {top}, {right_excl}, {bottom_excl}) \
             exceeds {raw_w}x{raw_h}"
        )));
    }
    Ok(Rect {
        x: left,
        y: top,
        width: right_excl - left,
        height: bottom_excl - top,
    })
}

fn parse_legacy_wb(makernote: Option<&Directory>) -> Result<Option<LegacyWb>, DecodeError> {
    let Some(mn) = makernote else {
        return Ok(None);
    };
    if let Some(value) = mn.get(&MAKER_POWERSHOT_WB_TAG) {
        let words = unsigned_vec_value(value)?;
        if words.len() >= 5 && words[2] > 0 && words[3] > 0 && words[4] > 0 {
            return Ok(Some(LegacyWb {
                tag: MAKER_POWERSHOT_WB_TAG.0,
                gains: [words[3], words[2], words[4]],
            }));
        }
    }
    if let Some(value) = mn.get(&MAKER_WB_TABLE_TAG) {
        let words = unsigned_vec_value(value)?;
        if words.len() >= 3 && words[0] > 0 && words[1] > 0 && words[2] > 0 {
            return Ok(Some(LegacyWb {
                tag: MAKER_WB_TABLE_TAG.0,
                gains: [words[0], words[1], words[2]],
            }));
        }
    }
    Ok(None)
}

fn map_ljpeg_header_error(detail: String) -> DecodeError {
    if detail.contains("restart intervals are unsupported")
        || detail.contains("DQT")
        || detail.contains("sampling")
        || detail.contains("predictor")
    {
        DecodeError::Unsupported(detail.into())
    } else {
        DecodeError::InvalidInput(detail.into())
    }
}

fn unsigned_scalar_opt(value: Option<&Value>) -> Result<Option<u32>, DecodeError> {
    value.map(unsigned_scalar).transpose()
}

fn unsigned_scalar(value: &Value) -> Result<u32, DecodeError> {
    value
        .clone()
        .into_u64_vec()
        .map_err(|_| invalid("Canon CR2 tag is not an unsigned integer"))?
        .into_iter()
        .next()
        .ok_or_else(|| invalid("Canon CR2 integer tag is empty"))
        .and_then(|v| u32::try_from(v).map_err(|_| invalid("Canon CR2 tag value exceeds u32")))
}

fn unsigned_vec_value(value: &Value) -> Result<Vec<u32>, DecodeError> {
    value
        .clone()
        .into_u64_vec()
        .map_err(|_| invalid("Canon CR2 tag is not an integer array"))?
        .into_iter()
        .map(|v| u32::try_from(v).map_err(|_| invalid("Canon CR2 tag value exceeds u32")))
        .collect()
}

fn read_u16(bytes: &[u8], offset: usize, byte_order: ByteOrder) -> Result<u16, DecodeError> {
    let pair: [u8; 2] = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| invalid("Canon CR2 u16 read is out of bounds"))?
        .try_into()
        .map_err(|_| invalid("Canon CR2 u16 read is out of bounds"))?;
    Ok(match byte_order {
        ByteOrder::Little => u16::from_le_bytes(pair),
        ByteOrder::Big => u16::from_be_bytes(pair),
    })
}

fn read_u32(bytes: &[u8], offset: usize, byte_order: ByteOrder) -> Result<u32, DecodeError> {
    let quad: [u8; 4] = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| invalid("Canon CR2 u32 read is out of bounds"))?
        .try_into()
        .map_err(|_| invalid("Canon CR2 u32 read is out of bounds"))?;
    Ok(match byte_order {
        ByteOrder::Little => u32::from_le_bytes(quad),
        ByteOrder::Big => u32::from_be_bytes(quad),
    })
}
