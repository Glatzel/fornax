use mischief_api::IDiagnosis;

/// A bounded BMFF parsing failure.
#[derive(Debug, IDiagnosis)]
#[diagnosis(display, error)]
pub enum BmffError {
    /// The byte stream or box layout is malformed.
    #[diagnosis(
        description = "invalid BMFF input: {0}",
        code = "fornax::bmff::invalid_input"
    )]
    InvalidInput(Box<str>),
    /// A configured parser limit was exceeded.
    #[diagnosis(
        description = "BMFF limit exceeded: {0}",
        code = "fornax::bmff::limit_exceeded"
    )]
    LimitExceeded(Box<str>),
}
