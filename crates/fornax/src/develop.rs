//! Fluent one-shot RAW development builder (`fornax::develop`).

use std::path::Path;

#[cfg(feature = "colour")]
use fornax_colour::{ColourNode, ConversionGraph, ConversionPlan, RouteFormat};
use fornax_core::RgbImage;
use fornax_raw::decoder::Decoder;
use fornax_raw::demosaic::{Demosaic, IDemosaic, IDemosaicPlan};
use fornax_raw::metadata::WhiteSpec;
use fornax_raw::postprocessor::{OutputColorSpace, resolve_color_op};
use fornax_raw::protocol::IDecoder;
use fornax_raw::{ProcessMetadata, RawFloat};

use crate::Error;
use crate::frame::Frame;
use crate::transfer::TransferFunction;
#[cfg(feature = "tiff-io")]
use crate::transfer::{OutputDepth, quantize_slice_u8, quantize_slice_u16};

/// Fluent one-shot builder returned by [`develop`](crate::develop()).
#[derive(Debug)]
pub struct DevelopBuilder {
    decoder: Decoder,
    demosaic: Demosaic,
    white_balance: Option<WhiteSpec>,
    output_color: OutputColorSpace,
    transfer: TransferFunction,
    #[cfg(feature = "colour")]
    colour_plan: Option<ConversionPlan>,
}

impl DevelopBuilder {
    /// Opens and parses a RAW file at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let decoder = Decoder::open(path)?;
        Ok(Self {
            decoder,
            demosaic: Demosaic::rcd(),
            white_balance: None,
            output_color: OutputColorSpace::Raw,
            transfer: TransferFunction::Linear,
            #[cfg(feature = "colour")]
            colour_plan: None,
        })
    }

    /// Sets the demosaic algorithm.
    pub const fn demosaic(mut self, demosaic: Demosaic) -> Self {
        self.demosaic = demosaic;
        self
    }

    /// Sets an explicit white-balance override.
    pub const fn white_balance(mut self, white_balance: WhiteSpec) -> Self {
        self.white_balance = Some(white_balance);
        self
    }

    /// Sets the target output color space.
    pub const fn output_color(mut self, output_color: OutputColorSpace) -> Self {
        self.output_color = output_color;
        self
    }

    /// Sets the output transfer function (OETF).
    pub const fn transfer(mut self, transfer: TransferFunction) -> Self {
        self.transfer = transfer;
        self
    }

    /// Routes camera output through CIE XYZ (D50 PCS) into any `fornax-colour`
    /// target node on the default [`ConversionGraph`].
    #[cfg(feature = "colour")]
    pub fn colour_target(mut self, target: &ColourNode) -> Result<Self, Error> {
        let plan = fornax_colour::plan(&ColourNode::xyz_d50(), target)?;
        self.output_color = OutputColorSpace::Xyz;
        self.transfer = TransferFunction::Linear;
        self.colour_plan = Some(plan);
        Ok(self)
    }

    /// Routes camera output through CIE XYZ (D50 PCS) into any `fornax-colour`
    /// target node using a custom [`ConversionGraph`].
    #[cfg(feature = "colour")]
    pub fn colour_target_with(
        mut self,
        graph: &ConversionGraph,
        target: &ColourNode,
    ) -> Result<Self, Error> {
        let plan = graph.plan(&ColourNode::xyz_d50(), target)?;
        self.output_color = OutputColorSpace::Xyz;
        self.transfer = TransferFunction::Linear;
        self.colour_plan = Some(plan);
        Ok(self)
    }

    /// Attaches an explicit [`ConversionPlan`] applied after `output_color`
    /// and before `transfer`.
    #[cfg(feature = "colour")]
    pub fn colour_plan(mut self, plan: ConversionPlan) -> Self {
        self.colour_plan = Some(plan);
        self
    }

    /// Returns the attached [`ConversionPlan`], if any.
    #[cfg(feature = "colour")]
    pub const fn active_colour_plan(&self) -> Option<&ConversionPlan> { self.colour_plan.as_ref() }

    /// Formats the attached [`ConversionPlan`] route in `format`, or `None` if
    /// no `fornax-colour` plan is attached.
    #[cfg(feature = "colour")]
    pub fn colour_route(&self, format: RouteFormat) -> Option<String> {
        self.colour_plan.as_ref().map(|p| p.format_route(format))
    }

    /// Executes the pipeline and returns the developed [`RgbImage`] alongside
    /// [`ProcessMetadata`].
    pub fn run_frame<T: RawFloat + Send + Sync>(
        self,
    ) -> Result<Frame<RgbImage<T>, ProcessMetadata>, Error> {
        let meta = self.decoder.process_metadata()?;
        let raw = self.decoder.raw_mosaic()?;
        let normalized = raw.crop_and_normalize::<T>(meta.active_area, &meta.levels)?;

        let op = resolve_color_op(
            &meta.color_calibration,
            self.white_balance,
            self.output_color,
        )
        .cast::<T>()?;
        let transfer = self.transfer;
        #[cfg(feature = "colour")]
        let colour_plan = self.colour_plan;
        let plan = self
            .demosaic
            .demosaic(normalized.image(), meta.bayer_pattern)?;
        let rgb = plan.render_with(|row| {
            op.apply_row(row);
            #[cfg(feature = "colour")]
            if let Some(ref cp) = colour_plan {
                apply_colour_plan_row(cp, row);
            }
            transfer.encode_slice(row);
        })?;
        Ok(Frame::new(rgb, meta))
    }

    /// Executes the pipeline and returns the developed [`RgbImage`].
    pub fn run<T: RawFloat + Send + Sync>(self) -> Result<RgbImage<T>, Error> {
        Ok(self.run_frame::<T>()?.into_data())
    }

    /// Executes the pipeline and writes the result to a TIFF file at `path`.
    #[cfg(feature = "tiff-io")]
    pub fn save_tiff(self, path: impl AsRef<Path>, depth: OutputDepth) -> Result<(), Error> {
        let tiff_img = match depth {
            OutputDepth::U8 => {
                let meta = self.decoder.process_metadata()?;
                let normalized = self
                    .decoder
                    .raw_mosaic()?
                    .crop_and_normalize::<f32>(meta.active_area, &meta.levels)?;
                let op = resolve_color_op(
                    &meta.color_calibration,
                    self.white_balance,
                    self.output_color,
                )
                .cast::<f32>()?;
                let transfer = self.transfer;
                #[cfg(feature = "colour")]
                let colour_plan = self.colour_plan;
                let (w, h) = normalized.image().dimensions();
                let len = (w as usize)
                    .checked_mul(h as usize)
                    .and_then(|px| px.checked_mul(3))
                    .ok_or_else(|| Error::InvalidInput("RGB output dimensions overflow".into()))?;
                let mut dst: Vec<u8> = fornax_large_alloc::zeroed_samples(len).map_err(|e| {
                    Error::InvalidInput(format!("RGB output allocation failed: {e}").into())
                })?;
                let plan = self
                    .demosaic
                    .demosaic(normalized.image(), meta.bayer_pattern)?;
                plan.render_into_mapped(&mut dst, |src, out| {
                    op.apply_row(src);
                    #[cfg(feature = "colour")]
                    if let Some(ref cp) = colour_plan {
                        let _ = cp.convert_slice_f32(src);
                    }
                    transfer.encode_slice(src);
                    quantize_slice_u8(src, out);
                })?;
                let rgb = RgbImage::from_raw(w, h, dst)
                    .expect("quantized buffer dimensions match mosaic");
                fornax_tiff::image::TiffImage::U8(fornax_tiff::image::TypedTiffImage::Rgb(rgb))
            }
            OutputDepth::U16 => {
                let meta = self.decoder.process_metadata()?;
                let normalized = self
                    .decoder
                    .raw_mosaic()?
                    .crop_and_normalize::<f32>(meta.active_area, &meta.levels)?;
                let op = resolve_color_op(
                    &meta.color_calibration,
                    self.white_balance,
                    self.output_color,
                )
                .cast::<f32>()?;
                let transfer = self.transfer;
                #[cfg(feature = "colour")]
                let colour_plan = self.colour_plan;
                let (w, h) = normalized.image().dimensions();
                let len = (w as usize)
                    .checked_mul(h as usize)
                    .and_then(|px| px.checked_mul(3))
                    .ok_or_else(|| Error::InvalidInput("RGB output dimensions overflow".into()))?;
                let mut dst: Vec<u16> = fornax_large_alloc::zeroed_samples(len).map_err(|e| {
                    Error::InvalidInput(format!("RGB output allocation failed: {e}").into())
                })?;
                let plan = self
                    .demosaic
                    .demosaic(normalized.image(), meta.bayer_pattern)?;
                plan.render_into_mapped(&mut dst, |src, out| {
                    op.apply_row(src);
                    #[cfg(feature = "colour")]
                    if let Some(ref cp) = colour_plan {
                        let _ = cp.convert_slice_f32(src);
                    }
                    transfer.encode_slice(src);
                    quantize_slice_u16(src, out);
                })?;
                let rgb = RgbImage::from_raw(w, h, dst)
                    .expect("quantized buffer dimensions match mosaic");
                fornax_tiff::image::TiffImage::U16(fornax_tiff::image::TypedTiffImage::Rgb(rgb))
            }
            OutputDepth::F32 => fornax_tiff::image::TiffImage::F32(
                fornax_tiff::image::TypedTiffImage::Rgb(self.run::<f32>()?),
            ),
        };
        let file = std::fs::File::create(path.as_ref())?;
        let writer = fornax_tiff::writer::TiffWriter::new(std::io::BufWriter::new(file))?;
        writer.write_image(&tiff_img, &fornax_tiff::writer::TiffWriteOptions::default())?;
        Ok(())
    }
}

#[cfg(feature = "colour")]
fn apply_colour_plan_row<T: RawFloat>(plan: &ConversionPlan, row: &mut [T]) {
    for px in row.as_chunks_mut::<3>().0 {
        let Some(r) = num_traits::cast::<T, f64>(px[0]) else {
            continue;
        };
        let Some(g) = num_traits::cast::<T, f64>(px[1]) else {
            continue;
        };
        let Some(b) = num_traits::cast::<T, f64>(px[2]) else {
            continue;
        };
        let out = plan.convert([r, g, b]);
        if let (Some(r_out), Some(g_out), Some(b_out)) = (
            num_traits::cast::<f64, T>(out[0]),
            num_traits::cast::<f64, T>(out[1]),
            num_traits::cast::<f64, T>(out[2]),
        ) {
            px[0] = r_out;
            px[1] = g_out;
            px[2] = b_out;
        }
    }
}
