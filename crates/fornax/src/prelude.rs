//! Ergonomic high-level imports for [`fornax`](crate).

#[cfg(feature = "colour")]
pub use fornax_colour::{
    ChromaticAdaptationTransform, ColourFloat, ColourNode, ConversionGraph, ConversionPlan,
    Illuminant, MermaidDirection, MermaidOptions, RgbSpace, RouteFormat,
};
pub use fornax_core::{MonoImage, MultiPlaneImage, Rect, RgbImage, RgbaImage, UvImage};
pub use fornax_io::{ByteOrder, ByteSource};
#[cfg(feature = "raw")]
pub use fornax_raw::demosaic::Demosaic as DemosaicAlgorithm;
#[cfg(feature = "raw")]
pub use fornax_raw::metadata::WhiteSpec;
#[cfg(feature = "raw")]
pub use fornax_raw::postprocessor::OutputColorSpace;
#[cfg(feature = "raw")]
pub use fornax_raw::{
    BayerPattern, CroppedMosaic, NormalizedMosaic, ProcessMetadata, RawFormat, RawMosaic,
};

#[cfg(feature = "raw")]
pub use crate::develop::DevelopBuilder;
pub use crate::error::Error;
pub use crate::frame::Frame;
pub use crate::operator::{IOperator, IOperatorExt};
pub use crate::ops;
#[cfg(feature = "raw")]
pub use crate::presets::RawDevelop;
pub use crate::transfer::{OutputDepth, TransferFunction};
