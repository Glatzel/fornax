use mischief_api::IDiagnosis;

#[derive(Clone, Debug, IDiagnosis, PartialEq, Eq)]
#[diagnosis(display, error)]
pub enum RawValidationError {
    #[diagnosis(
        description = "invalid decoded RAW image",
        code = "fornax::raw::invalid_image"
    )]
    InvalidImage,
    #[diagnosis(
        description = "decoded RAW contains a non-finite sample",
        code = "fornax::raw::non_finite_sample"
    )]
    NonFiniteSample,
}

#[derive(Clone, Debug, IDiagnosis, PartialEq, Eq)]
#[diagnosis(display, error)]
pub enum MetadataValidationError {
    #[diagnosis(
        description = "invalid RAW image geometry: {0}",
        code = "fornax::raw::invalid_geometry"
    )]
    InvalidGeometry(Box<str>),
    #[diagnosis(
        description = "invalid active area: {0}",
        code = "fornax::raw::invalid_active_area"
    )]
    InvalidActiveArea(Box<str>),
    #[diagnosis(
        description = "invalid default crop: {0}",
        code = "fornax::raw::invalid_default_crop"
    )]
    InvalidDefaultCrop(Box<str>),
    #[diagnosis(
        description = "invalid RAW levels: {0}",
        code = "fornax::raw::invalid_levels"
    )]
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
pub enum RawError {
    #[diagnosis(
        description = "invalid RAW input: {0}",
        code = "fornax::raw::invalid_input"
    )]
    InvalidInput(Box<str>),
    #[diagnosis(
        description = "unsupported Bayer pattern: {0}",
        code = "fornax::raw::unsupported_pattern"
    )]
    UnsupportedPattern(Box<str>),
    #[diagnosis(
        description = "unsupported RAW format or layout: {0}",
        code = "fornax::raw::unsupported"
    )]
    Unsupported(Box<str>),
    #[diagnosis(
        description = "decoder backend failure: {0}",
        code = "fornax::raw::backend"
    )]
    Backend(Box<str>),
    #[diagnosis(transparent)]
    InvalidMetadata(#[diagnosis(from)] MetadataValidationError),
    #[diagnosis(transparent)]
    InvalidOutput(#[diagnosis(from)] RawValidationError),
    #[diagnosis(code = "fornax::raw::other")]
    Other(#[diagnosis(description)] Box<str>),
    #[diagnosis(
        description = "image dimensions must not be zero",
        code = "fornax::raw::empty_image"
    )]
    EmptyImage,
    #[diagnosis(
        description = "image dimensions {width}x{height} exceed the platform address space",
        code = "fornax::raw::image_too_large"
    )]
    ImageTooLarge { width: usize, height: usize },
    #[diagnosis(
        description = "image has {actual} samples but dimensions require at least {expected}",
        code = "fornax::raw::invalid_sample_count"
    )]
    InvalidSampleCount { expected: usize, actual: usize },
    #[diagnosis(
        description = "black-level pattern must not be empty",
        code = "fornax::raw::invalid_black_pattern"
    )]
    InvalidBlackPattern,
    #[diagnosis(
        description = "black_delta_h length {actual} does not match image width {expected}",
        code = "fornax::raw::black_delta_width_mismatch"
    )]
    BlackDeltaWidthMismatch { expected: usize, actual: usize },
    #[diagnosis(
        description = "black_delta_v length {actual} does not match image height {expected}",
        code = "fornax::raw::black_delta_height_mismatch"
    )]
    BlackDeltaHeightMismatch { expected: usize, actual: usize },
    #[diagnosis(
        description = "invalid color transform: {0}",
        code = "fornax::raw::invalid_color_transform"
    )]
    InvalidColorTransform(Box<str>),
    #[diagnosis(
        description = "unsupported decoder operation: {operation}",
        code = "fornax::raw::write_unsupported"
    )]
    WriteUnsupported { operation: Box<str> },
    #[diagnosis(
        description = "{operation} failed: {detail}",
        code = "fornax::raw::write_io"
    )]
    WriteIo {
        operation: Box<str>,
        detail: Box<str>,
    },
    #[diagnosis(
        description = "invalid DNG metadata: {detail}",
        code = "fornax::raw::write_invalid_metadata"
    )]
    WriteInvalidMetadata { detail: Box<str> },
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
    fn raw_error_exposes_code_and_transparent_metadata() {
        let metadata = MetadataValidationError::InvalidGeometry("zero width".into());
        let error = RawError::from(metadata);
        assert_eq!(error.code(), Some("fornax::raw::invalid_geometry"));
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
        assert_eq!(error.code(), Some("fornax::raw::other"));
        assert_eq!(error.to_string(), "custom failure");
    }
}
