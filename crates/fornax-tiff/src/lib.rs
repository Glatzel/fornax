//! Generic TIFF container support used by Fornax RAW decoders.

use std::collections::BTreeMap;

pub use fornax_io::{ByteOrder, ByteSource};
use mischief_api::IDiagnosis;

pub mod constants;
#[cfg(feature = "image-io")]
pub mod image;
mod parser;
#[cfg(feature = "raster")]
pub mod raster;
#[cfg(feature = "image-io")]
mod reader;
#[cfg(feature = "image-io")]
mod simd;
pub mod value;
pub mod writer;

pub use parser::TiffLimits;
pub use value::{Tag, Value};

/// Owned or memory-mapped backing storage for parsed TIFF bytes.
pub type TiffSource = ByteSource;

/// A TIFF image file directory.
pub type Directory = BTreeMap<Tag, Value>;

/// Read-only lookup over TIFF directory metadata.
pub trait DirectoryLookup {
    /// Returns the value associated with `tag`.
    fn get(&self, tag: &Tag) -> Option<&Value>;

    /// Returns whether `tag` is present.
    fn contains_key(&self, tag: &Tag) -> bool;
}

impl DirectoryLookup for Directory {
    fn get(&self, tag: &Tag) -> Option<&Value> { Self::get(self, tag) }

    fn contains_key(&self, tag: &Tag) -> bool { Self::contains_key(self, tag) }
}

/// Parsed TIFF directories and their source bytes.
#[derive(Clone, Debug)]
pub struct ParsedTiff {
    pub directories: Vec<Directory>,
    pub source: TiffSource,
}

impl ParsedTiff {
    /// Returns the first TIFF image file directory.
    pub fn root(&self) -> &Directory { &self.directories[0] }

    /// Returns the TIFF container byte order declared in the file header.
    pub fn byte_order(&self) -> ByteOrder {
        match self.source.get(..2) {
            Some(b"MM") => ByteOrder::Big,
            _ => ByteOrder::Little,
        }
    }
}

/// TIFF parsing or writing failure.
#[derive(Clone, Debug, Eq, IDiagnosis, PartialEq)]
#[diagnosis(display, error)]
pub struct TiffError(#[diagnosis(description)] Box<str>);

impl TiffError {
    pub(crate) fn new(detail: impl Into<Box<str>>) -> Self { Self(detail.into()) }
}

/// Parses classic TIFF or BigTIFF directories.
pub fn parse(source: &[u8]) -> Result<ParsedTiff, TiffError> {
    parse_source(TiffSource::from_vec(source.to_vec()))
}

/// Parses classic TIFF or BigTIFF directories from owned source storage.
pub fn parse_source(source: TiffSource) -> Result<ParsedTiff, TiffError> {
    parser::parse_source(source)
}

/// Parses classic TIFF or BigTIFF directories from owned source storage with
/// explicit traversal limits.
pub fn parse_source_with_limits(
    source: TiffSource,
    limits: &TiffLimits,
) -> Result<ParsedTiff, TiffError> {
    parser::parse_source_with_limits(source, limits)
}

/// Parses one classic-TIFF image file directory at an absolute offset.
///
/// `offset_correction` is added to every out-of-line value and child-IFD
/// offset. Use zero when offsets are absolute file offsets, or the negative
/// source offset when `source` is an extracted sub-buffer whose values still
/// point into the original container.
pub fn parse_ifd_at(
    source: &[u8],
    offset: u64,
    byte_order: ByteOrder,
    offset_correction: i64,
) -> Result<Directory, TiffError> {
    parser::parse_ifd_at(source, offset, byte_order, offset_correction)
}
