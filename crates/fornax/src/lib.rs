//! High-level, composable Rust image-processing facade over the Fornax crates.
//!
//! - [`develop()`]: fluent one-shot RAW development and export.
//! - [`Frame`] and [`IOperator`] / [`IOperatorExt`]: zero-overhead static
//!   operator composition (`.then(...)`, `.tap(...)`) with compile-time
//!   demosaic, color, and OETF fusion.
//! - Uniform low-level re-exports: [`io`], [`core`], [`bmff`], [`codec`],
//!   `colour` (with `colour` feature), [`large_alloc`], [`tiff`], and [`raw`].

pub use fornax_bmff as bmff;
pub use fornax_codec as codec;
#[cfg(feature = "colour")]
pub use fornax_colour as colour;
pub use fornax_core as core;
pub use fornax_io as io;
pub use fornax_large_alloc as large_alloc;
#[cfg(feature = "raw")]
pub use fornax_raw as raw;
#[cfg(feature = "tiff-io")]
pub use fornax_tiff as tiff;

#[cfg(feature = "raw")]
pub mod develop;
pub mod error;
pub mod frame;
pub mod operator;
pub mod ops;
pub mod prelude;
#[cfg(feature = "raw")]
pub mod presets;
mod simd;
pub mod transfer;

pub use error::Error;
pub use frame::Frame;
pub use operator::{IOperator, IOperatorExt};

/// Opens a RAW file at `path` and returns a fluent
/// [`DevelopBuilder`](develop::DevelopBuilder).
#[cfg(feature = "raw")]
pub fn develop(path: impl AsRef<std::path::Path>) -> Result<develop::DevelopBuilder, Error> {
    develop::DevelopBuilder::open(path)
}
