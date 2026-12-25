use mischief_api::IDiagnosis;

#[derive(Clone, Debug, IDiagnosis, PartialEq, Eq)]
#[diagnosis(display, error)]
pub enum RawValidationError {
    #[diagnosis(description = "invalid decoded RAW image")]
    InvalidImage,
    #[diagnosis(description = "decoded RAW contains a non-finite sample")]
    NonFiniteSample,
}

#[derive(Clone, Debug, IDiagnosis, PartialEq, Eq)]
#[diagnosis(display, error)]
pub enum MetadataValidationError {
    #[diagnosis(description = "invalid RAW image geometry: {0}")]
    InvalidGeometry(Box<str>),
    #[diagnosis(description = "invalid active area: {0}")]
    InvalidActiveArea(Box<str>),
    #[diagnosis(description = "invalid default crop: {0}")]
    InvalidDefaultCrop(Box<str>),
    #[diagnosis(description = "invalid RAW levels: {0}")]
    InvalidLevels(Box<str>),
}

/// A failure while processing RAW image data.
///
/// # Examples
///
/// ```
/// use fornax_raw::{PreprocessError, RawError};
///
/// let error: RawError = PreprocessError::EmptyImage;
/// assert_eq!(error.to_string(), "image dimensions must not be zero");
/// ```
#[derive(Clone, Debug, IDiagnosis, PartialEq, Eq)]
#[diagnosis(display, error)]
#[non_exhaustive]
pub enum RawError {
    #[diagnosis(description = "invalid RAW input: {0}")]
    InvalidInput(Box<str>),
    #[diagnosis(description = "unsupported Bayer pattern: {0}")]
    UnsupportedPattern(Box<str>),
    #[diagnosis(description = "unsupported RAW format or layout: {0}")]
    Unsupported(Box<str>),
    #[diagnosis(description = "decoder backend failure: {0}")]
    Backend(Box<str>),
    #[diagnosis(transparent)]
    InvalidMetadata(#[diagnosis(from)] MetadataValidationError),
    #[diagnosis(transparent)]
    InvalidOutput(#[diagnosis(from)] RawValidationError),
    Other(#[diagnosis(description)] Box<str>),
    #[diagnosis(description = "image dimensions must not be zero")]
    EmptyImage,
    #[diagnosis(
        description = "image dimensions {width}x{height} exceed the platform address space"
    )]
    ImageTooLarge {
        width: usize,
        height: usize,
    },
    #[diagnosis(
        description = "image has {actual} samples but dimensions require at least {expected}"
    )]
    InvalidSampleCount {
        expected: usize,
        actual: usize,
    },
    #[diagnosis(description = "black-level pattern must not be empty")]
    InvalidBlackPattern,
    #[diagnosis(
        description = "black_delta_h length {actual} does not match image width {expected}"
    )]
    BlackDeltaWidthMismatch {
        expected: usize,
        actual: usize,
    },
    #[diagnosis(
        description = "black_delta_v length {actual} does not match image height {expected}"
    )]
    BlackDeltaHeightMismatch {
        expected: usize,
        actual: usize,
    },
    #[diagnosis(description = "invalid color transform: {0}")]
    InvalidColorTransform(Box<str>),
    #[diagnosis(description = "unsupported decoder operation: {operation}")]
    WriteUnsupported {
        operation: Box<str>,
    },
    #[diagnosis(description = "{operation} failed: {detail}")]
    WriteIo {
        operation: Box<str>,
        detail: Box<str>,
    },
    #[diagnosis(description = "invalid DNG metadata: {detail}")]
    WriteInvalidMetadata {
        detail: Box<str>,
    },
}

/// Decode-stage failure.
pub type DecodeError = RawError;
/// Preprocess-stage failure.
pub type PreprocessError = RawError;
/// Demosaic-stage failure.
pub type DemosaicError = RawError;
/// Post-process-stage failure.
pub type PostProcessError = RawError;

#[cfg(test)]
mod tests {
    use mischief_api::{IDiagnosis, IIntoDiagnosis};

    use super::*;

    #[test]
    fn raw_error_exposes_transparent_metadata() {
        let metadata = MetadataValidationError::InvalidGeometry("zero width".into());
        let error = RawError::from(metadata);
        assert_eq!(error.code(), None);
        assert_eq!(error.to_string(), "invalid RAW image geometry: zero width");

        let report = mischief::Report::new(error.into_diagnosis());
        assert_eq!(
            report.error().description(),
            "invalid RAW image geometry: zero width"
        );
    }

    #[test]
    fn raw_error_other_uses_field_description() {
        let error = RawError::Other("custom failure".into());
        assert_eq!(error.code(), None);
        assert_eq!(error.to_string(), "custom failure");
    }
}
