//! Display transfer functions (OETF) and integer quantization helpers.

use std::any::TypeId;
use std::fmt;
use std::str::FromStr;

use fornax_core::RgbImage;
use generic_num::num;
use num_traits::Float;
use rayon::prelude::*;

use crate::Error;

/// Opto-electronic transfer function (OETF) applied when converting
/// scene-linear RGB to display-referred RGB.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum TransferFunction {
    /// Keep scene-linear samples unchanged.
    #[default]
    Linear,
    /// IEC 61966-2-1 sRGB transfer function (clamped to `[0, 1]`).
    Srgb,
    /// ITU-R BT.709 transfer function (clamped to `[0, 1]`).
    Rec709,
    /// Pure power-law gamma `v^(1 / gamma)` (clamped to `[0, 1]`).
    Gamma(f32),
}

impl TransferFunction {
    /// Returns the canonical lowercase identifier for this transfer function.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Srgb => "srgb",
            Self::Rec709 => "rec709",
            Self::Gamma(_) => "gamma",
        }
    }

    /// Encodes one linear sample using this transfer function.
    #[inline]
    pub fn encode_sample<T>(self, value: T) -> T
    where
        T: image::Primitive + Float,
    {
        match self {
            Self::Linear => value,
            Self::Srgb => {
                let c = value.clamp(T::zero(), T::one());
                let thresh: T = num!(0.003_130_8);
                if c <= thresh {
                    c * num!(12.92)
                } else {
                    num!(1.055) * c.powf(num!(1.0 / 2.4)) - num!(0.055)
                }
            }
            Self::Rec709 => {
                let c = value.clamp(T::zero(), T::one());
                let thresh: T = num!(0.018);
                if c < thresh {
                    c * num!(4.5)
                } else {
                    num!(1.099) * c.powf(num!(0.45)) - num!(0.099)
                }
            }
            Self::Gamma(gamma) => {
                if gamma <= 0.0 || !gamma.is_finite() {
                    return value;
                }
                let c = value.clamp(T::zero(), T::one());
                let inv = num!(1.0 / f64::from(gamma));
                c.powf(inv)
            }
        }
    }

    /// Encodes a slice of RGB samples in place.
    pub fn encode_slice<T>(self, samples: &mut [T])
    where
        T: image::Primitive + Float + Send + Sync + 'static,
    {
        if matches!(self, Self::Linear) {
            return;
        }
        if TypeId::of::<T>() == TypeId::of::<f32>() {
            // SAFETY: `TypeId::of::<T>() == TypeId::of::<f32>()` guarantees `T`
            // is `f32`.
            let f32s = unsafe {
                std::slice::from_raw_parts_mut(samples.as_mut_ptr().cast::<f32>(), samples.len())
            };
            match self {
                Self::Linear => {}
                Self::Srgb => crate::simd::encode_srgb_f32(f32s),
                Self::Rec709 => crate::simd::encode_rec709_f32(f32s),
                Self::Gamma(g) => crate::simd::encode_gamma_f32(f32s, g),
            }
            return;
        }
        for sample in samples {
            *sample = self.encode_sample(*sample);
        }
    }

    /// Encodes an [`RgbImage`] in place in parallel.
    pub fn encode_image_in_place<T>(self, image: &mut RgbImage<T>)
    where
        T: image::Primitive + Float + Send + Sync + 'static,
    {
        if matches!(self, Self::Linear) {
            return;
        }
        let width = image.width() as usize;
        let row_stride = width * 3;
        if row_stride == 0 {
            return;
        }
        image
            .as_mut()
            .par_chunks_mut(row_stride * 64)
            .for_each(|chunk| self.encode_slice(chunk));
    }
}

impl fmt::Display for TransferFunction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gamma(gamma) => write!(formatter, "gamma({gamma})"),
            other => formatter.write_str(other.as_str()),
        }
    }
}

impl FromStr for TransferFunction {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "linear" => Ok(Self::Linear),
            "srgb" => Ok(Self::Srgb),
            "rec709" => Ok(Self::Rec709),
            _ => Err(Error::InvalidInput(
                format!("unknown transfer function '{value}'").into(),
            )),
        }
    }
}

/// Target sample bit depth for quantized image export.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum OutputDepth {
    /// 8-bit unsigned integer (`0..=255`).
    U8,
    /// 16-bit unsigned integer (`0..=65535`).
    #[default]
    U16,
    /// 32-bit floating-point.
    F32,
}

/// Quantizes a slice of normalized float RGB samples to `u8` (`[0, 1]`
/// clamped and rounded).
#[inline]
pub fn quantize_slice_u8<T>(src: &[T], dst: &mut [u8])
where
    T: image::Primitive + Float + 'static,
{
    assert_eq!(src.len(), dst.len(), "quantize slice lengths must match");
    if TypeId::of::<T>() == TypeId::of::<f32>() {
        // SAFETY: `TypeId::of::<T>() == TypeId::of::<f32>()` guarantees `T` is
        // `f32`.
        let f32s = unsafe { std::slice::from_raw_parts(src.as_ptr().cast::<f32>(), src.len()) };
        crate::simd::quantize_f32_to_u8(f32s, dst);
        return;
    }
    if TypeId::of::<T>() == TypeId::of::<f64>() {
        // SAFETY: `TypeId::of::<T>() == TypeId::of::<f64>()` guarantees `T` is
        // `f64`.
        let f64s = unsafe { std::slice::from_raw_parts(src.as_ptr().cast::<f64>(), src.len()) };
        crate::simd::quantize_f64_to_u8(f64s, dst);
        return;
    }
    let scale: T = num!(255.0);
    for (d, s) in dst.iter_mut().zip(src.iter()) {
        let v = (s.clamp(T::zero(), T::one()) * scale).round();
        *d = num_traits::cast(v).unwrap_or(0);
    }
}

/// Quantizes a slice of normalized float RGB samples to `u16` (`[0, 1]`
/// clamped and rounded).
#[inline]
pub fn quantize_slice_u16<T>(src: &[T], dst: &mut [u16])
where
    T: image::Primitive + Float + 'static,
{
    assert_eq!(src.len(), dst.len(), "quantize slice lengths must match");
    if TypeId::of::<T>() == TypeId::of::<f32>() {
        // SAFETY: `TypeId::of::<T>() == TypeId::of::<f32>()` guarantees `T` is
        // `f32`.
        let f32s = unsafe { std::slice::from_raw_parts(src.as_ptr().cast::<f32>(), src.len()) };
        crate::simd::quantize_f32_to_u16(f32s, dst);
        return;
    }
    if TypeId::of::<T>() == TypeId::of::<f64>() {
        // SAFETY: `TypeId::of::<T>() == TypeId::of::<f64>()` guarantees `T` is
        // `f64`.
        let f64s = unsafe { std::slice::from_raw_parts(src.as_ptr().cast::<f64>(), src.len()) };
        crate::simd::quantize_f64_to_u16(f64s, dst);
        return;
    }
    let scale: T = num!(65535.0);
    for (d, s) in dst.iter_mut().zip(src.iter()) {
        let v = (s.clamp(T::zero(), T::one()) * scale).round();
        *d = num_traits::cast(v).unwrap_or(0);
    }
}

/// Quantizes a normalized RGB float image into 8-bit unsigned samples
/// (`[0, 1]` clamped and rounded).
pub fn quantize_u8<T>(image: &RgbImage<T>) -> RgbImage<u8>
where
    T: image::Primitive + Float + Send + Sync + 'static,
{
    let (width, height) = image.dimensions();
    let src = image.as_raw();
    let mut dst =
        fornax_large_alloc::zeroed_samples(src.len()).unwrap_or_else(|_| vec![0_u8; src.len()]);
    dst.par_chunks_mut(65536)
        .zip(src.par_chunks(65536))
        .for_each(|(out, inp)| quantize_slice_u8(inp, out));
    RgbImage::from_raw(width, height, dst).expect("quantized buffer dimensions match input")
}

/// Quantizes a normalized RGB float image into 16-bit unsigned samples
/// (`[0, 1]` clamped and rounded).
pub fn quantize_u16<T>(image: &RgbImage<T>) -> RgbImage<u16>
where
    T: image::Primitive + Float + Send + Sync + 'static,
{
    let (width, height) = image.dimensions();
    let src = image.as_raw();
    let mut dst =
        fornax_large_alloc::zeroed_samples(src.len()).unwrap_or_else(|_| vec![0_u16; src.len()]);
    dst.par_chunks_mut(65536)
        .zip(src.par_chunks(65536))
        .for_each(|(out, inp)| quantize_slice_u16(inp, out));
    RgbImage::from_raw(width, height, dst).expect("quantized buffer dimensions match input")
}
