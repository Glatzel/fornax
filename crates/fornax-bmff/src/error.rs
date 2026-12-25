use mischief_api::IDiagnosis;

/// A bounded BMFF parsing failure.
#[derive(Clone, Debug, Eq, IDiagnosis, PartialEq)]
#[diagnosis(display, error)]
#[non_exhaustive]
pub enum BmffError {
    /// The byte stream or box layout is malformed.
    #[diagnosis(description = "invalid BMFF input: {0}")]
    InvalidInput(Box<str>),
    /// A configured parser limit was exceeded.
    #[diagnosis(description = "BMFF limit exceeded: {0}")]
    LimitExceeded(Box<str>),
}
