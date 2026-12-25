//! Reusable compound operators built from atomic [`ops`].

use std::path::{Path, PathBuf};

use fornax_core::RgbImage;
use fornax_raw::demosaic::Demosaic;
use fornax_raw::metadata::WhiteSpec;
use fornax_raw::postprocessor::OutputColorSpace;
use fornax_raw::{ProcessMetadata, RawFloat};

use crate::frame::Frame;
use crate::operator::{IOperator, IOperatorExt};
use crate::transfer::TransferFunction;
use crate::{Error, ops};

/// Reusable, optionally `serde`-serializable RAW development operator
/// composed from atomic [`ops`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RawDevelop {
    /// Bayer demosaicing algorithm and options.
    pub demosaic: Demosaic,
    /// Optional white-point override (`None` = camera as-shot).
    pub white_balance: Option<WhiteSpec>,
    /// Target output color space.
    pub output_color: OutputColorSpace,
    /// Output transfer function (OETF).
    pub transfer: TransferFunction,
}

impl RawDevelop {
    /// Creates a [`RawDevelop`] operator with default settings (`RCD`, as-shot
    /// white balance, camera-native `Raw`, linear transfer).
    pub const fn new() -> Self {
        Self {
            demosaic: Demosaic::rcd(),
            white_balance: None,
            output_color: OutputColorSpace::Raw,
            transfer: TransferFunction::Linear,
        }
    }

    /// Sets the demosaic algorithm.
    pub const fn with_demosaic(mut self, demosaic: Demosaic) -> Self {
        self.demosaic = demosaic;
        self
    }

    /// Sets an explicit white-balance override.
    pub const fn with_white_balance(mut self, white_balance: WhiteSpec) -> Self {
        self.white_balance = Some(white_balance);
        self
    }

    /// Sets the target output color space.
    pub const fn with_output_color(mut self, output_color: OutputColorSpace) -> Self {
        self.output_color = output_color;
        self
    }

    /// Sets the output transfer function.
    pub const fn with_transfer(mut self, transfer: TransferFunction) -> Self {
        self.transfer = transfer;
        self
    }

    /// Executes this operator at explicit floating-point precision `T`.
    pub fn apply_as<T: RawFloat + Send + Sync>(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<Frame<RgbImage<T>, ProcessMetadata>, Error> {
        let pipeline = ops::DecodeRaw
            .then(ops::CropCast::<T>::new())
            .then(ops::NormalizeLevels)
            .then(ops::Demosaic::new(self.demosaic))
            .then(ops::WhiteBalance::maybe(self.white_balance))
            .then(ops::ColorConvert::to(self.output_color))
            .then(ops::EncodeOetf::new(self.transfer))
            .then(ops::Render);
        pipeline.apply(path.as_ref())
    }
}

impl IOperator<&Path> for RawDevelop {
    type Output = Frame<RgbImage<f32>, ProcessMetadata>;
    type Error = Error;

    fn apply(&self, path: &Path) -> Result<Self::Output, Self::Error> { self.apply_as::<f32>(path) }
}

impl IOperator<PathBuf> for RawDevelop {
    type Output = Frame<RgbImage<f32>, ProcessMetadata>;
    type Error = Error;

    fn apply(&self, path: PathBuf) -> Result<Self::Output, Self::Error> {
        self.apply_as::<f32>(path)
    }
}

impl IOperator<&str> for RawDevelop {
    type Output = Frame<RgbImage<f32>, ProcessMetadata>;
    type Error = Error;

    fn apply(&self, path: &str) -> Result<Self::Output, Self::Error> { self.apply_as::<f32>(path) }
}
