//! Canon CR2 container parsing and lossless JPEG raw decoding.

mod codec;
mod container;
mod metadata;
mod profiles;

#[cfg(test)]
#[path = "codec_contract_tests.rs"]
mod codec_contract_tests;
#[cfg(test)]
mod tests;

use std::path::Path;

use codec::CanonCr2Codec;
use fornax_codec::{
    ByteOrder, Chunk, DecodeRequest, ICodecDecode, Predictor, SampleBuffer, SampleFormat,
};
use fornax_tiff::{Directory, TiffSource};

use crate::decoder::canon::color_data::ColorDataStatus;
use crate::decoder::canon::cr2::metadata::MappedMetadata;
use crate::decoder::canon::invalid;
use crate::dng::metadata::IDecoderDng;
use crate::error::DecodeError;
use crate::metadata::{EncodingMetadata, EncodingSampleFormat, ProcessMetadata};
use crate::protocol::IDecoder;
use crate::{CroppedMosaic, MonoImage, RawFloat, RawMosaic, crop_and_cast};

/// A parsed Canon CR2 image.
///
/// The decoder retains the full-resolution Bayer mosaic and DNG-compatible
/// metadata. Subsampled `sRAW`/`mRAW` and non-CR2 containers are rejected.
///
/// # Examples
///
/// ```no_run
/// use fornax_raw::decoder::canon::Cr2Image;
///
/// let bytes = std::fs::read("photo.CR2")?;
/// let decoder = Cr2Image::parse(&bytes)?;
/// assert!(decoder.raw_mosaic()?.dimensions().0 > 0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Cr2Image {
    source: TiffSource,
    layout: container::RawLayout,
    mapped: MappedMetadata,
    color_data: ColorDataStatus,
    has_legacy_wb: bool,
}

impl Cr2Image {
    /// Parses a Canon CR2 TIFF container from memory.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError::InvalidInput`] for malformed headers, IFDs, or
    /// geometry and [`DecodeError::Unsupported`] for `sRAW`/`mRAW`, CRW/CIFF,
    /// lossy JPEG, or unsupported compression layouts.
    pub fn parse(source: &[u8]) -> Result<Self, DecodeError> {
        Self::parse_source(TiffSource::from_vec(source.to_vec()))
    }

    /// Parses a Canon CR2 TIFF container from owned or memory-mapped storage.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError::InvalidInput`] or [`DecodeError::Unsupported`]
    /// when the container or raw stream is invalid or outside the lossless
    /// Bayer CR2 scope.
    pub fn parse_source(source: TiffSource) -> Result<Self, DecodeError> {
        let parsed = container::parse(source)?;
        let mapped = metadata::map(&parsed)?;
        Ok(Self {
            source: parsed.parsed.source,
            layout: parsed.layout,
            mapped,
            color_data: parsed.color_data,
            has_legacy_wb: parsed.legacy_wb.is_some(),
        })
    }

    /// Decodes the full-resolution storage-native CFA mosaic.
    ///
    /// # Errors
    ///
    /// Returns an error when the lossless JPEG payload or slice layout is
    /// malformed or unsupported.
    pub fn raw_mosaic(&self) -> Result<RawMosaic, DecodeError> {
        let chunks = [Chunk {
            offset: self.layout.offset,
            byte_count: self.layout.byte_count,
        }];
        let request = DecodeRequest {
            source: &self.source,
            width: self.layout.width,
            height: self.layout.height,
            chunk_width: self.layout.width,
            chunk_height: self.layout.height,
            chunks: &chunks,
            bits_per_sample: u16::from(self.layout.precision),
            sample_format: SampleFormat::Integer,
            byte_order: ByteOrder::Big,
            predictor: Predictor::None,
        };
        let codec = CanonCr2Codec {
            slices: self.layout.slices,
            ljpeg_width: self.layout.ljpeg_width,
            ljpeg_height: self.layout.ljpeg_height,
        };
        let SampleBuffer::U16(image) = codec.decode(&request).map_err(|error| match error {
            fornax_codec::CodecError::Unsupported(message) => DecodeError::Unsupported(message),
            fornax_codec::CodecError::InvalidInput(message) => DecodeError::InvalidInput(message),
            other => DecodeError::Other(other.to_string().into()),
        })?
        else {
            return Err(invalid("Canon CR2 returned non-u16 samples"));
        };
        MonoImage::from_raw(
            u32::try_from(self.layout.width).map_err(|_| invalid("Canon CR2 width exceeds u32"))?,
            u32::try_from(self.layout.height)
                .map_err(|_| invalid("Canon CR2 height exceeds u32"))?,
            image.into_raw(),
        )
        .map(RawMosaic::U16)
        .ok_or_else(|| invalid("Canon CR2 decoded dimensions are invalid"))
    }

    /// Crops the active CFA area and converts samples to `T`.
    ///
    /// # Errors
    ///
    /// Returns an error when decoding, metadata validation, cropping, or the
    /// sample conversion fails.
    pub fn cropped_mosaic<T>(&self) -> Result<CroppedMosaic<T>, DecodeError>
    where
        T: RawFloat,
    {
        let pixels = self.raw_mosaic()?;
        let metadata = self.process_metadata()?;
        match pixels {
            RawMosaic::U8(image) => crop_and_cast(image, metadata.active_area),
            RawMosaic::U16(image) => crop_and_cast(image, metadata.active_area),
            RawMosaic::U32(image) => crop_and_cast(image, metadata.active_area),
            RawMosaic::F32(image) => crop_and_cast(image, metadata.active_area),
        }
    }

    /// Returns the DNG-compatible metadata directory.
    pub fn dng_metadata(&self) -> Result<Directory, DecodeError> {
        Ok(self.mapped.directory.clone())
    }

    /// Returns source encoding metadata for the selected CR2 raw strip.
    pub const fn encoding_metadata(&self) -> EncodingMetadata {
        EncodingMetadata {
            compression_id: Some(self.layout.compression as u32),
            compression_name: if self.layout.slices.is_some() {
                "canon-cr2-sliced-ljpeg"
            } else {
                "canon-cr2-ljpeg"
            },
            lossless: true,
            storage: "strips",
            bits_per_sample: Some(self.layout.precision as u16),
            sample_format: Some(EncodingSampleFormat::Integer),
            predictor: Some(self.layout.predictor as u16),
            rows_per_strip: None,
            tile_width: None,
            tile_height: None,
        }
    }

    /// Returns normalized process metadata.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError::Unsupported`] for unknown `ColorData` versions or
    /// non-2x2 Bayer layouts, and [`DecodeError::InvalidInput`] /
    /// [`DecodeError::Backend`] for invalid geometry or levels.
    pub fn process_metadata(&self) -> Result<ProcessMetadata, DecodeError> {
        if let ColorDataStatus::Unknown(version) = self.color_data
            && !self.has_legacy_wb
        {
            return Err(DecodeError::Unsupported(
                format!("Canon CR2 ColorData version {version} is unsupported").into(),
            ));
        }
        let mut process = crate::dng::dng_decoder::process_metadata_from_dng_metadata(
            u32::try_from(self.layout.width).map_err(|_| invalid("Canon CR2 width exceeds u32"))?,
            u32::try_from(self.layout.height)
                .map_err(|_| invalid("Canon CR2 height exceeds u32"))?,
            &self.mapped.directory,
        )?;
        process.wb_source = self.mapped.wb_source;
        process.black_source = self.mapped.black_source;
        Ok(process)
    }
}

impl IDecoder for Cr2Image {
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

impl IDecoderDng for Cr2Image {
    fn dng_metadata(&self) -> Result<Directory, DecodeError> { Self::dng_metadata(self) }
}
