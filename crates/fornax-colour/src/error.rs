//! Error types for [`fornax_colour`](crate).

use mischief_api::IDiagnosis;

/// Error returned by colour-space, graph-routing, and conversion operations.
///
/// # Examples
///
/// ```
/// use fornax_colour::ColourError;
///
/// let err = ColourError::UnknownNode("UnknownSpace".into());
/// assert_eq!(
///     err.to_string(),
///     "unknown colour space or node 'UnknownSpace'"
/// );
/// ```
#[derive(Clone, Debug, Eq, IDiagnosis, PartialEq)]
#[diagnosis(display, error)]
#[non_exhaustive]
pub enum ColourError {
    /// No path connects `source` and `target` in the conversion graph.
    #[diagnosis(description = "no conversion path from '{source}' to '{target}'")]
    NoConversionPath {
        /// Requested source node label.
        source: Box<str>,
        /// Requested target node label.
        target: Box<str>,
    },

    /// A node name could not be parsed into any known [`ColourNode`](crate::ColourNode).
    #[diagnosis(description = "unknown colour space or node '{0}'")]
    UnknownNode(Box<str>),

    /// A 3x3 matrix is singular or non-finite and cannot be inverted.
    #[diagnosis(description = "singular 3x3 matrix: {0}")]
    SingularMatrix(Box<str>),

    /// A colourimetry parameter (such as chromaticity or primaries) is invalid.
    #[diagnosis(description = "invalid colour parameter: {0}")]
    InvalidParameter(Box<str>),

    /// An interleaved RGB/tristimulus slice length is not divisible by 3.
    #[diagnosis(description = "interleaved sample slice length {len} is not a multiple of 3")]
    InvalidSliceLength {
        /// Actual slice length in scalar elements.
        len: usize,
    },
}
