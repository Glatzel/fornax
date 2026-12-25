//! Fluent one-shot RAW development builder (`fornax::develop`).

use std::path::Path;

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
        let plan = self
            .demosaic
            .demosaic(normalized.image(), meta.bayer_pattern)?;
        let rgb = plan.render_with(|row| {
            op.apply_row(row);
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
