//! DNG container and sample decoding.

mod opcodes;
mod process_metadata;
mod transforms;

use std::path::Path;

use fornax_codec::{ByteOrder, DecodeCompression, ICodecDecode, Predictor, SampleFormat};
use fornax_tiff::constants::{PhotometricInterpretation, TiffTag};
use fornax_tiff::raster::{RasterRequest, TiffCompressionError, resolve_tiff_compression};
use fornax_tiff::value::{
    ValueAccessError, unsigned_scalar, unsigned_vec_lookup as tiff_unsigned_vec,
};
use fornax_tiff::{Directory, DirectoryLookup, ParsedTiff, Tag, TiffSource};
pub use process_metadata::process_metadata_from_dng_metadata;

use crate::dng::constants::{DngCompressionMethod, DngPhotometricInterpretation};
use crate::dng::metadata::{DngTag, IDecoderDng};
use crate::dng::sample_buffer::into_raw_mosaic;
use crate::error::DecodeError;
use crate::metadata::{EncodingMetadata, EncodingSampleFormat, ProcessMetadata};
use crate::protocol::IDecoder;
use crate::{CroppedMosaic, RawFloat, RawMosaic, crop_and_cast};

#[derive(Clone, Debug)]
pub struct DngImage {
    parsed: ParsedTiff,
    raw_ifd: usize,
}

struct DngDirectory<'a> {
    root: &'a Directory,
    raw: &'a Directory,
}

impl<'a> DngDirectory<'a> {
    const fn new(root: &'a Directory, raw: &'a Directory) -> Self { Self { root, raw } }

    fn merged(&self) -> Directory {
        let mut directory = self.root.clone();
        directory.extend(self.raw.clone());
        directory
    }
}

impl DirectoryLookup for DngDirectory<'_> {
    fn get(&self, tag: &Tag) -> Option<&fornax_tiff::Value> {
        self.raw.get(tag).or_else(|| self.root.get(tag))
    }

    fn contains_key(&self, tag: &Tag) -> bool {
        self.raw.contains_key(tag) || self.root.contains_key(tag)
    }
}

impl DngImage {
    pub fn parse(source: &[u8]) -> Result<Self, DecodeError> {
        Self::parse_source(TiffSource::from_vec(source.to_vec()))
    }

    pub fn parse_source(source: TiffSource) -> Result<Self, DecodeError> {
        let parsed = fornax_tiff::parse_source(source)
            .map_err(|error| DecodeError::InvalidInput(error.to_string().into()))?;
        let raw_ifd = select_raw_ifd(&parsed)?;
        Ok(Self { parsed, raw_ifd })
    }
    pub fn raw_mosaic(&self) -> Result<RawMosaic, DecodeError> {
        let metadata = self.dng_directory()?;
        let pixels = transforms::apply(decode_samples(&self.parsed.source, &metadata)?, &metadata)?;
        validate_dimensions(&pixels, &metadata)?;
        Ok(pixels)
    }
    pub fn cropped_mosaic<T>(&self) -> Result<CroppedMosaic<T>, DecodeError>
    where
        T: RawFloat,
    {
        let pixels = self.raw_mosaic()?;
        let metadata = self.dng_directory()?;
        let (width, height) = pixels.dimensions();
        let process_metadata = process_metadata::from_lookup(width, height, &metadata)?;
        let active_area = process_metadata.active_area;
        match pixels {
            RawMosaic::U8(image) => crop_and_cast(image, active_area),
            RawMosaic::U16(image) => crop_and_cast(image, active_area),
            RawMosaic::U32(image) => crop_and_cast(image, active_area),
            RawMosaic::F32(image) => crop_and_cast(image, active_area),
        }
    }

    pub fn dng_metadata(&self) -> Result<Directory, DecodeError> {
        Ok(self.dng_directory()?.merged())
    }

    fn dng_directory(&self) -> Result<DngDirectory<'_>, DecodeError> {
        if !self
            .parsed
            .root()
            .contains_key(&Tag(u16::from(DngTag::DngVersion)))
        {
            return Err(unsupported_variant(
                "TIFF container does not declare a DNGVersion",
            ));
        }
        let raw_metadata = self
            .parsed
            .directories
            .get(self.raw_ifd)
            .ok_or_else(|| corrupt("selected raw IFD is missing"))?;
        Ok(DngDirectory::new(self.parsed.root(), raw_metadata))
    }

    pub fn process_metadata(&self) -> Result<ProcessMetadata, DecodeError> {
        let metadata = self.dng_directory()?;
        let width = required_u32(&metadata, TiffTag::ImageWidth)?;
        let height = required_u32(&metadata, TiffTag::ImageLength)?;
        process_metadata::from_lookup(width, height, &metadata)
    }

    /// Return source compression and storage metadata from the selected raw
    /// IFD.
    pub fn encoding_metadata(&self) -> EncodingMetadata {
        self.dng_directory().map_or_else(
            |_| EncodingMetadata::unknown(),
            |metadata| encoding_metadata_from_lookup(&metadata),
        )
    }
}

impl IDecoder for DngImage {
    fn decode(input: &Path) -> Result<Self, DecodeError> {
        let source = TiffSource::from_path(input).map_err(|error| {
            DecodeError::Other(format!("opening {} failed: {error}", input.display()).into())
        })?;
        Self::parse_source(source)
    }

    fn raw_mosaic(&self) -> Result<RawMosaic, DecodeError> { Self::raw_mosaic(self) }

    fn cropped_mosaic<T>(&self) -> Result<CroppedMosaic<T>, DecodeError>
    where
        T: RawFloat,
    {
        Self::cropped_mosaic(self)
    }

    fn process_metadata(&self) -> Result<ProcessMetadata, DecodeError> {
        Self::process_metadata(self)
    }

    fn encoding_metadata(&self) -> EncodingMetadata { Self::encoding_metadata(self) }
}

impl IDecoderDng for DngImage {
    fn dng_metadata(&self) -> Result<Directory, DecodeError> { Self::dng_metadata(self) }
}

fn select_raw_ifd(parsed: &ParsedTiff) -> Result<usize, DecodeError> {
    let mut best = None;
    for (index, directory) in parsed
        .directories
        .iter()
        .enumerate()
        .filter(|(_, directory)| is_raw_ifd(directory))
    {
        let area = raw_area(directory);
        if best.is_none_or(|(_, best_area)| area > best_area) {
            best = Some((index, area));
        }
    }
    best.map(|(index, _)| index)
        .ok_or_else(|| unsupported_variant("no full-resolution CFA image IFD was found"))
}

fn is_raw_ifd(directory: &fornax_tiff::Directory) -> bool {
    let photometric =
        unsigned_scalar(directory.get(&Tag::from(TiffTag::PhotometricInterpretation)))
            .and_then(|value| u16::try_from(value).ok());
    let reduced_resolution = unsigned_scalar(directory.get(&Tag::from(TiffTag::NewSubfileType)))
        .is_some_and(|value| value & 1 != 0);
    !reduced_resolution && photometric.is_some_and(is_raw_photometric)
}

fn is_raw_photometric(id: u16) -> bool {
    matches!(
        PhotometricInterpretation::from(id),
        PhotometricInterpretation::Cfa
    ) || matches!(
        DngPhotometricInterpretation::from(id),
        DngPhotometricInterpretation::LinearRaw
    )
}

fn raw_area(directory: &fornax_tiff::Directory) -> u64 {
    let width = unsigned_scalar(directory.get(&Tag::from(TiffTag::ImageWidth))).unwrap_or(0);
    let height = unsigned_scalar(directory.get(&Tag::from(TiffTag::ImageLength))).unwrap_or(0);
    width.saturating_mul(height)
}

fn validate_dimensions<D>(pixels: &RawMosaic, metadata: &D) -> Result<(), DecodeError>
where
    D: DirectoryLookup + ?Sized,
{
    let width = required_u32(metadata, TiffTag::ImageWidth)?;
    let height = required_u32(metadata, TiffTag::ImageLength)?;
    let (actual_width, actual_height) = pixels.dimensions();
    if (width, height) != (actual_width, actual_height) {
        return Err(corrupt(format!(
            "DNG metadata dimensions are {width}x{height}, mosaic dimensions are \
             {actual_width}x{actual_height}"
        )));
    }
    Ok(())
}

fn decode_plan<'a, D>(source: &'a [u8], metadata: &D) -> Result<RasterRequest<'a>, DecodeError>
where
    D: DirectoryLookup + ?Sized,
{
    let width = required_u32(metadata, TiffTag::ImageWidth)?;
    let height = required_u32(metadata, TiffTag::ImageLength)?;
    if width == 0 || height == 0 {
        return Err(corrupt("DNG image dimensions must not be zero"));
    }
    let compression = resolve_dng_compression(required_u16(metadata, TiffTag::Compression)?)?;
    let samples_per_pixel =
        unsigned_scalar(metadata.get(&Tag::from(TiffTag::SamplesPerPixel))).unwrap_or(1);
    if samples_per_pixel != 1 {
        return Err(unsupported_variant(format!(
            "only one raw sample per pixel is supported, found {samples_per_pixel}"
        )));
    }
    let bits_per_sample = required_u16(metadata, TiffTag::BitsPerSample)?;
    let sample_format = match sample_format(metadata) {
        1 => SampleFormat::Integer,
        3 => SampleFormat::Float,
        value => {
            return Err(corrupt(format!("invalid DNG sample format {value}")));
        }
    };
    let predictor = match compression {
        DecodeCompression::Deflate => {
            match unsigned_scalar(metadata.get(&Tag::from(TiffTag::Predictor))).unwrap_or(1) {
                1 => Predictor::None,
                2 => Predictor::HorizontalInteger,
                3 => Predictor::FloatingPoint { byte_stride: 1 },
                34_894 => Predictor::FloatingPoint { byte_stride: 2 },
                34_895 => Predictor::FloatingPoint { byte_stride: 4 },
                value => {
                    return Err(corrupt(format!("DNG predictor {value} is unsupported")));
                }
            }
        }
        #[cfg(feature = "zstd")]
        DecodeCompression::Zstd => {
            match unsigned_scalar(metadata.get(&Tag::from(TiffTag::Predictor))).unwrap_or(1) {
                1 => Predictor::None,
                2 => Predictor::HorizontalInteger,
                3 => Predictor::FloatingPoint { byte_stride: 1 },
                34_894 => Predictor::FloatingPoint { byte_stride: 2 },
                34_895 => Predictor::FloatingPoint { byte_stride: 4 },
                value => {
                    return Err(corrupt(format!("DNG predictor {value} is unsupported")));
                }
            }
        }
        _ => Predictor::None,
    };
    RasterRequest::new_with_lookup(
        source,
        metadata,
        compression,
        bits_per_sample,
        sample_format,
        byte_order(source),
        predictor,
    )
    .map_err(|error| corrupt(error.to_string()))
}

fn resolve_dng_compression(id: u16) -> Result<DecodeCompression, DecodeError> {
    match DngCompressionMethod::from(id) {
        DngCompressionMethod::LossyJpeg => Ok(DecodeCompression::LossyJpeg),
        DngCompressionMethod::JpegXl => Ok(DecodeCompression::JpegXl),
        DngCompressionMethod::Unknown(_) => {
            resolve_tiff_compression(id).map_err(|error| match error {
                TiffCompressionError::UnknownCompression(_) => {
                    corrupt(format!("invalid DNG compression {id}"))
                }
                TiffCompressionError::FeatureDisabled { .. }
                | TiffCompressionError::UnsupportedCompression { .. } => {
                    unsupported_variant(error.to_string())
                }
            })
        }
    }
}

fn decode_samples<D>(source: &[u8], metadata: &D) -> Result<RawMosaic, DecodeError>
where
    D: DirectoryLookup + ?Sized,
{
    let plan = decode_plan(source, metadata)?;
    let samples = plan
        .compression()
        .decode(&plan.codec_request())
        .map_err(codec_decode_error)?;
    into_raw_mosaic(samples)
}

fn codec_decode_error(error: fornax_codec::CodecError) -> DecodeError {
    match error {
        fornax_codec::CodecError::InvalidInput(detail) => DecodeError::InvalidInput(detail),
        fornax_codec::CodecError::Unsupported(detail) => DecodeError::Unsupported(detail),
        other => DecodeError::Other(other.to_string().into()),
    }
}

fn sample_format<D>(metadata: &D) -> u64
where
    D: DirectoryLookup + ?Sized,
{
    unsigned_scalar(metadata.get(&Tag::from(TiffTag::SampleFormat))).unwrap_or(1)
}

fn encoding_metadata_from_lookup<D>(metadata: &D) -> EncodingMetadata
where
    D: DirectoryLookup + ?Sized,
{
    let compression_id = optional_u16(metadata, TiffTag::Compression);
    let storage = if metadata.contains_key(&Tag::from(TiffTag::TileOffsets)) {
        "tiles"
    } else if metadata.contains_key(&Tag::from(TiffTag::StripOffsets)) {
        "strips"
    } else {
        "unknown"
    };
    let sample_format = match unsigned_scalar(metadata.get(&Tag::from(TiffTag::SampleFormat))) {
        None | Some(1) => Some(EncodingSampleFormat::Integer),
        Some(3) => Some(EncodingSampleFormat::Float),
        Some(_) => None,
    };
    EncodingMetadata {
        compression_id: compression_id.map(u32::from),
        compression_name: compression_id.map_or("unknown", compression_name),
        lossless: compression_id.is_some_and(compression_lossless),
        storage,
        bits_per_sample: optional_u16(metadata, TiffTag::BitsPerSample),
        sample_format,
        predictor: optional_u16(metadata, TiffTag::Predictor).or(Some(1)),
        rows_per_strip: optional_u32(metadata, TiffTag::RowsPerStrip),
        tile_width: (storage == "tiles")
            .then(|| optional_u32(metadata, TiffTag::TileWidth))
            .flatten(),
        tile_height: (storage == "tiles")
            .then(|| optional_u32(metadata, TiffTag::TileLength))
            .flatten(),
    }
}

const fn compression_name(id: u16) -> &'static str {
    match id {
        1 => "uncompressed",
        5 => "lzw",
        7 => "lossless-jpeg",
        8 | 32_946 => "deflate",
        32_773 => "packbits",
        34_892 => "lossy-jpeg",
        34_925 => "lzma2",
        50_000 => "zstandard",
        50_001 => "webp",
        50_002 | 52_546 => "jpeg-xl",
        _ => "unknown",
    }
}

const fn compression_lossless(id: u16) -> bool {
    matches!(id, 1 | 5 | 7 | 8 | 32_773 | 32_946 | 34_925 | 50_000)
}

fn byte_order(source: &[u8]) -> ByteOrder {
    match source.get(..2) {
        Some(b"II") => ByteOrder::Little,
        _ => ByteOrder::Big,
    }
}

fn required_u16<D, T>(metadata: &D, tag: T) -> Result<u16, DecodeError>
where
    D: DirectoryLookup + ?Sized,
    T: Into<Tag>,
{
    let tag = tag.into();
    let value = unsigned_scalar(metadata.get(&tag))
        .ok_or_else(|| corrupt(format!("{tag} is missing or invalid")))?;
    u16::try_from(value).map_err(|_| corrupt(format!("{tag} is out of range")))
}

fn optional_u16<D>(metadata: &D, tag: TiffTag) -> Option<u16>
where
    D: DirectoryLookup + ?Sized,
{
    let value = unsigned_scalar(metadata.get(&Tag::from(tag)))?;
    u16::try_from(value).ok()
}

fn optional_u32<D>(metadata: &D, tag: TiffTag) -> Option<u32>
where
    D: DirectoryLookup + ?Sized,
{
    let value = unsigned_scalar(metadata.get(&Tag::from(tag)))?;
    u32::try_from(value).ok()
}

fn required_u32<D, T>(metadata: &D, tag: T) -> Result<u32, DecodeError>
where
    D: DirectoryLookup + ?Sized,
    T: Into<Tag>,
{
    let tag = tag.into();
    let value = unsigned_scalar(metadata.get(&tag))
        .ok_or_else(|| corrupt(format!("{tag} is missing or invalid")))?;
    u32::try_from(value).map_err(|_| corrupt(format!("{tag} is out of range")))
}

fn unsigned_vec<D, T>(metadata: &D, tag: T) -> Result<Vec<usize>, DecodeError>
where
    D: DirectoryLookup + ?Sized,
    T: Into<Tag>,
{
    let tag = tag.into();
    tiff_unsigned_vec(metadata, tag).map_err(|error| match error {
        ValueAccessError::Missing => corrupt(format!("{tag} is missing")),
        ValueAccessError::InvalidType => corrupt(format!("{tag} has an invalid value type")),
        ValueAccessError::Overflow => corrupt(format!(
            "{tag} contains a value too large for this platform"
        )),
        other => corrupt(format!("{tag}: {other}")),
    })
}

fn unsupported_variant(detail: impl Into<Box<str>>) -> DecodeError {
    DecodeError::Unsupported(detail.into())
}

fn corrupt(detail: impl Into<Box<str>>) -> DecodeError { DecodeError::InvalidInput(detail.into()) }

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use fornax_core::MonoImage;
    use fornax_tiff::constants::{CompressionMethod, TiffTag};
    use fornax_tiff::writer::TiffWriter;
    use fornax_tiff::{Tag, Value};

    use super::*;
    use crate::RawMosaic;
    use crate::dng::constants::DngCompressionMethod;

    #[test]
    fn dng_compression_methods_preserve_known_and_unknown_identifiers() {
        assert_eq!(
            DngCompressionMethod::from(34_892),
            DngCompressionMethod::LossyJpeg
        );
        assert_eq!(u16::from(DngCompressionMethod::from(34_892)), 34_892);
        assert_eq!(
            DngCompressionMethod::from(12_345),
            DngCompressionMethod::Unknown(12_345)
        );
        assert_eq!(u16::from(DngCompressionMethod::from(12_345)), 12_345);
    }

    #[test]
    fn raw_ifd_detection_accepts_tiff_ep_cfa_and_dng_linear_raw() {
        for photometric in [32_803, 34_892] {
            let mut metadata = Directory::default();
            metadata.insert(Tag::from(TiffTag::NewSubfileType), Value::Unsigned(0));
            metadata.insert(
                Tag::from(TiffTag::PhotometricInterpretation),
                Value::Short(photometric),
            );

            assert!(super::is_raw_ifd(&metadata), "photometric {photometric}");
        }
    }

    #[test]
    fn equal_sized_raw_ifds_keep_the_first_directory() {
        let raw_directory = || {
            let mut directory = Directory::default();
            directory.insert(Tag::from(TiffTag::ImageWidth), Value::Unsigned(100));
            directory.insert(Tag::from(TiffTag::ImageLength), Value::Unsigned(50));
            directory.insert(
                Tag::from(TiffTag::PhotometricInterpretation),
                Value::Short(32_803),
            );
            directory
        };
        let parsed = ParsedTiff {
            directories: vec![
                Directory::default(),
                raw_directory(),
                Directory::default(),
                raw_directory(),
            ],
            source: TiffSource::from_vec(Vec::new()),
        };

        assert_eq!(select_raw_ifd(&parsed).unwrap(), 1);
    }

    #[test]
    fn metadata_overlay_prefers_raw_and_matches_the_merged_directory() {
        let mut root = Directory::default();
        root.insert(TiffTag::ImageWidth.into(), Value::Unsigned(10));
        root.insert(TiffTag::Make.into(), Value::Ascii("Root".into()));
        let mut raw = Directory::default();
        raw.insert(TiffTag::ImageWidth.into(), Value::Unsigned(20));
        raw.insert(TiffTag::ImageLength.into(), Value::Unsigned(4));
        let overlay = DngDirectory::new(&root, &raw);
        let mut merged = root.clone();
        merged.extend(raw.clone());

        assert_eq!(
            overlay.get(&TiffTag::ImageWidth.into()),
            Some(&Value::Unsigned(20))
        );
        for tag in root.keys().chain(raw.keys()) {
            assert_eq!(overlay.get(tag), merged.get(tag), "{tag}");
        }
    }

    #[test]
    fn dng_raster_request_preserves_tile_predictor_and_chunks() {
        let source = b"MMxxxxxxxx";
        let mut metadata = metadata(
            4,
            2,
            12,
            8,
            [
                (TiffTag::TileWidth.into(), Value::Unsigned(4)),
                (TiffTag::TileLength.into(), Value::Unsigned(1)),
                (TiffTag::Predictor.into(), Value::Short(2)),
                (TiffTag::SampleFormat.into(), Value::Short(1)),
            ],
        );
        metadata.insert(
            Tag::from(TiffTag::TileOffsets),
            Value::List(vec![Value::Unsigned(2), Value::Unsigned(6)]),
        );
        metadata.insert(
            Tag::from(TiffTag::TileByteCounts),
            Value::List(vec![Value::Unsigned(4), Value::Unsigned(2)]),
        );
        metadata.insert(
            Tag::from(TiffTag::Compression),
            Value::Short(u16::from(CompressionMethod::Deflate)),
        );

        let request = super::decode_plan(source, &metadata).unwrap();

        assert_eq!(
            request.compression(),
            fornax_codec::DecodeCompression::Deflate
        );
        assert_eq!(
            (request.layout().width(), request.layout().height()),
            (4, 2)
        );
        assert_eq!(
            (
                request.layout().chunk_width(),
                request.layout().chunk_height()
            ),
            (4, 1)
        );
        assert_eq!(request.bits_per_sample(), 12);
        assert_eq!(request.sample_format(), fornax_codec::SampleFormat::Integer);
        assert_eq!(request.byte_order(), fornax_codec::ByteOrder::Big);
        assert_eq!(
            request.predictor(),
            fornax_codec::Predictor::HorizontalInteger
        );
        assert_eq!(
            request.layout().chunks(),
            vec![
                fornax_codec::Chunk {
                    offset: 2,
                    byte_count: 4,
                },
                fornax_codec::Chunk {
                    offset: 6,
                    byte_count: 2,
                },
            ]
        );
    }

    #[test]
    fn dng_compression_resolution_prefers_dng_ids_and_falls_back_to_tiff() {
        for (id, expected) in [
            (1, fornax_codec::DecodeCompression::Uncompressed),
            (7, fornax_codec::DecodeCompression::LosslessJpeg),
            (8, fornax_codec::DecodeCompression::Deflate),
            (32_946, fornax_codec::DecodeCompression::Deflate),
            (34_892, fornax_codec::DecodeCompression::LossyJpeg),
            #[cfg(feature = "zstd")]
            (50_000, fornax_codec::DecodeCompression::Zstd),
            (50_002, fornax_codec::DecodeCompression::JpegXl),
            (52_546, fornax_codec::DecodeCompression::JpegXl),
        ] {
            assert_eq!(
                super::resolve_dng_compression(id).unwrap(),
                expected,
                "compression {id}"
            );
        }
    }

    #[test]
    fn unknown_dng_compression_remains_invalid_input() {
        let error = super::resolve_dng_compression(12_345).unwrap_err();

        assert!(matches!(error, crate::error::DecodeError::InvalidInput(_)));
        assert!(error.to_string().contains("invalid DNG compression 12345"));
    }

    #[cfg(not(feature = "zstd"))]
    #[test]
    fn known_dng_compression_with_disabled_codec_is_unsupported() {
        let error = super::resolve_dng_compression(50_000).unwrap_err();

        assert!(matches!(error, crate::error::DecodeError::Unsupported(_)));
        assert!(error.to_string().contains("zstd"));
    }

    #[cfg(feature = "zstd")]
    #[test]
    fn zstd_metadata_maps_to_level_free_decode_compression() {
        let source = b"MM";
        let mut metadata = metadata(
            1,
            1,
            8,
            1,
            [
                (TiffTag::TileWidth.into(), Value::Unsigned(1)),
                (TiffTag::TileLength.into(), Value::Unsigned(1)),
            ],
        );
        metadata.insert(
            Tag::from(TiffTag::Compression),
            Value::Short(u16::from(CompressionMethod::Zstd)),
        );

        let plan = super::decode_plan(source, &metadata).unwrap();

        assert_eq!(plan.compression(), fornax_codec::DecodeCompression::Zstd);
    }

    #[test]
    fn legacy_jpeg_xl_metadata_maps_to_jpeg_xl_decode_compression() {
        let source = b"MM";
        let mut metadata = metadata(
            1,
            1,
            8,
            1,
            [
                (TiffTag::TileWidth.into(), Value::Unsigned(1)),
                (TiffTag::TileLength.into(), Value::Unsigned(1)),
            ],
        );
        metadata.insert(Tag::from(TiffTag::Compression), Value::Short(50_002));

        let plan = super::decode_plan(source, &metadata).unwrap();

        assert_eq!(plan.compression(), fornax_codec::DecodeCompression::JpegXl);
    }

    #[test]
    fn dng_metadata_rejects_mismatched_chunk_offsets_and_byte_counts() {
        let source = b"MMxxxxxxxx";
        let mut metadata = metadata(
            4,
            2,
            12,
            8,
            [
                (TiffTag::TileWidth.into(), Value::Unsigned(4)),
                (TiffTag::TileLength.into(), Value::Unsigned(1)),
            ],
        );
        metadata.insert(
            Tag::from(TiffTag::TileOffsets),
            Value::List(vec![Value::Unsigned(2), Value::Unsigned(6)]),
        );
        metadata.insert(Tag::from(TiffTag::TileByteCounts), Value::Unsigned(4));

        let error = super::decode_plan(source, &metadata).unwrap_err();

        assert!(matches!(error, crate::error::DecodeError::InvalidInput(_)));
    }

    use crate::dng::metadata::{Directory, DngTag};
    use crate::dng::writer::{DngWriter, DngWriterCompression};

    #[test]
    fn process_metadata_does_not_decode_invalid_pixel_payload() {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = TiffWriter::new(&mut cursor).unwrap();
            let data_offset = writer.write_data(b"invalid lossless JPEG").unwrap();
            let data_offset =
                u32::try_from(data_offset).expect("the synthetic TIFF fits classic offsets");
            let byte_count =
                u32::try_from(b"invalid lossless JPEG".len()).expect("the tile size fits u32");
            writer
                .finish([
                    (
                        Tag(50_706),
                        Value::List(vec![
                            Value::Byte(1),
                            Value::Byte(7),
                            Value::Byte(1),
                            Value::Byte(0),
                        ]),
                    ),
                    (Tag(254), Value::Unsigned(0)),
                    (Tag(256), Value::Unsigned(4)),
                    (Tag(257), Value::Unsigned(4)),
                    (Tag(258), Value::Short(16)),
                    (Tag(259), Value::Short(7)),
                    (Tag(262), Value::Short(32_803)),
                    (Tag(277), Value::Short(1)),
                    (Tag(284), Value::Short(1)),
                    (Tag(322), Value::Unsigned(4)),
                    (Tag(323), Value::Unsigned(4)),
                    (Tag(324), Value::Unsigned(data_offset)),
                    (Tag(325), Value::Unsigned(byte_count)),
                    (
                        Tag(50_829),
                        Value::List(vec![
                            Value::Unsigned(0),
                            Value::Unsigned(0),
                            Value::Unsigned(4),
                            Value::Unsigned(4),
                        ]),
                    ),
                    (
                        Tag(50_719),
                        Value::List(vec![Value::Unsigned(0), Value::Unsigned(0)]),
                    ),
                    (
                        Tag(50_720),
                        Value::List(vec![Value::Unsigned(4), Value::Unsigned(4)]),
                    ),
                    (
                        Tag(50_713),
                        Value::List(vec![Value::Short(2), Value::Short(2)]),
                    ),
                    (
                        Tag(50_714),
                        Value::List(vec![
                            Value::Short(0),
                            Value::Short(0),
                            Value::Short(0),
                            Value::Short(0),
                        ]),
                    ),
                    (Tag(50_717), Value::Unsigned(1)),
                    (
                        Tag(33_421),
                        Value::List(vec![Value::Short(2), Value::Short(2)]),
                    ),
                    (
                        Tag(33_422),
                        Value::List(vec![
                            Value::Byte(0),
                            Value::Byte(1),
                            Value::Byte(1),
                            Value::Byte(2),
                        ]),
                    ),
                    (Tag(50_711), Value::Short(1)),
                ])
                .unwrap();
        };

        let parsed = DngImage::parse(cursor.get_ref()).expect("the synthetic TIFF should parse");
        let metadata = parsed
            .process_metadata()
            .expect("metadata access must not depend on the pixel payload");
        assert_eq!(metadata.active_area.width, 4);
        assert_eq!(metadata.active_area.height, 4);
    }

    #[test]
    fn lossless_writer_round_trips_u16_samples() {
        let samples = vec![0, 65_535, 30_000, 32_768, 1, 2, 40_000, 12_345];
        let mosaic = RawMosaic::U16(MonoImage::from_raw(4, 2, samples.clone()).unwrap());
        let metadata = writable_metadata(4, 2);
        let mut output = Cursor::new(Vec::new());
        DngWriter::new(DngWriterCompression::Lossless)
            .write_dng_with(&mut output, mosaic, &metadata)
            .unwrap();

        let parsed = DngImage::parse(output.get_ref()).unwrap();
        let decoded = parsed.raw_mosaic().unwrap();
        let RawMosaic::U16(image) = decoded else {
            panic!("written 16-bit samples must decode as u16");
        };
        assert_eq!(image.as_raw().as_slice(), samples.as_slice());
    }

    #[cfg(feature = "zstd")]
    #[test]
    fn zstd_writer_round_trips_u16_samples() {
        let samples = vec![0, 65_535, 30_000, 32_768, 1, 2, 40_000, 12_345];
        let mosaic = RawMosaic::U16(MonoImage::from_raw(4, 2, samples.clone()).unwrap());
        let mut output = Cursor::new(Vec::new());
        DngWriter::new(DngWriterCompression::Zstd { level: 3 })
            .write_dng_with(&mut output, mosaic, &writable_metadata(4, 2))
            .unwrap();

        let parsed = DngImage::parse(output.get_ref()).unwrap();
        let RawMosaic::U16(image) = parsed.raw_mosaic().unwrap() else {
            panic!("zstd samples must decode as u16");
        };
        assert_eq!(image.as_raw().as_slice(), samples.as_slice());
    }

    #[cfg(feature = "zstd")]
    #[test]
    fn zstd_writer_round_trips_u8_u32_and_f32_samples() {
        use fornax_core::MonoImage;

        let u8_samples = vec![0, 1, 2, 255];
        let u32_samples = vec![0, 70_000, 4_000_000_000, 12];
        let f32_samples = vec![-1.5_f32, 0.25, 100.0, f32::from_bits(0x7fc0_1234)];
        for (mosaic, expected) in [
            (
                RawMosaic::U8(MonoImage::from_raw(4, 1, u8_samples).unwrap()),
                "u8",
            ),
            (
                RawMosaic::U32(MonoImage::from_raw(4, 1, u32_samples).unwrap()),
                "u32",
            ),
            (
                RawMosaic::F32(MonoImage::from_raw(4, 1, f32_samples).unwrap()),
                "f32",
            ),
        ] {
            let mut output = Cursor::new(Vec::new());
            DngWriter::new(DngWriterCompression::Zstd { level: 3 })
                .write_dng_with(&mut output, mosaic.clone(), &writable_metadata(4, 1))
                .unwrap();
            let parsed = DngImage::parse(output.get_ref()).unwrap();
            match (mosaic, parsed.raw_mosaic().unwrap()) {
                (RawMosaic::U8(expected), RawMosaic::U8(decoded)) => {
                    assert_eq!(decoded, expected, "{expected:?}");
                }
                (RawMosaic::U32(expected), RawMosaic::U32(decoded)) => {
                    assert_eq!(decoded, expected, "{expected:?}");
                }
                (RawMosaic::F32(expected), RawMosaic::F32(decoded)) => {
                    assert_eq!(
                        decoded
                            .as_raw()
                            .iter()
                            .map(|value| value.to_bits())
                            .collect::<Vec<_>>(),
                        expected
                            .as_raw()
                            .iter()
                            .map(|value| value.to_bits())
                            .collect::<Vec<_>>(),
                        "{expected:?}"
                    );
                }
                (_, decoded) => panic!("{expected} decoded as an unexpected type: {decoded:?}"),
            }
        }
    }

    #[test]
    fn lossless_writer_round_trips_u8_samples() {
        let samples = vec![0, 255, 128, 1, 254, 64, 200, 7];
        let mosaic = RawMosaic::U8(MonoImage::from_raw(4, 2, samples.clone()).unwrap());
        let metadata = writable_metadata(4, 2);
        let mut output = Cursor::new(Vec::new());
        DngWriter::new(DngWriterCompression::Lossless)
            .write_dng_with(&mut output, mosaic, &metadata)
            .unwrap();

        let parsed = DngImage::parse(output.get_ref()).unwrap();
        let decoded = parsed.raw_mosaic().unwrap();
        let RawMosaic::U8(image) = decoded else {
            panic!("written 8-bit samples must decode as u8");
        };
        assert_eq!(image.as_raw().as_slice(), samples.as_slice());
    }

    #[test]
    fn lossless_writer_omits_consumed_raw_transforms() {
        let samples = vec![100, 200, 300, 400];
        let mosaic = RawMosaic::U16(MonoImage::from_raw(4, 1, samples.clone()).unwrap());
        let mut metadata = writable_metadata(4, 1);
        metadata.insert(
            DngTag::LinearizationTable.into(),
            Value::List(vec![
                Value::Short(100),
                Value::Short(200),
                Value::Short(300),
                Value::Short(400),
            ]),
        );
        metadata.insert(Tag::from(DngTag::Unknown(50_975)), Value::Short(2));
        metadata.insert(Tag::from(DngTag::Unknown(50_976)), Value::Short(2));

        let mut output = Cursor::new(Vec::new());
        DngWriter::new(DngWriterCompression::Lossless)
            .write_dng_with(&mut output, mosaic, &metadata)
            .unwrap();
        let parsed = DngImage::parse(output.get_ref()).unwrap();
        let generated = parsed.dng_metadata().unwrap();
        assert!(!generated.contains_key(&Tag::from(DngTag::LinearizationTable)));
        assert!(!generated.contains_key(&Tag::from(DngTag::Unknown(50_975))));
        assert!(!generated.contains_key(&Tag::from(DngTag::Unknown(50_976))));
        let RawMosaic::U16(image) = parsed.raw_mosaic().unwrap() else {
            panic!("written samples must remain u16");
        };
        assert_eq!(image.as_raw().as_slice(), samples.as_slice());
    }

    #[test]
    fn lossless_writer_round_trips_wide_integer_and_float_samples() {
        let integers = vec![1_u32, 70_000, 4_000_000_000];
        let integer_mosaic = RawMosaic::U32(MonoImage::from_raw(3, 1, integers.clone()).unwrap());
        let mut integer_output = Cursor::new(Vec::new());
        DngWriter::new(DngWriterCompression::Lossless)
            .write_dng_with(
                &mut integer_output,
                integer_mosaic,
                &writable_metadata(3, 1),
            )
            .unwrap();
        let integer_parsed = DngImage::parse(integer_output.get_ref()).unwrap();
        let RawMosaic::U32(decoded_integers) = integer_parsed.raw_mosaic().unwrap() else {
            panic!("wide integers must remain u32");
        };
        assert_eq!(decoded_integers.as_raw().as_slice(), integers.as_slice());

        let floats = vec![-1.5_f32, 0.25, f32::from_bits(0x7fc0_1234)];
        let float_mosaic = RawMosaic::F32(MonoImage::from_raw(3, 1, floats.clone()).unwrap());
        let mut float_output = Cursor::new(Vec::new());
        DngWriter::new(DngWriterCompression::Lossless)
            .write_dng_with(&mut float_output, float_mosaic, &writable_metadata(3, 1))
            .unwrap();
        let float_parsed = DngImage::parse(float_output.get_ref()).unwrap();
        let RawMosaic::F32(decoded_floats) = float_parsed.raw_mosaic().unwrap() else {
            panic!("floating-point samples must remain f32");
        };
        assert_eq!(
            decoded_floats
                .as_raw()
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>(),
            floats
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn writer_does_not_duplicate_structural_tiff_tags_from_metadata() {
        let mosaic =
            RawMosaic::U32(MonoImage::from_raw(3, 1, vec![1_u32, 70_000, 4_000_000_000]).unwrap());
        let mut metadata = writable_metadata(3, 1);
        metadata.insert(TiffTag::SampleFormat.into(), Value::Short(1));
        metadata.insert(TiffTag::Predictor.into(), Value::Short(3));
        let mut output = Cursor::new(Vec::new());

        DngWriter::new(DngWriterCompression::Lossless)
            .write_dng_with(&mut output, mosaic, &metadata)
            .unwrap();

        assert_eq!(ifd_tag_count(output.get_ref(), TiffTag::SampleFormat), 1);
        assert_eq!(ifd_tag_count(output.get_ref(), TiffTag::Predictor), 1);
    }

    #[test]
    fn linearization_table_replaces_stored_values() {
        let pixels = RawMosaic::U16(MonoImage::from_raw(4, 1, vec![0, 1, 2, 3]).unwrap());
        let mut metadata = Directory::default();
        metadata.insert(Tag::from(TiffTag::BitsPerSample), Value::Short(2));
        metadata.insert(
            DngTag::LinearizationTable.into(),
            Value::List(vec![
                Value::Short(100),
                Value::Short(200),
                Value::Short(300),
                Value::Short(400),
            ]),
        );
        let transformed = super::transforms::apply(pixels, &metadata).unwrap();
        let RawMosaic::U16(image) = transformed else {
            panic!("linearization output must be u16");
        };
        assert_eq!(image.as_raw().as_slice(), &[75, 150, 316, 397]);
    }

    #[test]
    fn row_and_column_interleave_restore_two_by_two_storage() {
        let pixels = RawMosaic::U16(
            MonoImage::from_raw(
                4,
                4,
                vec![1, 3, 2, 4, 9, 11, 10, 12, 5, 7, 6, 8, 13, 15, 14, 16],
            )
            .unwrap(),
        );
        let mut metadata = Directory::default();
        metadata.insert(Tag::from(DngTag::Unknown(50_975)), Value::Short(2));
        metadata.insert(Tag::from(DngTag::Unknown(50_976)), Value::Short(2));
        let transformed = super::transforms::apply(pixels, &metadata).unwrap();
        let RawMosaic::U16(image) = transformed else {
            panic!("interleave output must remain u16");
        };
        assert_eq!(
            image.as_raw().as_slice(),
            &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );
    }

    #[test]
    fn transforms_route_full_size_outputs_through_the_shared_allocator() {
        let source = include_str!("transforms.rs");
        assert!(source.contains("fornax_large_alloc::zeroed_samples"));
        assert!(!source.contains("zeroed_samples::<f32>(width * height)"));
        assert!(source.contains("let mut scratch = zeroed_samples::<f32>(expected)"));
        assert!(source.contains("let mut output = zeroed_samples::<T>(expected)"));
        assert!(source.contains("let mut mapped = zeroed_samples::<u16>"));
    }

    #[test]
    fn opcode_list_one_maps_stored_sample_values() {
        let pixels = RawMosaic::U16(MonoImage::from_raw(4, 1, vec![0, 1, 2, 3]).unwrap());
        let mut metadata = Directory::default();
        metadata.insert(
            DngTag::Unknown(51_008).into(),
            Value::List(
                map_table_opcode_list(&[10, 20, 30, 40])
                    .into_iter()
                    .map(Value::Byte)
                    .collect(),
            ),
        );
        let transformed = super::transforms::apply(pixels, &metadata).unwrap();
        let RawMosaic::U16(image) = transformed else {
            panic!("opcode output must remain u16");
        };
        assert_eq!(image.as_raw().as_slice(), &[10, 20, 30, 40]);
    }

    #[test]
    fn opcode_lists_two_and_three_are_ignored_for_raw_mosaic_decode() {
        for tag in [51_009_u16, 51_010] {
            let pixels = RawMosaic::U16(MonoImage::from_raw(1, 1, vec![1]).unwrap());
            let mut metadata = Directory::default();
            metadata.insert(
                Tag::from(DngTag::Unknown(tag)),
                Value::List(vec![Value::Byte(0)]),
            );
            assert!(metadata.contains_key(&Tag::from(DngTag::Unknown(tag))));

            let transformed = super::transforms::apply(pixels, &metadata).unwrap();

            let RawMosaic::U16(image) = transformed else {
                panic!("opcode output must remain u16");
            };
            assert_eq!(image.as_raw().as_slice(), &[1]);
        }
    }

    fn metadata(
        width: u32,
        height: u32,
        bits: u16,
        byte_count: u32,
        extra: impl IntoIterator<Item = (Tag, Value)>,
    ) -> Directory {
        let mut metadata = Directory::default();
        metadata.insert(Tag::from(TiffTag::ImageWidth), Value::Unsigned(width));
        metadata.insert(Tag::from(TiffTag::ImageLength), Value::Unsigned(height));
        metadata.insert(Tag::from(TiffTag::BitsPerSample), Value::Short(bits));
        metadata.insert(Tag::from(TiffTag::Compression), Value::Short(1));
        metadata.insert(Tag::from(TiffTag::SamplesPerPixel), Value::Short(1));
        metadata.insert(
            Tag::from(TiffTag::PhotometricInterpretation),
            Value::Short(32_803),
        );
        metadata.insert(Tag::from(TiffTag::TileLength), Value::Unsigned(height));
        metadata.insert(Tag::from(TiffTag::TileOffsets), Value::Unsigned(0));
        metadata.insert(
            Tag::from(TiffTag::TileByteCounts),
            Value::Unsigned(byte_count),
        );
        for (tag, value) in extra {
            metadata.insert(tag, value);
        }
        metadata
    }

    fn directory_with_strips(width: u32, height: u32, bits: u16, byte_count: u32) -> Directory {
        let mut metadata = Directory::default();
        metadata.insert(Tag::from(TiffTag::ImageWidth), Value::Unsigned(width));
        metadata.insert(Tag::from(TiffTag::ImageLength), Value::Unsigned(height));
        metadata.insert(Tag::from(TiffTag::BitsPerSample), Value::Short(bits));
        metadata.insert(Tag::from(TiffTag::Compression), Value::Short(1));
        metadata.insert(Tag::from(TiffTag::SamplesPerPixel), Value::Short(1));
        metadata.insert(
            Tag::from(TiffTag::PhotometricInterpretation),
            Value::Short(32_803),
        );
        metadata.insert(Tag::from(TiffTag::RowsPerStrip), Value::Unsigned(8));
        metadata.insert(Tag::from(TiffTag::StripOffsets), Value::Unsigned(0));
        metadata.insert(
            Tag::from(TiffTag::StripByteCounts),
            Value::Unsigned(byte_count),
        );
        metadata
    }

    fn writable_metadata(width: u32, height: u32) -> Directory {
        let mut metadata = Directory::default();
        metadata.insert(
            DngTag::ActiveArea.into(),
            Value::List(vec![
                Value::Unsigned(0),
                Value::Unsigned(0),
                Value::Unsigned(height),
                Value::Unsigned(width),
            ]),
        );
        metadata.insert(
            DngTag::DefaultCropOrigin.into(),
            Value::List(vec![Value::Unsigned(0), Value::Unsigned(0)]),
        );
        metadata.insert(
            DngTag::DefaultCropSize.into(),
            Value::List(vec![Value::Unsigned(width), Value::Unsigned(height)]),
        );
        metadata.insert(
            DngTag::BlackLevelRepeatDim.into(),
            Value::List(vec![Value::Short(2), Value::Short(2)]),
        );
        metadata.insert(
            DngTag::BlackLevel.into(),
            Value::List(vec![
                Value::Short(0),
                Value::Short(0),
                Value::Short(0),
                Value::Short(0),
            ]),
        );
        metadata.insert(Tag::from(DngTag::WhiteLevel), Value::Unsigned(65_535));
        metadata.insert(
            TiffTag::CfaRepeatPatternDim.into(),
            Value::List(vec![Value::Short(2), Value::Short(2)]),
        );
        metadata.insert(
            TiffTag::CfaPattern.into(),
            Value::List(vec![
                Value::Byte(0),
                Value::Byte(1),
                Value::Byte(1),
                Value::Byte(2),
            ]),
        );
        metadata.insert(
            DngTag::CfaPlaneColor.into(),
            Value::List(vec![Value::Byte(0), Value::Byte(1), Value::Byte(2)]),
        );
        metadata.insert(Tag::from(DngTag::CfaLayout), Value::Short(1));
        metadata
    }

    fn map_table_opcode_list(table: &[u16]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for value in [1_u32, 7, 1, 0, 44] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        for value in [0_u32, 0, 1, u32::try_from(table.len()).unwrap(), 0, 1, 1, 1] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        bytes.extend_from_slice(&u32::try_from(table.len()).unwrap().to_be_bytes());
        for value in table {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        bytes
    }

    #[test]
    fn encoding_metadata_preserves_tiled_source_layout() {
        let metadata = metadata(
            496,
            512,
            14,
            1024,
            [
                (Tag::from(TiffTag::Compression), Value::Short(7)),
                (Tag::from(TiffTag::Predictor), Value::Short(1)),
                (Tag::from(TiffTag::RowsPerStrip), Value::Unsigned(171)),
                (Tag::from(TiffTag::TileWidth), Value::Unsigned(256)),
            ],
        );

        let encoding = encoding_metadata_from_lookup(&metadata);

        assert_eq!(encoding.compression_id, Some(7));
        assert_eq!(encoding.compression_name, "lossless-jpeg");
        assert!(encoding.lossless);
        assert_eq!(encoding.storage, "tiles");
        assert_eq!(encoding.bits_per_sample, Some(14));
        assert_eq!(
            encoding.sample_format,
            Some(crate::EncodingSampleFormat::Integer)
        );
        assert_eq!(encoding.predictor, Some(1));
        assert_eq!(encoding.rows_per_strip, Some(171));
        assert_eq!(encoding.tile_width, Some(256));
        assert_eq!(encoding.tile_height, Some(512));
    }

    #[test]
    fn encoding_metadata_preserves_strip_and_float_details() {
        let mut metadata = directory_with_strips(32, 16, 32, 128);
        metadata.insert(Tag::from(TiffTag::Compression), Value::Short(8));
        metadata.insert(Tag::from(TiffTag::BitsPerSample), Value::Short(32));
        metadata.insert(Tag::from(TiffTag::SampleFormat), Value::Short(3));
        metadata.insert(Tag::from(TiffTag::Predictor), Value::Short(34_895));

        let encoding = encoding_metadata_from_lookup(&metadata);

        assert_eq!(encoding.compression_id, Some(8));
        assert_eq!(encoding.compression_name, "deflate");
        assert!(encoding.lossless);
        assert_eq!(encoding.storage, "strips");
        assert_eq!(encoding.bits_per_sample, Some(32));
        assert_eq!(
            encoding.sample_format,
            Some(crate::EncodingSampleFormat::Float)
        );
        assert_eq!(encoding.predictor, Some(34_895));
        assert_eq!(encoding.rows_per_strip, Some(8));
        assert_eq!(encoding.tile_width, None);
        assert_eq!(encoding.tile_height, None);
    }

    #[test]
    fn encoding_metadata_marks_known_dng_lossy_and_ambiguous_codecs() {
        let mut metadata = directory_with_strips(32, 16, 14, 128);
        metadata.insert(Tag::from(TiffTag::Compression), Value::Short(34_892));
        assert!(!encoding_metadata_from_lookup(&metadata).lossless);

        metadata.insert(Tag::from(TiffTag::Compression), Value::Short(52_546));
        assert!(!encoding_metadata_from_lookup(&metadata).lossless);
    }

    fn ifd_tag_count(source: &[u8], tag: TiffTag) -> usize {
        assert_eq!(&source[..2], b"II");
        let offset = usize::try_from(u32::from_le_bytes(source[4..8].try_into().unwrap())).unwrap();
        let count = usize::from(u16::from_le_bytes(
            source[offset..offset + 2].try_into().unwrap(),
        ));
        (0..count)
            .filter(|index| {
                let entry = offset + 2 + index * 12;
                u16::from_le_bytes(source[entry..entry + 2].try_into().unwrap()) == u16::from(tag)
            })
            .count()
    }
}
