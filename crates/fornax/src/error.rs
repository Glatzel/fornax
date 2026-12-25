//! Top-level error type for [`fornax`](crate).

use mischief_api::IDiagnosis;

/// Unified error returned by high-level [`fornax`](crate) builders and
/// [`IOperator`](crate::IOperator) chains.
#[derive(Debug, IDiagnosis)]
#[diagnosis(display, error)]
#[non_exhaustive]
pub enum Error {
    /// Invalid caller input or configuration.
    #[diagnosis(description = "invalid input: {0}")]
    InvalidInput(Box<str>),
    /// Filesystem or stream I/O failure.
    #[diagnosis(transparent(foreign))]
    Io(#[diagnosis(from)] std::io::Error),
    /// Codec decode or encode failure.
    #[diagnosis(transparent)]
    Codec(#[diagnosis(from)] fornax_codec::CodecError),
    /// Colour-space or conversion-graph failure.
    #[cfg(feature = "colour")]
    #[diagnosis(transparent)]
    Colour(#[diagnosis(from)] fornax_colour::ColourError),
    /// ISO-BMFF container parsing failure.
    #[diagnosis(transparent)]
    Bmff(#[diagnosis(from)] fornax_bmff::BmffError),
    /// RAW decode, preprocess, demosaic, or color-pipeline failure.
    #[cfg(feature = "raw")]
    #[diagnosis(transparent)]
    Raw(#[diagnosis(from)] fornax_raw::RawError),
    /// Low-level TIFF container failure.
    #[cfg(feature = "tiff-io")]
    #[diagnosis(transparent)]
    Tiff(#[diagnosis(from)] fornax_tiff::TiffError),
    /// High-level TIFF image read/write failure.
    #[cfg(feature = "tiff-io")]
    #[diagnosis(transparent)]
    TiffIo(#[diagnosis(from)] fornax_tiff::image::TiffIoError),
}
