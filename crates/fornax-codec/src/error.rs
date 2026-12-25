use mischief_api::IDiagnosis;

use crate::SampleBufferError;

/// Failure while decoding or encoding raw samples.
///
/// # Examples
///
/// ```
/// let error = fornax_codec::CodecError::InvalidInput("bad payload".into());
/// assert!(matches!(error, fornax_codec::CodecError::InvalidInput(_)));
/// ```
#[derive(Clone, Debug, Eq, IDiagnosis, PartialEq)]
#[diagnosis(display, error)]
#[non_exhaustive]
pub enum CodecError {
    /// The encoded payload or requested sample layout is malformed.
    InvalidInput(#[diagnosis(description)] Box<str>),
    /// The codec does not support the requested operation or layout.
    Unsupported(#[diagnosis(description)] Box<str>),
}

impl From<SampleBufferError> for CodecError {
    fn from(error: SampleBufferError) -> Self { invalid(error.to_string()) }
}

pub fn invalid<T>(detail: T) -> CodecError
where
    T: Into<Box<str>>,
{
    CodecError::InvalidInput(detail.into())
}
