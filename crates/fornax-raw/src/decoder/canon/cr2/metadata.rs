use fornax_tiff::constants::{PhotometricInterpretation, TiffTag};
use fornax_tiff::{Directory, Tag, Value};

use crate::decoder::canon::color_data::ColorDataStatus;
use crate::decoder::canon::cr2::container::ParsedCr2;
use crate::decoder::canon::cr2::profiles;
use crate::decoder::canon::invalid;
use crate::decoder::canon::metadata::shifted_pattern;
use crate::dng::DngTag;
use crate::error::DecodeError;
use crate::metadata::MetadataSource;

const MAKER_ALLOWLIST: &[u16] = &[
    0x0001, 0x000c, 0x0010, 0x001e, 0x0028, 0x0095, 0x0096, 0x00b4, 0x00e0, 0x4001,
];

#[derive(Clone, Debug)]
pub struct MappedMetadata {
    pub directory: Directory,
    pub wb_source: MetadataSource,
    pub black_source: MetadataSource,
}

pub fn map(parsed: &ParsedCr2) -> Result<MappedMetadata, DecodeError> {
    let mut directory = Directory::default();
    copy_safe_tags(parsed.parsed.root(), &mut directory);
    if let Some(exif) = &parsed.exif_ifd {
        copy_safe_tags(exif, &mut directory);
    }
    if let Some(mn) = &parsed.makernote {
        for &tag in MAKER_ALLOWLIST {
            if let Some(value) = mn.get(&Tag(tag)) {
                directory.insert(Tag(tag), value.clone());
            }
        }
    }

    let model = match directory.get(&Tag::from(TiffTag::Model)) {
        Some(Value::Ascii(model)) => Some(model.clone()),
        _ => None,
    };
    let profile = profiles::profile_for_model(model.as_deref());

    let width =
        u32::try_from(parsed.layout.width).map_err(|_| invalid("Canon CR2 width exceeds u32"))?;
    let height =
        u32::try_from(parsed.layout.height).map_err(|_| invalid("Canon CR2 height exceeds u32"))?;
    let active = parsed.active_area;

    directory.insert(
        Tag::from(DngTag::DngVersion),
        Value::List(vec![
            Value::Byte(1),
            Value::Byte(4),
            Value::Byte(0),
            Value::Byte(0),
        ]),
    );
    directory.insert(
        Tag::from(DngTag::DngBackwardVersion),
        Value::List(vec![
            Value::Byte(1),
            Value::Byte(4),
            Value::Byte(0),
            Value::Byte(0),
        ]),
    );
    directory.insert(Tag::from(TiffTag::ImageWidth), Value::Unsigned(width));
    directory.insert(Tag::from(TiffTag::ImageLength), Value::Unsigned(height));
    directory.insert(
        Tag::from(TiffTag::BitsPerSample),
        Value::Short(u16::from(parsed.layout.precision)),
    );
    directory.insert(Tag::from(TiffTag::SamplesPerPixel), Value::Short(1));
    directory.insert(Tag::from(TiffTag::SampleFormat), Value::Short(1));
    directory.insert(
        Tag::from(TiffTag::PhotometricInterpretation),
        Value::Short(u16::from(PhotometricInterpretation::Cfa)),
    );
    directory.insert(
        Tag::from(TiffTag::CfaRepeatPatternDim),
        Value::List(vec![Value::Short(2), Value::Short(2)]),
    );
    directory.insert(
        Tag::from(DngTag::CfaPlaneColor),
        Value::List(vec![Value::Byte(0), Value::Byte(1), Value::Byte(2)]),
    );
    directory.insert(Tag::from(DngTag::CfaLayout), Value::Short(1));
    let pattern = shifted_pattern(profile.cfa, active.x, active.y);
    directory.insert(
        Tag::from(TiffTag::CfaPattern),
        Value::List(pattern.into_iter().map(Value::Byte).collect()),
    );
    directory.insert(
        Tag::from(DngTag::ActiveArea),
        Value::List(vec![
            Value::Unsigned(active.y),
            Value::Unsigned(active.x),
            Value::Unsigned(active.y + active.height),
            Value::Unsigned(active.x + active.width),
        ]),
    );
    directory.insert(
        Tag::from(DngTag::DefaultCropOrigin),
        Value::List(vec![Value::Unsigned(0), Value::Unsigned(0)]),
    );
    directory.insert(
        Tag::from(DngTag::DefaultCropSize),
        Value::List(vec![
            Value::Unsigned(active.width),
            Value::Unsigned(active.height),
        ]),
    );

    if !directory.contains_key(&Tag::from(DngTag::UniqueCameraModel))
        && let Some(model) = model
    {
        let trimmed = model.trim();
        let unique = if trimmed
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("Canon"))
        {
            trimmed.to_owned()
        } else {
            format!("Canon {trimmed}")
        };
        directory.insert(Tag::from(DngTag::UniqueCameraModel), Value::Ascii(unique));
    }

    let white_level = match &parsed.color_data {
        ColorDataStatus::Parsed(cd) if cd.specular_white_level != 0 => {
            u32::from(cd.specular_white_level)
        }
        _ => profile
            .fallback_white_level
            .unwrap_or_else(|| (1_u32 << parsed.layout.precision) - 1),
    };
    directory.insert(Tag::from(DngTag::WhiteLevel), Value::Unsigned(white_level));

    let black_source = match &parsed.color_data {
        ColorDataStatus::Parsed(cd)
            if !profile.invalid_black_level
                && cd
                    .black_level
                    .is_some_and(|bl| bl.into_iter().all(|v| u32::from(v) < white_level)) =>
        {
            let bl = cd.black_level.expect("checked above");
            directory.insert(
                Tag::from(DngTag::BlackLevelRepeatDim),
                Value::List(vec![Value::Short(2), Value::Short(2)]),
            );
            directory.insert(
                Tag::from(DngTag::BlackLevel),
                Value::List(bl.into_iter().map(Value::Short).collect()),
            );
            MetadataSource::Tag {
                tag: 0x4001,
                version: Some(cd.version as u16),
            }
        }
        _ => {
            let black = profile.fallback_black_level.unwrap_or(0);
            directory.insert(
                Tag::from(DngTag::BlackLevelRepeatDim),
                Value::List(vec![Value::Short(1), Value::Short(1)]),
            );
            directory.insert(
                Tag::from(DngTag::BlackLevel),
                Value::List(vec![Value::Short(black)]),
            );
            MetadataSource::Default
        }
    };

    let wb_source = match &parsed.color_data {
        ColorDataStatus::Parsed(cd) => {
            let green = u32::midpoint(
                u32::from(cd.white_balance[1]),
                u32::from(cd.white_balance[2]),
            );
            if green == 0 {
                return Err(invalid("Canon CR2 ColorData has zero green balance"));
            }
            let neutral = [
                cd.white_balance[0],
                u16::try_from(green).unwrap_or(u16::MAX),
                cd.white_balance[3],
            ];
            let denominator = u32::from(neutral[1]).max(1);
            directory.insert(
                Tag::from(DngTag::AsShotNeutral),
                Value::List(
                    neutral
                        .into_iter()
                        .map(|value| Value::Rational(u32::from(value), denominator))
                        .collect(),
                ),
            );
            MetadataSource::Tag {
                tag: 0x4001,
                version: Some(cd.version as u16),
            }
        }
        _ if parsed.legacy_wb.is_some() => {
            let wb = parsed.legacy_wb.expect("checked above");
            let denominator = wb.gains[1].max(1);
            directory.insert(
                Tag::from(DngTag::AsShotNeutral),
                Value::List(
                    wb.gains
                        .into_iter()
                        .map(|value| Value::Rational(value, denominator))
                        .collect(),
                ),
            );
            MetadataSource::Tag {
                tag: wb.tag,
                version: None,
            }
        }
        _ => MetadataSource::Default,
    };

    Ok(MappedMetadata {
        directory,
        wb_source,
        black_source,
    })
}

fn copy_safe_tags(source: &Directory, target: &mut Directory) {
    for (&tag, value) in source {
        let code = tag.0;
        let skip = code == u16::from(TiffTag::ImageWidth)
            || code == u16::from(TiffTag::ImageLength)
            || code == u16::from(TiffTag::BitsPerSample)
            || code == u16::from(TiffTag::Compression)
            || code == u16::from(TiffTag::PhotometricInterpretation)
            || code == u16::from(TiffTag::StripOffsets)
            || code == u16::from(TiffTag::RowsPerStrip)
            || code == u16::from(TiffTag::StripByteCounts)
            || code == u16::from(TiffTag::SamplesPerPixel)
            || code == u16::from(TiffTag::SampleFormat)
            || code == u16::from(TiffTag::SubIfds)
            || code == u16::from(TiffTag::ExifIfdPointer)
            || code == u16::from(TiffTag::MakerNote)
            || code == u16::from(TiffTag::TileWidth)
            || code == u16::from(TiffTag::TileLength)
            || code == u16::from(TiffTag::TileOffsets)
            || code == u16::from(TiffTag::TileByteCounts)
            || code == 0x0201 // JPEGInterchangeFormat
            || code == 0x0202; // JPEGInterchangeFormatLength
        if !skip {
            target.insert(tag, value.clone());
        }
    }
}
