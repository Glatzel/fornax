pub mod canon;
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub mod dnc;
pub mod fujifilm;
pub mod hasselblad;
pub mod nikon;
pub mod panasonic;
pub mod phase_one;
pub mod sony;

use std::path::Path;

use canon::{Cr2Image, Cr3Image};
use fornax_io::ByteSource;
use fujifilm::RafImage;
use hasselblad::HasselbladImage;
use nikon::NefImage;
use panasonic::Rw2Image;
use phase_one::IiqImage;
use sony::ArwImage;

use crate::dng::Directory;
use crate::dng::dng_decoder::DngImage;
use crate::dng::metadata::IDecoderDng;
use crate::error::DecodeError;
use crate::metadata::{EncodingMetadata, ProcessMetadata};
use crate::protocol::IDecoder;
use crate::{CroppedMosaic, RawFloat, RawFormat, RawMosaic};

#[derive(Debug)]
pub enum Decoder {
    Dng(DngImage),
    Cr2(Cr2Image),
    Cr3(Cr3Image),
    Arw(ArwImage),
    Hasselblad(HasselbladImage),
    Iiq(IiqImage),
    Nef(NefImage),
    Raf(RafImage),
    Rw2(Rw2Image),
}

impl Decoder {
    /// Opens and parses a RAW file from `input`, dispatching by file extension
    /// with magic-byte sniffing fallback when the extension is absent or
    /// unrecognized.
    pub fn open(input: impl AsRef<Path>) -> Result<Self, DecodeError> {
        let path = input.as_ref();
        match Self::decode(path) {
            Ok(decoder) => Ok(decoder),
            Err(DecodeError::Unsupported(_)) => {
                let source = open_dng_source(path)?;
                Self::from_sniffed_source(source)
            }
            Err(error) => Err(error),
        }
    }

    /// Parses a RAW image from an in-memory or memory-mapped [`ByteSource`]
    /// using an explicit [`RawFormat`].
    pub fn from_source(source: ByteSource, format: RawFormat) -> Result<Self, DecodeError> {
        match format {
            RawFormat::Dng => Ok(Self::Dng(DngImage::parse_source(source)?)),
            RawFormat::Cr2 => Ok(Self::Cr2(Cr2Image::parse_source(source)?)),
            RawFormat::Cr3 | RawFormat::Crm => Ok(Self::Cr3(Cr3Image::parse(&source)?)),
            RawFormat::Arw | RawFormat::Nrw => Ok(Self::Arw(ArwImage::parse_source(source)?)),
            RawFormat::Nef => Ok(Self::Nef(NefImage::parse_source(source)?)),
            RawFormat::Hasselblad3fr => Ok(Self::Hasselblad(HasselbladImage::parse(&source)?)),
            RawFormat::Iiq => Ok(Self::Iiq(IiqImage::parse(&source)?)),
            RawFormat::Raf => Ok(Self::Raf(RafImage::parse(&source)?)),
            RawFormat::Rw2 => Ok(Self::Rw2(Rw2Image::parse(&source)?)),
        }
    }

    fn from_sniffed_source(source: ByteSource) -> Result<Self, DecodeError> {
        let bytes = source.as_slice();
        if bytes.starts_with(b"FUJIFILMCCD-RAW") {
            return Ok(Self::Raf(RafImage::parse(bytes)?));
        }
        if bytes.len() >= 12 && &bytes[4..12] == b"ftypcrx " {
            return Ok(Self::Cr3(Cr3Image::parse(bytes)?));
        }
        if bytes.starts_with(b"II\x55\x00") {
            return Ok(Self::Rw2(Rw2Image::parse(bytes)?));
        }
        if bytes.starts_with(b"II\x2a\x00") || bytes.starts_with(b"MM\x00\x2a") {
            if let Ok(dng) = DngImage::parse_source(source.clone()) {
                return Ok(Self::Dng(dng));
            }
            if let Ok(cr2) = Cr2Image::parse_source(source.clone()) {
                return Ok(Self::Cr2(cr2));
            }
            if let Ok(nef) = NefImage::parse_source(source.clone()) {
                return Ok(Self::Nef(nef));
            }
            if let Ok(arw) = ArwImage::parse_source(source.clone()) {
                return Ok(Self::Arw(arw));
            }
            if let Ok(hasselblad) = HasselbladImage::parse(bytes) {
                return Ok(Self::Hasselblad(hasselblad));
            }
            if let Ok(iiq) = IiqImage::parse(bytes) {
                return Ok(Self::Iiq(iiq));
            }
        }
        Err(DecodeError::Unsupported(
            "unrecognized RAW container".into(),
        ))
    }

    /// Return the source encoding selected by the parsed decoder.
    pub fn encoding_metadata(&self) -> EncodingMetadata {
        match self {
            Self::Dng(parsed) => parsed.encoding_metadata(),
            Self::Cr2(parsed) => parsed.encoding_metadata(),
            Self::Cr3(parsed) => parsed.encoding_metadata(),
            Self::Arw(parsed) => parsed.encoding_metadata(),
            Self::Hasselblad(parsed) => parsed.encoding_metadata(),
            Self::Iiq(parsed) => parsed.encoding_metadata(),
            Self::Nef(parsed) => parsed.encoding_metadata(),
            Self::Raf(parsed) => parsed.encoding_metadata(),
            Self::Rw2(parsed) => parsed.encoding_metadata(),
        }
    }
}

impl IDecoder for Decoder {
    fn decode(input: &Path) -> Result<Self, DecodeError>
    where
        Self: Sized,
    {
        let extension = input
            .extension()
            .ok_or_else(|| DecodeError::Unsupported("DNG input has no file extension".into()))?;
        let extension = extension
            .to_str()
            .ok_or_else(|| DecodeError::InvalidInput("file extension is not UTF-8".into()))?;

        match RawFormat::try_from(extension) {
            Ok(RawFormat::Dng) => {
                clerk::debug!("Reading DNG: {}", input.display());
                Ok(Self::Dng(DngImage::parse_source(open_dng_source(input)?)?))
            }
            Ok(RawFormat::Cr2) => {
                clerk::debug!("Reading Canon CR2: {}", input.display());
                Ok(Self::Cr2(Cr2Image::decode(input)?))
            }
            Ok(RawFormat::Cr3 | RawFormat::Crm) => {
                clerk::debug!("Reading Canon CR3/CRM: {}", input.display());
                let source = open_dng_source(input)?;
                Ok(Self::Cr3(Cr3Image::parse(&source)?))
            }
            Ok(RawFormat::Arw | RawFormat::Nrw) => {
                clerk::debug!("Reading Sony RAW: {}", input.display());
                Ok(Self::Arw(ArwImage::decode(input)?))
            }
            Ok(RawFormat::Nef) => {
                clerk::debug!("Reading Nikon NEF: {}", input.display());
                Ok(Self::Nef(NefImage::decode(input)?))
            }
            Ok(RawFormat::Hasselblad3fr) => {
                clerk::debug!("Reading Hasselblad 3FR: {}", input.display());
                Ok(Self::Hasselblad(HasselbladImage::decode(input)?))
            }
            Ok(RawFormat::Iiq) => {
                clerk::debug!("Reading Phase One IIQ: {}", input.display());
                Ok(Self::Iiq(IiqImage::decode(input)?))
            }
            Ok(RawFormat::Raf) => {
                clerk::debug!("Reading Fujifilm RAF: {}", input.display());
                Ok(Self::Raf(RafImage::decode(input)?))
            }
            Ok(RawFormat::Rw2) => {
                clerk::debug!("Reading Panasonic RW2: {}", input.display());
                Ok(Self::Rw2(Rw2Image::decode(input)?))
            }
            _ => {
                cfg_select! {
                    any(target_os = "windows", target_os = "macos") => {
                        clerk::info!(
                            "Fallback to use `Adobe DNG Converter` to convert RAW image to DNG: {}",
                            input.display()
                        );
                        let dng_file = dnc::Dnc::convert(input)?;
                        Ok(Self::Dng(DngImage::parse_source(open_dng_source(
                            &dng_file,
                        )?)?))
                    }
                    _ => {
                        clerk::error!("Unsupported RAW format: {}", extension);
                        Err(DecodeError::Unsupported(extension.into()))
                    }
                }
            }
        }
    }

    fn raw_mosaic(&self) -> Result<RawMosaic, DecodeError> {
        match self {
            Self::Dng(parsed) => parsed.raw_mosaic(),
            Self::Cr2(parsed) => parsed.raw_mosaic(),
            Self::Cr3(parsed) => parsed.raw_mosaic(),
            Self::Arw(parsed) => parsed.raw_mosaic(),
            Self::Hasselblad(parsed) => parsed.raw_mosaic(),
            Self::Iiq(parsed) => parsed.raw_mosaic(),
            Self::Nef(parsed) => parsed.raw_mosaic(),
            Self::Raf(parsed) => parsed.raw_mosaic(),
            Self::Rw2(parsed) => parsed.raw_mosaic(),
        }
    }

    fn cropped_mosaic<T>(&self) -> Result<CroppedMosaic<T>, DecodeError>
    where
        T: RawFloat,
    {
        match self {
            Self::Dng(parsed) => parsed.cropped_mosaic(),
            Self::Cr2(parsed) => parsed.cropped_mosaic(),
            Self::Cr3(parsed) => parsed.cropped_mosaic(),
            Self::Arw(parsed) => parsed.cropped_mosaic(),
            Self::Hasselblad(parsed) => parsed.cropped_mosaic(),
            Self::Iiq(parsed) => parsed.cropped_mosaic(),
            Self::Nef(parsed) => parsed.cropped_mosaic(),
            Self::Raf(parsed) => parsed.cropped_mosaic(),
            Self::Rw2(parsed) => parsed.cropped_mosaic(),
        }
    }

    fn process_metadata(&self) -> Result<ProcessMetadata, DecodeError> {
        match self {
            Self::Dng(parsed) => parsed.process_metadata(),
            Self::Cr2(parsed) => parsed.process_metadata(),
            Self::Cr3(parsed) => parsed.process_metadata(),
            Self::Arw(parsed) => parsed.process_metadata(),
            Self::Hasselblad(parsed) => parsed.process_metadata(),
            Self::Iiq(parsed) => parsed.process_metadata(),
            Self::Nef(parsed) => parsed.process_metadata(),
            Self::Raf(parsed) => parsed.process_metadata(),
            Self::Rw2(parsed) => parsed.process_metadata(),
        }
    }

    fn encoding_metadata(&self) -> EncodingMetadata { Self::encoding_metadata(self) }
}

impl IDecoderDng for Decoder {
    fn dng_metadata(&self) -> Result<Directory, DecodeError> {
        match self {
            Self::Dng(parsed) => parsed.dng_metadata(),
            Self::Cr2(parsed) => parsed.dng_metadata(),
            Self::Cr3(parsed) => parsed.dng_metadata(),
            Self::Arw(parsed) => parsed.dng_metadata(),
            Self::Hasselblad(parsed) => parsed.dng_metadata(),
            Self::Iiq(parsed) => parsed.dng_metadata(),
            Self::Nef(parsed) => parsed.dng_metadata(),
            Self::Raf(parsed) => parsed.dng_metadata(),
            Self::Rw2(parsed) => parsed.dng_metadata(),
        }
    }
}

fn open_dng_source(path: &Path) -> Result<ByteSource, DecodeError> {
    ByteSource::from_path(path).map_err(|error| {
        DecodeError::Other(format!("opening {} failed: {error}", path.display()).into())
    })
}
