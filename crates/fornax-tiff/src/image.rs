//! Typed multi-channel and multi-plane TIFF image types.

use std::fs::File;
use std::io::{BufWriter, Seek, Write};
use std::path::Path;

use fornax_codec::{CodecError, SampleBufferError};
use fornax_core::{MonoImage, MultiPlaneImage, RgbImage, RgbaImage, UvImage};
use mischief_api::IDiagnosis;
use rayon::prelude::*;

use crate::raster::{RasterError, TiffCompressionError};
use crate::simd::TiffSimdSample;
use crate::writer::{TiffWriteOptions, TiffWriter};
use crate::{TiffError, TiffSource};

/// A typed image buffer matching one of `fornax-core`'s image layouts.
#[derive(Clone, Debug, PartialEq)]
pub enum TypedTiffImage<T: image::Primitive> {
    /// Single-channel image.
    Mono(MonoImage<T>),
    /// Two-channel image (for example UV or grayscale + alpha).
    Uv(UvImage<T>),
    /// Three-channel RGB image.
    Rgb(RgbImage<T>),
    /// Four-channel RGBA image.
    Rgba(RgbaImage<T>),
    /// Arbitrary-channel planar image (`Vec<MonoImage<T>>`).
    MultiPlane(MultiPlaneImage<T>),
}

impl<T: image::Primitive> TypedTiffImage<T> {
    /// Returns the image width in pixels.
    pub fn width(&self) -> u32 {
        match self {
            Self::Mono(image) => image.width(),
            Self::Uv(image) => image.width(),
            Self::Rgb(image) => image.width(),
            Self::Rgba(image) => image.width(),
            Self::MultiPlane(planes) => planes.first().map_or(0, MonoImage::width),
        }
    }

    /// Returns the image height in pixels.
    pub fn height(&self) -> u32 {
        match self {
            Self::Mono(image) => image.height(),
            Self::Uv(image) => image.height(),
            Self::Rgb(image) => image.height(),
            Self::Rgba(image) => image.height(),
            Self::MultiPlane(planes) => planes.first().map_or(0, MonoImage::height),
        }
    }

    /// Returns the number of channels (samples per pixel).
    pub const fn samples_per_pixel(&self) -> usize {
        match self {
            Self::Mono(_) => 1,
            Self::Uv(_) => 2,
            Self::Rgb(_) => 3,
            Self::Rgba(_) => 4,
            Self::MultiPlane(planes) => planes.len(),
        }
    }
}

impl<T: image::Primitive> From<MonoImage<T>> for TypedTiffImage<T> {
    fn from(image: MonoImage<T>) -> Self { Self::Mono(image) }
}

impl<T: image::Primitive> From<UvImage<T>> for TypedTiffImage<T> {
    fn from(image: UvImage<T>) -> Self { Self::Uv(image) }
}

impl<T: image::Primitive> From<RgbImage<T>> for TypedTiffImage<T> {
    fn from(image: RgbImage<T>) -> Self { Self::Rgb(image) }
}

impl<T: image::Primitive> From<RgbaImage<T>> for TypedTiffImage<T> {
    fn from(image: RgbaImage<T>) -> Self { Self::Rgba(image) }
}

impl<T: image::Primitive> From<MultiPlaneImage<T>> for TypedTiffImage<T> {
    fn from(planes: MultiPlaneImage<T>) -> Self { Self::MultiPlane(planes) }
}

/// Sample-type-erased TIFF image supporting mono, UV, RGB, RGBA, and
/// multi-plane layouts.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum TiffImage {
    /// 8-bit unsigned samples.
    U8(TypedTiffImage<u8>),
    /// 16-bit unsigned samples.
    U16(TypedTiffImage<u16>),
    /// 32-bit unsigned samples.
    U32(TypedTiffImage<u32>),
    /// 32-bit floating-point samples.
    F32(TypedTiffImage<f32>),
    /// 64-bit floating-point samples.
    F64(TypedTiffImage<f64>),
}

impl TiffImage {
    /// Decodes the root directory of an in-memory TIFF container.
    ///
    /// Channel count mapping:
    /// - `1` -> [`TypedTiffImage::Mono`]
    /// - `2` -> [`TypedTiffImage::Uv`]
    /// - `3` -> [`TypedTiffImage::Rgb`]
    /// - `4` -> [`TypedTiffImage::Rgba`]
    /// - `>= 5` -> [`TypedTiffImage::MultiPlane`]
    pub fn from_bytes(source: &[u8]) -> Result<Self, TiffIoError> {
        crate::parse(source)?.decode_image(0)
    }

    /// Decodes the root directory of a TIFF file at `path`.
    pub fn open<P>(path: P) -> Result<Self, TiffIoError>
    where
        P: AsRef<Path>,
    {
        let source = TiffSource::from_path(path.as_ref())?;
        crate::parse_source(source)?.decode_image(0)
    }

    /// Writes this image to a seekable writer using `options`.
    pub fn write_to<W>(&self, writer: W, options: &TiffWriteOptions) -> Result<(), TiffIoError>
    where
        W: Write + Seek,
    {
        TiffWriter::new(writer)?.write_image(self, options)
    }

    /// Writes this image to a file at `path` using `options`.
    pub fn save<P>(&self, path: P, options: &TiffWriteOptions) -> Result<(), TiffIoError>
    where
        P: AsRef<Path>,
    {
        let file = File::create(path.as_ref())?;
        self.write_to(BufWriter::new(file), options)
    }

    /// Returns the image width in pixels.
    pub fn width(&self) -> u32 {
        match self {
            Self::U8(image) => image.width(),
            Self::U16(image) => image.width(),
            Self::U32(image) => image.width(),
            Self::F32(image) => image.width(),
            Self::F64(image) => image.width(),
        }
    }

    /// Returns the image height in pixels.
    pub fn height(&self) -> u32 {
        match self {
            Self::U8(image) => image.height(),
            Self::U16(image) => image.height(),
            Self::U32(image) => image.height(),
            Self::F32(image) => image.height(),
            Self::F64(image) => image.height(),
        }
    }

    /// Returns the number of channels (samples per pixel).
    pub const fn samples_per_pixel(&self) -> usize {
        match self {
            Self::U8(image) => image.samples_per_pixel(),
            Self::U16(image) => image.samples_per_pixel(),
            Self::U32(image) => image.samples_per_pixel(),
            Self::F32(image) => image.samples_per_pixel(),
            Self::F64(image) => image.samples_per_pixel(),
        }
    }
}

macro_rules! impl_from_image_for_tiff_image {
    ($sample:ty, $variant:ident) => {
        impl From<TypedTiffImage<$sample>> for TiffImage {
            fn from(image: TypedTiffImage<$sample>) -> Self { Self::$variant(image) }
        }

        impl From<MonoImage<$sample>> for TiffImage {
            fn from(image: MonoImage<$sample>) -> Self {
                Self::$variant(TypedTiffImage::Mono(image))
            }
        }

        impl From<UvImage<$sample>> for TiffImage {
            fn from(image: UvImage<$sample>) -> Self { Self::$variant(TypedTiffImage::Uv(image)) }
        }

        impl From<RgbImage<$sample>> for TiffImage {
            fn from(image: RgbImage<$sample>) -> Self { Self::$variant(TypedTiffImage::Rgb(image)) }
        }

        impl From<RgbaImage<$sample>> for TiffImage {
            fn from(image: RgbaImage<$sample>) -> Self {
                Self::$variant(TypedTiffImage::Rgba(image))
            }
        }

        impl From<MultiPlaneImage<$sample>> for TiffImage {
            fn from(planes: MultiPlaneImage<$sample>) -> Self {
                Self::$variant(TypedTiffImage::MultiPlane(planes))
            }
        }
    };
}

impl_from_image_for_tiff_image!(u8, U8);
impl_from_image_for_tiff_image!(u16, U16);
impl_from_image_for_tiff_image!(u32, U32);
impl_from_image_for_tiff_image!(f32, F32);
impl_from_image_for_tiff_image!(f64, F64);

/// Failure during high-level TIFF image reading or writing.
#[derive(Debug, IDiagnosis)]
#[diagnosis(display, error)]
#[non_exhaustive]
pub enum TiffIoError {
    /// Low-level TIFF container parsing or writing failure.
    #[diagnosis(transparent)]
    Tiff(#[diagnosis(from)] TiffError),
    /// Raster layout validation failure.
    #[diagnosis(transparent)]
    Raster(#[diagnosis(from)] RasterError),
    /// Compression identifier resolution failure.
    #[diagnosis(transparent)]
    Compression(#[diagnosis(from)] TiffCompressionError),
    /// Codec decode or encode failure.
    #[diagnosis(transparent)]
    Codec(#[diagnosis(from)] CodecError),
    /// File system I/O failure.
    #[diagnosis(transparent(foreign))]
    Io(#[diagnosis(from)] std::io::Error),
    /// Malformed or inconsistent TIFF image metadata.
    Invalid(#[diagnosis(description)] Box<str>),
    /// Recognized TIFF feature outside the supported image IO scope.
    Unsupported(#[diagnosis(description)] Box<str>),
}

impl From<SampleBufferError> for TiffIoError {
    fn from(error: SampleBufferError) -> Self { Self::Codec(error.into()) }
}

pub(crate) fn deinterleave_planes<T>(
    width: u32,
    height: u32,
    samples_per_pixel: usize,
    interleaved: &[T],
) -> Result<MultiPlaneImage<T>, TiffIoError>
where
    T: TiffSimdSample,
{
    let pixel_count = usize::try_from(width)
        .ok()
        .and_then(|w| {
            let h = usize::try_from(height).ok()?;
            w.checked_mul(h)
        })
        .ok_or_else(|| TiffIoError::Invalid("pixel count overflow".into()))?;
    if samples_per_pixel == 0 {
        return Ok(Vec::new());
    }
    const CHUNK_PIXELS: usize = 65_536;
    let planes = match samples_per_pixel {
        1 => vec![interleaved[..pixel_count].to_vec()],
        2 => {
            let mut p0 = vec![T::DEFAULT_MIN_VALUE; pixel_count];
            let mut p1 = vec![T::DEFAULT_MIN_VALUE; pixel_count];
            p0.par_chunks_mut(CHUNK_PIXELS)
                .zip(p1.par_chunks_mut(CHUNK_PIXELS))
                .zip(interleaved[..pixel_count * 2].par_chunks(CHUNK_PIXELS * 2))
                .for_each(|((d0, d1), src)| T::deinterleave_2(src, d0, d1));
            vec![p0, p1]
        }
        3 => {
            let mut p0 = vec![T::DEFAULT_MIN_VALUE; pixel_count];
            let mut p1 = vec![T::DEFAULT_MIN_VALUE; pixel_count];
            let mut p2 = vec![T::DEFAULT_MIN_VALUE; pixel_count];
            p0.par_chunks_mut(CHUNK_PIXELS)
                .zip(p1.par_chunks_mut(CHUNK_PIXELS))
                .zip(p2.par_chunks_mut(CHUNK_PIXELS))
                .zip(interleaved[..pixel_count * 3].par_chunks(CHUNK_PIXELS * 3))
                .for_each(|(((d0, d1), d2), src)| T::deinterleave_3(src, d0, d1, d2));
            vec![p0, p1, p2]
        }
        4 => {
            let mut p0 = vec![T::DEFAULT_MIN_VALUE; pixel_count];
            let mut p1 = vec![T::DEFAULT_MIN_VALUE; pixel_count];
            let mut p2 = vec![T::DEFAULT_MIN_VALUE; pixel_count];
            let mut p3 = vec![T::DEFAULT_MIN_VALUE; pixel_count];
            p0.par_chunks_mut(CHUNK_PIXELS)
                .zip(p1.par_chunks_mut(CHUNK_PIXELS))
                .zip(p2.par_chunks_mut(CHUNK_PIXELS))
                .zip(p3.par_chunks_mut(CHUNK_PIXELS))
                .zip(interleaved[..pixel_count * 4].par_chunks(CHUNK_PIXELS * 4))
                .for_each(|((((d0, d1), d2), d3), src)| T::deinterleave_4(src, d0, d1, d2, d3));
            vec![p0, p1, p2, p3]
        }
        _ => {
            let mut planes = vec![vec![T::DEFAULT_MIN_VALUE; pixel_count]; samples_per_pixel];
            for (idx, pixel) in interleaved[..pixel_count * samples_per_pixel]
                .chunks_exact(samples_per_pixel)
                .enumerate()
            {
                for (plane, &sample) in planes.iter_mut().zip(pixel) {
                    plane[idx] = sample;
                }
            }
            planes
        }
    };
    planes
        .into_iter()
        .map(|raw| {
            MonoImage::from_raw(width, height, raw)
                .ok_or_else(|| TiffIoError::Invalid("invalid deinterleaved plane buffer".into()))
        })
        .collect()
}

pub(crate) fn interleave_planes<T>(planes: &[MonoImage<T>]) -> Vec<T>
where
    T: TiffSimdSample,
{
    let Some(first) = planes.first() else {
        return Vec::new();
    };
    let pixel_count = first.as_raw().len();
    const CHUNK_PIXELS: usize = 65_536;
    match planes.len() {
        1 => planes[0].as_raw().clone(),
        2 => {
            let mut interleaved = vec![T::DEFAULT_MIN_VALUE; pixel_count * 2];
            interleaved
                .par_chunks_mut(CHUNK_PIXELS * 2)
                .zip(planes[0].as_raw().par_chunks(CHUNK_PIXELS))
                .zip(planes[1].as_raw().par_chunks(CHUNK_PIXELS))
                .for_each(|((dst, s0), s1)| T::interleave_2(s0, s1, dst));
            interleaved
        }
        3 => {
            let mut interleaved = vec![T::DEFAULT_MIN_VALUE; pixel_count * 3];
            interleaved
                .par_chunks_mut(CHUNK_PIXELS * 3)
                .zip(planes[0].as_raw().par_chunks(CHUNK_PIXELS))
                .zip(planes[1].as_raw().par_chunks(CHUNK_PIXELS))
                .zip(planes[2].as_raw().par_chunks(CHUNK_PIXELS))
                .for_each(|(((dst, s0), s1), s2)| T::interleave_3(s0, s1, s2, dst));
            interleaved
        }
        4 => {
            let mut interleaved = vec![T::DEFAULT_MIN_VALUE; pixel_count * 4];
            interleaved
                .par_chunks_mut(CHUNK_PIXELS * 4)
                .zip(planes[0].as_raw().par_chunks(CHUNK_PIXELS))
                .zip(planes[1].as_raw().par_chunks(CHUNK_PIXELS))
                .zip(planes[2].as_raw().par_chunks(CHUNK_PIXELS))
                .zip(planes[3].as_raw().par_chunks(CHUNK_PIXELS))
                .for_each(|((((dst, s0), s1), s2), s3)| T::interleave_4(s0, s1, s2, s3, dst));
            interleaved
        }
        n => {
            let mut interleaved = vec![T::DEFAULT_MIN_VALUE; pixel_count * n];
            for (idx, dst) in interleaved.chunks_exact_mut(n).enumerate() {
                for (plane, slot) in planes.iter().zip(dst) {
                    *slot = plane.as_raw()[idx];
                }
            }
            interleaved
        }
    }
}
