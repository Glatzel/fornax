//! Atomic processing operators implementing [`IOperator`].

use std::marker::PhantomData;
#[cfg(feature = "tiff-io")]
use std::path::{Path, PathBuf};

use fornax_core::RgbImage;
use rayon::prelude::*;

use crate::Error;
use crate::frame::Frame;
use crate::operator::IOperator;
use crate::transfer::{TransferFunction, quantize_u8, quantize_u16};

/// Row-level RGB post-processing operation fused into `PendingRgb`
/// rendering.
pub trait IRowOp<T>: Sync {
    /// Applies this operation in place to an interleaved RGB row slice
    /// (`len % 3 == 0`).
    fn apply_row(&self, row: &mut [T]);
}

/// Zero-sized no-op row operation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IdentityRowOp;

impl<T> IRowOp<T> for IdentityRowOp {
    #[inline(always)]
    fn apply_row(&self, _row: &mut [T]) {}
}

/// Static composition of two [`IRowOp`] stages (`first` followed by `second`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RowOpChain<A, B> {
    /// First row operation.
    pub first: A,
    /// Second row operation.
    pub second: B,
}

impl<T, A: IRowOp<T>, B: IRowOp<T>> IRowOp<T> for RowOpChain<A, B> {
    #[inline]
    fn apply_row(&self, row: &mut [T]) {
        self.first.apply_row(row);
        self.second.apply_row(row);
    }
}

/// Custom row-wise RGB operator that fuses into `PendingRgb` or executes in
/// parallel on a materialized [`RgbImage`].
#[derive(Clone, Copy, Debug)]
pub struct MapRows<F>(pub F);

impl<T, F> IRowOp<T> for MapRows<F>
where
    F: Fn(&mut [T]) + Sync,
{
    #[inline]
    fn apply_row(&self, row: &mut [T]) { (self.0)(row); }
}

impl<T, M, F> IOperator<Frame<RgbImage<T>, M>> for MapRows<F>
where
    T: image::Primitive + Send + Sync,
    F: Fn(&mut [T]) + Sync,
{
    type Output = Frame<RgbImage<T>, M>;
    type Error = Error;

    fn apply(&self, mut frame: Frame<RgbImage<T>, M>) -> Result<Self::Output, Self::Error> {
        let width = frame.data.width() as usize;
        let row_stride = width * 3;
        if row_stride > 0 {
            frame
                .data
                .as_mut()
                .par_chunks_mut(row_stride * 64)
                .for_each(|chunk| {
                    for row in chunk.chunks_exact_mut(row_stride) {
                        (self.0)(row);
                    }
                });
        }
        Ok(frame)
    }
}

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

impl<T> IRowOp<T> for EncodeOetf
where
    T: image::Primitive + num_traits::Float + Send + Sync,
{
    #[inline]
    fn apply_row(&self, row: &mut [T]) { self.transfer.encode_slice(row); }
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

/// Applies a compiled [`fornax_colour::ConversionPlan`] to an [`RgbImage`] or
/// fuses it into a pending demosaic pipeline.
#[cfg(feature = "colour")]
#[derive(Clone, Debug)]
pub struct ConvertColour {
    /// Compiled colour conversion plan.
    pub plan: fornax_colour::ConversionPlan,
}

#[cfg(feature = "colour")]
impl ConvertColour {
    /// Wraps an existing [`fornax_colour::ConversionPlan`].
    pub const fn new(plan: fornax_colour::ConversionPlan) -> Self { Self { plan } }

    /// Plans a conversion route between `source` and `target` on the default
    /// [`fornax_colour::ConversionGraph`].
    pub fn between(
        source: &fornax_colour::ColourNode,
        target: &fornax_colour::ColourNode,
    ) -> Result<Self, Error> {
        Ok(Self::new(fornax_colour::plan(source, target)?))
    }

    /// Parses `source` and `target` node names and plans a conversion route on
    /// the default [`fornax_colour::ConversionGraph`].
    pub fn between_str(source: &str, target: &str) -> Result<Self, Error> {
        Ok(Self::new(fornax_colour::plan_str(source, target)?))
    }

    /// Plans a conversion route from CIE XYZ (D50 PCS, matching
    /// `OutputColorSpace::Xyz`) to `target`.
    pub fn from_xyz_d50(target: &fornax_colour::ColourNode) -> Result<Self, Error> {
        Self::between(&fornax_colour::ColourNode::xyz_d50(), target)
    }

    /// Returns a reference to the underlying [`fornax_colour::ConversionPlan`].
    pub const fn plan(&self) -> &fornax_colour::ConversionPlan { &self.plan }

    /// Formats the underlying conversion route in `format`.
    pub fn format_route(&self, format: fornax_colour::RouteFormat) -> String {
        self.plan.format_route(format)
    }

    /// Prints the underlying conversion route to stdout in `format`.
    pub fn print_route(&self, format: fornax_colour::RouteFormat) { self.plan.print_route(format); }
}

#[cfg(feature = "colour")]
impl IRowOp<f32> for ConvertColour {
    #[inline]
    fn apply_row(&self, row: &mut [f32]) { let _ = self.plan.convert_slice_f32(row); }
}

#[cfg(feature = "colour")]
impl IRowOp<f64> for ConvertColour {
    #[inline]
    fn apply_row(&self, row: &mut [f64]) { let _ = self.plan.convert_slice_f64(row); }
}

#[cfg(feature = "colour")]
impl<M> IOperator<Frame<RgbImage<f32>, M>> for ConvertColour {
    type Output = Frame<RgbImage<f32>, M>;
    type Error = Error;

    fn apply(&self, mut frame: Frame<RgbImage<f32>, M>) -> Result<Self::Output, Self::Error> {
        self.plan.convert_rgb_image_f32(&mut frame.data);
        Ok(frame)
    }
}

#[cfg(feature = "colour")]
impl<M> IOperator<Frame<RgbImage<f64>, M>> for ConvertColour {
    type Output = Frame<RgbImage<f64>, M>;
    type Error = Error;

    fn apply(&self, mut frame: Frame<RgbImage<f64>, M>) -> Result<Self::Output, Self::Error> {
        self.plan.convert_rgb_image_f64(&mut frame.data);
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

    #[cfg(feature = "colour")]
    use super::ConvertColour;
    use super::{EncodeOetf, IRowOp, IdentityRowOp, MapRows, Quantize, RowOpChain};
    use crate::Error;
    use crate::frame::Frame;
    use crate::operator::IOperator;
    use crate::transfer::{quantize_slice_u8, quantize_slice_u16};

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

    /// Lazy crop-and-cast descriptor produced by [`CropCast`] and fused into
    /// [`NormalizeLevels`] (via [`RawMosaic::crop_and_normalize`]) or
    /// materialized by [`Render`].
    pub struct PendingMosaic<T: RawFloat> {
        pub(crate) raw: RawMosaic,
        _marker: PhantomData<T>,
    }

    /// Crops to the active Bayer region and casts raw samples to `T` (lazily,
    /// fusing with [`NormalizeLevels`] when chained).
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct CropCast<T: RawFloat>(PhantomData<T>);

    impl<T: RawFloat> CropCast<T> {
        /// Creates a crop-and-cast operator for float precision `T`.
        pub const fn new() -> Self { Self(PhantomData) }
    }

    impl<T: RawFloat> IOperator<Frame<RawMosaic, ProcessMetadata>> for CropCast<T> {
        type Output = Frame<PendingMosaic<T>, ProcessMetadata>;
        type Error = Error;

        fn apply(&self, frame: Frame<RawMosaic, ProcessMetadata>) -> Result<Self::Output, Error> {
            let (raw, meta) = frame.into_parts();
            Ok(Frame::new(
                PendingMosaic {
                    raw,
                    _marker: PhantomData,
                },
                meta,
            ))
        }
    }

    /// Subtracts black levels and normalizes to scene-linear `[0, 1]` scale.
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct NormalizeLevels;

    impl<T: RawFloat> IOperator<Frame<PendingMosaic<T>, ProcessMetadata>> for NormalizeLevels {
        type Output = Frame<NormalizedMosaic<T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<PendingMosaic<T>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (pending, meta) = frame.into_parts();
            let normalized = pending
                .raw
                .crop_and_normalize::<T>(meta.active_area, &meta.levels)?;
            Ok(Frame::new(normalized, meta))
        }
    }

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

    impl<T: RawFloat> IOperator<Frame<PendingMosaic<T>, ProcessMetadata>> for Render {
        type Output = Frame<CroppedMosaic<T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<PendingMosaic<T>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (pending, meta) = frame.into_parts();
            let cropped = pending.raw.crop_and_cast::<T>(meta.active_area)?;
            Ok(Frame::new(cropped, meta))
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
    /// [`WhiteBalance`], [`ColorConvert`], [`MapRows`], and [`EncodeOetf`]
    /// before [`Render`] or [`Quantize`] executes them in one fused pass.
    pub struct PendingRgb<'a, T: RawFloat, Post = IdentityRowOp> {
        pub(crate) backing: MosaicBacking<'a, T>,
        pub(crate) demosaic: RawDemosaic,
        pub(crate) white_balance: Option<WhiteSpec>,
        pub(crate) output_color: OutputColorSpace,
        pub(crate) post: Post,
    }

    impl<'a, T: RawFloat + Send + Sync, Post: IRowOp<T>> PendingRgb<'a, T, Post> {
        /// Renders this pending pipeline directly into a caller-owned `dst`
        /// slice (`len == width * height * 3`).
        pub fn render_into(self, meta: &ProcessMetadata, dst: &mut [T]) -> Result<(), Error> {
            let op = resolve_color_op(
                &meta.color_calibration,
                self.white_balance,
                self.output_color,
            )
            .cast::<T>()?;
            let post = self.post;
            let plan = self
                .demosaic
                .demosaic(self.backing.as_mosaic().image(), meta.bayer_pattern)?;
            plan.render_into(dst, |row| {
                op.apply_row(row);
                post.apply_row(row);
            })?;
            Ok(())
        }

        /// Renders and quantizes this pending pipeline directly into a
        /// caller-owned `u8` RGB slice (`len == width * height * 3`).
        pub fn render_into_u8(self, meta: &ProcessMetadata, dst: &mut [u8]) -> Result<(), Error> {
            let op = resolve_color_op(
                &meta.color_calibration,
                self.white_balance,
                self.output_color,
            )
            .cast::<T>()?;
            let post = self.post;
            let plan = self
                .demosaic
                .demosaic(self.backing.as_mosaic().image(), meta.bayer_pattern)?;
            plan.render_into_mapped(dst, |src, out| {
                op.apply_row(src);
                post.apply_row(src);
                quantize_slice_u8(src, out);
            })?;
            Ok(())
        }

        /// Renders and quantizes this pending pipeline directly into a
        /// caller-owned `u16` RGB slice (`len == width * height * 3`).
        pub fn render_into_u16(self, meta: &ProcessMetadata, dst: &mut [u16]) -> Result<(), Error> {
            let op = resolve_color_op(
                &meta.color_calibration,
                self.white_balance,
                self.output_color,
            )
            .cast::<T>()?;
            let post = self.post;
            let plan = self
                .demosaic
                .demosaic(self.backing.as_mosaic().image(), meta.bayer_pattern)?;
            plan.render_into_mapped(dst, |src, out| {
                op.apply_row(src);
                post.apply_row(src);
                quantize_slice_u16(src, out);
            })?;
            Ok(())
        }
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
        type Output = Frame<PendingRgb<'static, T, IdentityRowOp>, ProcessMetadata>;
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
                    post: IdentityRowOp,
                },
                meta,
            ))
        }
    }

    impl<'a, T: RawFloat> IOperator<Frame<&'a NormalizedMosaic<T>, &'a ProcessMetadata>> for Demosaic {
        type Output = Frame<PendingRgb<'a, T, IdentityRowOp>, ProcessMetadata>;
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
                    post: IdentityRowOp,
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

    impl<'a, T: RawFloat, Post> IOperator<Frame<PendingRgb<'a, T, Post>, ProcessMetadata>>
        for WhiteBalance
    {
        type Output = Frame<PendingRgb<'a, T, Post>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            mut frame: Frame<PendingRgb<'a, T, Post>, ProcessMetadata>,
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
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct ColorConvert {
        /// Target color space.
        pub output_color: OutputColorSpace,
        /// Optional white-point override used on unfused materialized RGB
        /// images when a preceding [`WhiteBalance`] used a custom white spec.
        pub white_balance: Option<WhiteSpec>,
    }

    impl ColorConvert {
        /// Creates a color-conversion operator targeting `output_color`.
        pub const fn to(output_color: OutputColorSpace) -> Self {
            Self {
                output_color,
                white_balance: None,
            }
        }

        /// Sets an explicit white-balance reference for unfused conversion.
        pub const fn with_white_balance(mut self, white_balance: WhiteSpec) -> Self {
            self.white_balance = Some(white_balance);
            self
        }
    }

    impl<'a, T: RawFloat, Post> IOperator<Frame<PendingRgb<'a, T, Post>, ProcessMetadata>>
        for ColorConvert
    {
        type Output = Frame<PendingRgb<'a, T, Post>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            mut frame: Frame<PendingRgb<'a, T, Post>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            frame.data.output_color = self.output_color;
            if self.white_balance.is_some() {
                frame.data.white_balance = self.white_balance;
            }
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
            let op = resolve_post_wb_color_op(
                &frame.meta.color_calibration,
                self.white_balance,
                self.output_color,
            )
            .cast::<T>()?;
            apply_color_image(&mut frame.data, &op);
            Ok(frame)
        }
    }

    impl<'a, T: RawFloat, Post> IOperator<Frame<PendingRgb<'a, T, Post>, ProcessMetadata>>
        for EncodeOetf
    {
        type Output = Frame<PendingRgb<'a, T, RowOpChain<Post, EncodeOetf>>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<PendingRgb<'a, T, Post>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (pending, meta) = frame.into_parts();
            Ok(Frame::new(
                PendingRgb {
                    backing: pending.backing,
                    demosaic: pending.demosaic,
                    white_balance: pending.white_balance,
                    output_color: pending.output_color,
                    post: RowOpChain {
                        first: pending.post,
                        second: *self,
                    },
                },
                meta,
            ))
        }
    }

    #[cfg(feature = "colour")]
    impl<'a, T: RawFloat, Post> IOperator<Frame<PendingRgb<'a, T, Post>, ProcessMetadata>>
        for ConvertColour
    {
        type Output = Frame<PendingRgb<'a, T, RowOpChain<Post, ConvertColour>>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<PendingRgb<'a, T, Post>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (pending, meta) = frame.into_parts();
            Ok(Frame::new(
                PendingRgb {
                    backing: pending.backing,
                    demosaic: pending.demosaic,
                    white_balance: pending.white_balance,
                    output_color: pending.output_color,
                    post: RowOpChain {
                        first: pending.post,
                        second: self.clone(),
                    },
                },
                meta,
            ))
        }
    }

    impl<'a, T: RawFloat, Post, F: Clone + Fn(&mut [T]) + Sync>
        IOperator<Frame<PendingRgb<'a, T, Post>, ProcessMetadata>> for MapRows<F>
    {
        type Output = Frame<PendingRgb<'a, T, RowOpChain<Post, MapRows<F>>>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<PendingRgb<'a, T, Post>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (pending, meta) = frame.into_parts();
            Ok(Frame::new(
                PendingRgb {
                    backing: pending.backing,
                    demosaic: pending.demosaic,
                    white_balance: pending.white_balance,
                    output_color: pending.output_color,
                    post: RowOpChain {
                        first: pending.post,
                        second: Self(self.0.clone()),
                    },
                },
                meta,
            ))
        }
    }

    /// Materializes a lazy descriptor ([`PendingMosaic`] or [`PendingRgb`])
    /// into an owned buffer, fusing queued operations in one parallel pass.
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct Render;

    impl<'a, T: RawFloat + Send + Sync, Post: IRowOp<T>>
        IOperator<Frame<PendingRgb<'a, T, Post>, ProcessMetadata>> for Render
    {
        type Output = Frame<RgbImage<T>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<PendingRgb<'a, T, Post>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (pending, meta) = frame.into_parts();
            let op = resolve_color_op(
                &meta.color_calibration,
                pending.white_balance,
                pending.output_color,
            )
            .cast::<T>()?;
            let post = pending.post;
            let plan = pending
                .demosaic
                .demosaic(pending.backing.as_mosaic().image(), meta.bayer_pattern)?;
            let rgb = plan.render_with(|row| {
                op.apply_row(row);
                post.apply_row(row);
            })?;
            Ok(Frame::new(rgb, meta))
        }
    }

    impl<'a, T: RawFloat + Send + Sync, Post: IRowOp<T>>
        IOperator<Frame<PendingRgb<'a, T, Post>, ProcessMetadata>> for Quantize<u8>
    {
        type Output = Frame<RgbImage<u8>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<PendingRgb<'a, T, Post>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (pending, meta) = frame.into_parts();
            let (w, h) = pending.backing.as_mosaic().image().dimensions();
            let len = (w as usize)
                .checked_mul(h as usize)
                .and_then(|px| px.checked_mul(3))
                .ok_or_else(|| Error::InvalidInput("RGB output dimensions overflow".into()))?;
            let mut dst: Vec<u8> = fornax_large_alloc::zeroed_samples(len).map_err(|e| {
                Error::InvalidInput(format!("RGB output allocation failed: {e}").into())
            })?;
            pending.render_into_u8(&meta, &mut dst)?;
            let rgb =
                RgbImage::from_raw(w, h, dst).expect("quantized buffer dimensions match mosaic");
            Ok(Frame::new(rgb, meta))
        }
    }

    impl<'a, T: RawFloat + Send + Sync, Post: IRowOp<T>>
        IOperator<Frame<PendingRgb<'a, T, Post>, ProcessMetadata>> for Quantize<u16>
    {
        type Output = Frame<RgbImage<u16>, ProcessMetadata>;
        type Error = Error;

        fn apply(
            &self,
            frame: Frame<PendingRgb<'a, T, Post>, ProcessMetadata>,
        ) -> Result<Self::Output, Self::Error> {
            let (pending, meta) = frame.into_parts();
            let (w, h) = pending.backing.as_mosaic().image().dimensions();
            let len = (w as usize)
                .checked_mul(h as usize)
                .and_then(|px| px.checked_mul(3))
                .ok_or_else(|| Error::InvalidInput("RGB output dimensions overflow".into()))?;
            let mut dst: Vec<u16> = fornax_large_alloc::zeroed_samples(len).map_err(|e| {
                Error::InvalidInput(format!("RGB output allocation failed: {e}").into())
            })?;
            pending.render_into_u16(&meta, &mut dst)?;
            let rgb =
                RgbImage::from_raw(w, h, dst).expect("quantized buffer dimensions match mosaic");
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
    ColorConvert, CropCast, DecodeRaw, Demosaic, MosaicBacking, NormalizeLevels, PendingMosaic,
    PendingRgb, Render, WhiteBalance,
};
