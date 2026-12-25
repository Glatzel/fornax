//! Atomic processing operators implementing [`IOperator`].

use std::marker::PhantomData;
#[cfg(feature = "tiff-io")]
use std::path::{Path, PathBuf};

use fornax_core::RgbImage;

use crate::Error;
use crate::frame::Frame;
use crate::operator::IOperator;
use crate::transfer::{TransferFunction, quantize_u8, quantize_u16};

/// Encodes a display transfer function (OETF) onto an [`RgbImage`] or fuses it
/// into a pending demosaic pipeline.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EncodeOetf {
    /// Transfer function to apply.
    pub transfer: TransferFunction,
}

impl EncodeOetf {
    /// Creates an OETF operator for `transfer`.
    pub const fn new(transfer: TransferFunction) -> Self { Self { transfer } }

    /// Creates an sRGB OETF operator.
    pub const fn srgb() -> Self { Self::new(TransferFunction::Srgb) }

    /// Creates a Rec.709 OETF operator.
    pub const fn rec709() -> Self { Self::new(TransferFunction::Rec709) }

    /// Creates a linear (identity) OETF operator.
    pub const fn linear() -> Self { Self::new(TransferFunction::Linear) }
}

impl<T, M> IOperator<Frame<RgbImage<T>, M>> for EncodeOetf
where
    T: image::Primitive + num_traits::Float + Send + Sync,
{
    type Output = Frame<RgbImage<T>, M>;
    type Error = Error;

    fn apply(&self, mut frame: Frame<RgbImage<T>, M>) -> Result<Self::Output, Self::Error> {
        self.transfer.encode_image_in_place(&mut frame.data);
        Ok(frame)
    }
}

/// Quantizes a floating-point [`RgbImage`] into 8-bit (`u8`) or 16-bit
/// (`u16`) unsigned integer samples.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Quantize<Out> {
    _out: PhantomData<Out>,
}

impl Quantize<u8> {
    /// Quantizes normalized float RGB samples to `u8`.
    pub const fn u8() -> Self { Self { _out: PhantomData } }
}

impl Quantize<u16> {
    /// Quantizes normalized float RGB samples to `u16`.
    pub const fn u16() -> Self { Self { _out: PhantomData } }
}

impl<T, M> IOperator<Frame<RgbImage<T>, M>> for Quantize<u8>
where
    T: image::Primitive + num_traits::Float + Send + Sync,
{
    type Output = Frame<RgbImage<u8>, M>;
    type Error = Error;

    fn apply(&self, frame: Frame<RgbImage<T>, M>) -> Result<Self::Output, Self::Error> {
        let (data, meta) = frame.into_parts();
        Ok(Frame::new(quantize_u8(&data), meta))
    }
}

impl<T, M> IOperator<Frame<RgbImage<T>, M>> for Quantize<u16>
where
    T: image::Primitive + num_traits::Float + Send + Sync,
{
    type Output = Frame<RgbImage<u16>, M>;
    type Error = Error;

    fn apply(&self, frame: Frame<RgbImage<T>, M>) -> Result<Self::Output, Self::Error> {
        let (data, meta) = frame.into_parts();
        Ok(Frame::new(quantize_u16(&data), meta))
    }
}

/// Writes an [`RgbImage`] frame to a TIFF file on disk (pass-through on the
/// input frame).
#[cfg(feature = "tiff-io")]
#[derive(Clone, Debug)]
pub struct SaveTiff {
    /// Destination TIFF file path.
    pub path: PathBuf,
    /// Writer options.
    pub options: fornax_tiff::writer::TiffWriteOptions,
}

#[cfg(feature = "tiff-io")]
impl SaveTiff {
    /// Creates a TIFF writer operator targeting `path` with default options.
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            options: fornax_tiff::writer::TiffWriteOptions::default(),
        }
    }

    /// Sets explicit TIFF write options.
    pub fn with_options(mut self, options: fornax_tiff::writer::TiffWriteOptions) -> Self {
        self.options = options;
        self
    }
}

#[cfg(feature = "tiff-io")]
impl<T, M> IOperator<Frame<RgbImage<T>, M>> for SaveTiff
where
    T: image::Primitive,
    fornax_tiff::image::TypedTiffImage<T>: From<RgbImage<T>>,
    fornax_tiff::image::TiffImage: From<fornax_tiff::image::TypedTiffImage<T>>,
{
    type Output = PathBuf;
    type Error = Error;

    fn apply(&self, frame: Frame<RgbImage<T>, M>) -> Result<Self::Output, Self::Error> {
        let typed = fornax_tiff::image::TypedTiffImage::from(frame.into_data());
        let tiff_img = fornax_tiff::image::TiffImage::from(typed);
        let file = std::fs::File::create(&self.path)?;
        let writer = fornax_tiff::writer::TiffWriter::new(std::io::BufWriter::new(file))?;
        writer.write_image(&tiff_img, &self.options)?;
        Ok(self.path.clone())
    }
}

#[cfg(feature = "raw")]
mod raw_ops {
    use std::marker::PhantomData;
    use std::path::Path;

    use fornax_core::RgbImage;
    use fornax_raw::decoder::Decoder;
    use fornax_raw::demosaic::{Demosaic as RawDemosaic, IDemosaic, IDemosaicPlan};
    use fornax_raw::metadata::WhiteSpec;
    use fornax_raw::postprocessor::{OutputColorSpace, resolve_color_op, resolve_post_wb_color_op};
    use fornax_raw::preprocessor::Preprocessor;
    use fornax_raw::protocol::{IDecoder, IPreprocessor};
    use fornax_raw::{CroppedMosaic, NormalizedMosaic, ProcessMetadata, RawFloat, RawMosaic};
    use rayon::prelude::*;

    use super::EncodeOetf;
    use crate::Error;
    use crate::frame::Frame;
    use crate::operator::IOperator;
    use crate::transfer::TransferFunction;

    /// Decodes a RAW file from disk into a [`Frame<RawMosaic,
    /// ProcessMetadata>`].
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct DecodeRaw;

    impl<P: AsRef<Path>> IOperator<P> for DecodeRaw {
        type Output = Frame<RawMosaic, ProcessMetadata>;
        type Error = Error;

        fn apply(&self, path: P) -> Result<Self::Output, Self::Error> {
            let decoder = Decoder::open(path)?;
            let meta = decoder.process_metadata()?;
            let raw = decoder.raw_mosaic()?;
            Ok(Frame::new(raw, meta))
        }
    }

    /// Crops to the active Bayer region and casts raw samples to `T`.
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct CropCast<T: RawFloat>(PhantomData<T>);

    impl<T: RawFloat> CropCast<T> {
        /// Creates a crop-and-cast operator for float precision `T`.
        pub const fn new() -> Self { Self(PhantomData) }
    }

    impl<T: RawFloat> IOperator<Frame<RawMosaic, ProcessMetadata>> for CropCast<T> {
        type Output = Frame<CroppedMosaic<T>, ProcessMetadata>;
        type Error = Error;

        fn apply(&self, frame: Frame<RawMosaic, ProcessMetadata>) -> Result<Self::Output, Error> {
            let (raw, meta) = frame.into_parts();
            let cropped = raw.crop_and_cast::<T>(meta.active_area)?;
            Ok(Frame::new(cropped, meta))
        }
    }

    /// Subtracts black levels and normalizes to scene-linear `[0, 1]` scale
    /// in place.
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct NormalizeLevels;

    impl<T: RawFloat> IOperator<Frame<CroppedMosaic<T>, ProcessMetadata>> for NormalizeLevels {
        type Output = Frame<NormalizedMosaic<T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<CroppedMosaic<T>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (cropped, meta) = frame.into_parts();
            let normalized = Preprocessor.process(cropped, &meta.levels)?;
            Ok(Frame::new(normalized, meta))
        }
    }

    /// Backing mosaic storage inside [`PendingRgb`].
    pub enum MosaicBacking<'a, T: RawFloat> {
        /// Owned mosaic (dropped after [`Render`]).
        Owned(NormalizedMosaic<T>),
        /// Borrowed mosaic for zero-copy branching across multiple demosaicers.
        Borrowed(&'a NormalizedMosaic<T>),
    }

    impl<T: RawFloat> MosaicBacking<'_, T> {
        fn as_mosaic(&self) -> &NormalizedMosaic<T> {
            match self {
                Self::Owned(m) => m,
                Self::Borrowed(m) => m,
            }
        }
    }

    /// Lazy RGB pipeline descriptor produced by [`Demosaic`] and refined by
    /// [`WhiteBalance`], [`ColorConvert`], and [`EncodeOetf`] before
    /// [`Render`] executes them in one fused pass.
    pub struct PendingRgb<'a, T: RawFloat> {
        pub(crate) backing: MosaicBacking<'a, T>,
        pub(crate) demosaic: RawDemosaic,
        pub(crate) white_balance: Option<WhiteSpec>,
        pub(crate) output_color: OutputColorSpace,
        pub(crate) transfer: TransferFunction,
    }

    /// Selects a Bayer demosaic algorithm, returning a [`PendingRgb`] frame
    /// that fuses downstream color/OETF operators until [`Render`].
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct Demosaic {
        /// Demosaic algorithm and options.
        pub algorithm: RawDemosaic,
    }

    impl Demosaic {
        /// Creates a demosaic operator from `algorithm`.
        pub const fn new(algorithm: RawDemosaic) -> Self { Self { algorithm } }

        /// RCD with default options.
        pub const fn rcd() -> Self { Self::new(RawDemosaic::rcd()) }

        /// AMaZE with default options.
        pub const fn amaze() -> Self { Self::new(RawDemosaic::amaze()) }

        /// DHT with default options.
        pub const fn dht() -> Self { Self::new(RawDemosaic::dht()) }

        /// Bilinear interpolation.
        pub const fn linear() -> Self { Self::new(RawDemosaic::Linear) }

        /// LMMSE with default options.
        pub const fn lmmse() -> Self { Self::new(RawDemosaic::lmmse()) }

        /// PPG.
        pub const fn ppg() -> Self { Self::new(RawDemosaic::Ppg) }

        /// 3-color VNG.
        pub const fn vng() -> Self { Self::new(RawDemosaic::Vng) }

        /// 4-color split-green VNG.
        pub const fn vng4() -> Self { Self::new(RawDemosaic::Vng4) }
    }

    impl From<RawDemosaic> for Demosaic {
        fn from(algorithm: RawDemosaic) -> Self { Self::new(algorithm) }
    }

    impl<T: RawFloat> IOperator<Frame<NormalizedMosaic<T>, ProcessMetadata>> for Demosaic {
        type Output = Frame<PendingRgb<'static, T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<NormalizedMosaic<T>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (mosaic, meta) = frame.into_parts();
            Ok(Frame::new(
                PendingRgb {
                    backing: MosaicBacking::Owned(mosaic),
                    demosaic: self.algorithm,
                    white_balance: None,
                    output_color: OutputColorSpace::Raw,
                    transfer: TransferFunction::Linear,
                },
                meta,
            ))
        }
    }

    impl<'a, T: RawFloat> IOperator<Frame<&'a NormalizedMosaic<T>, &'a ProcessMetadata>> for Demosaic {
        type Output = Frame<PendingRgb<'a, T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<&'a NormalizedMosaic<T>, &'a ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (mosaic, meta) = frame.into_parts();
            Ok(Frame::new(
                PendingRgb {
                    backing: MosaicBacking::Borrowed(mosaic),
                    demosaic: self.algorithm,
                    white_balance: None,
                    output_color: OutputColorSpace::Raw,
                    transfer: TransferFunction::Linear,
                },
                meta.clone(),
            ))
        }
    }

    /// Sets or applies white-balance correction.
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct WhiteBalance {
        /// Explicit white-point override, or `None` for camera as-shot.
        pub spec: Option<WhiteSpec>,
    }

    impl WhiteBalance {
        /// Uses the camera's as-shot white point.
        pub const fn as_shot() -> Self { Self { spec: None } }

        /// Uses an explicit [`WhiteSpec`].
        pub const fn new(spec: WhiteSpec) -> Self { Self { spec: Some(spec) } }

        /// Uses an optional [`WhiteSpec`].
        pub const fn maybe(spec: Option<WhiteSpec>) -> Self { Self { spec } }
    }

    impl<'a, T: RawFloat> IOperator<Frame<PendingRgb<'a, T>, ProcessMetadata>> for WhiteBalance {
        type Output = Frame<PendingRgb<'a, T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            mut frame: Frame<PendingRgb<'a, T>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            frame.data.white_balance = self.spec;
            Ok(frame)
        }
    }

    impl<T: RawFloat + Send + Sync> IOperator<Frame<RgbImage<T>, ProcessMetadata>> for WhiteBalance {
        type Output = Frame<RgbImage<T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            mut frame: Frame<RgbImage<T>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let op = resolve_color_op(
                &frame.meta.color_calibration,
                self.spec,
                OutputColorSpace::Raw,
            )
            .cast::<T>()?;
            apply_color_image(&mut frame.data, &op);
            Ok(frame)
        }
    }

    /// Converts RGB samples to a target [`OutputColorSpace`].
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct ColorConvert {
        /// Target color space.
        pub output_color: OutputColorSpace,
    }

    impl ColorConvert {
        /// Creates a color-conversion operator targeting `output_color`.
        pub const fn to(output_color: OutputColorSpace) -> Self { Self { output_color } }
    }

    impl<'a, T: RawFloat> IOperator<Frame<PendingRgb<'a, T>, ProcessMetadata>> for ColorConvert {
        type Output = Frame<PendingRgb<'a, T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            mut frame: Frame<PendingRgb<'a, T>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            frame.data.output_color = self.output_color;
            Ok(frame)
        }
    }

    impl<T: RawFloat + Send + Sync> IOperator<Frame<RgbImage<T>, ProcessMetadata>> for ColorConvert {
        type Output = Frame<RgbImage<T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            mut frame: Frame<RgbImage<T>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let op =
                resolve_post_wb_color_op(&frame.meta.color_calibration, None, self.output_color)
                    .cast::<T>()?;
            apply_color_image(&mut frame.data, &op);
            Ok(frame)
        }
    }

    impl<'a, T: RawFloat> IOperator<Frame<PendingRgb<'a, T>, ProcessMetadata>> for EncodeOetf {
        type Output = Frame<PendingRgb<'a, T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            mut frame: Frame<PendingRgb<'a, T>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            frame.data.transfer = self.transfer;
            Ok(frame)
        }
    }

    /// Materializes a [`PendingRgb`] into one THP-backed [`RgbImage`], fusing
    /// demosaic + white balance + color matrix + OETF in one parallel pass.
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct Render;

    impl<'a, T: RawFloat + Send + Sync> IOperator<Frame<PendingRgb<'a, T>, ProcessMetadata>>
        for Render
    {
        type Output = Frame<RgbImage<T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<PendingRgb<'a, T>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (pending, meta) = frame.into_parts();
            let op = resolve_color_op(
                &meta.color_calibration,
                pending.white_balance,
                pending.output_color,
            )
            .cast::<T>()?;
            let transfer = pending.transfer;
            let plan = pending
                .demosaic
                .demosaic(pending.backing.as_mosaic().image(), meta.bayer_pattern)?;
            let rgb = plan.render_with(|row| {
                op.apply_row(row);
                transfer.encode_slice(row);
            })?;
            Ok(Frame::new(rgb, meta))
        }
    }

    fn apply_color_image<T: RawFloat + Send + Sync>(
        image: &mut RgbImage<T>,
        op: &fornax_raw::postprocessor::CastColorOp<T>,
    ) {
        let width = image.width() as usize;
        let row_stride = width * 3;
        if row_stride == 0 {
            return;
        }
        image
            .as_mut()
            .par_chunks_mut(row_stride * 64)
            .for_each(|chunk| {
                for row in chunk.chunks_exact_mut(row_stride) {
                    op.apply_row(row);
                }
            });
    }
}

#[cfg(feature = "raw")]
pub use raw_ops::{
    ColorConvert, CropCast, DecodeRaw, Demosaic, MosaicBacking, NormalizeLevels, PendingRgb,
    Render, WhiteBalance,
};
