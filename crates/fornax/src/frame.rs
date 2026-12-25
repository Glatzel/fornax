//! Data-plus-metadata packet flowing through [`IOperator`]
//! pipelines.

use crate::IOperator;

#[cfg(feature = "raw")]
type DefaultMeta = fornax_raw::ProcessMetadata;
#[cfg(not(feature = "raw"))]
type DefaultMeta = ();

/// Image or raster payload paired with its traveling metadata.
///
/// Carrying data and metadata together lets operators compose cleanly via
/// [`Frame::apply`] and [`IOperatorExt::then`](crate::IOperatorExt::then)
/// without manually shuttling separate metadata arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame<D, M = DefaultMeta> {
    /// Primary image or intermediate buffer.
    pub data: D,
    /// Associated metadata traveling alongside `data`.
    pub meta: M,
}

impl<D, M> Frame<D, M> {
    /// Pairs `data` with `meta`.
    pub const fn new(data: D, meta: M) -> Self { Self { data, meta } }

    /// Borrows the payload.
    pub const fn data(&self) -> &D { &self.data }

    /// Mutably borrows the payload.
    pub const fn data_mut(&mut self) -> &mut D { &mut self.data }

    /// Borrows the metadata.
    pub const fn meta(&self) -> &M { &self.meta }

    /// Mutably borrows the metadata.
    pub const fn meta_mut(&mut self) -> &mut M { &mut self.meta }

    /// Consumes the frame and returns the payload.
    pub fn into_data(self) -> D { self.data }

    /// Consumes the frame and returns `(data, meta)`.
    pub fn into_parts(self) -> (D, M) { (self.data, self.meta) }

    /// Returns a frame borrowing both `data` and `meta` for non-destructive
    /// branching.
    pub const fn as_ref(&self) -> Frame<&D, &M> {
        Frame {
            data: &self.data,
            meta: &self.meta,
        }
    }

    /// Maps the payload while preserving `meta`.
    pub fn map_data<D2>(self, f: impl FnOnce(D) -> D2) -> Frame<D2, M> {
        Frame {
            data: f(self.data),
            meta: self.meta,
        }
    }

    /// Maps the metadata while preserving `data`.
    pub fn map_meta<M2>(self, f: impl FnOnce(M) -> M2) -> Frame<D, M2> {
        Frame {
            data: self.data,
            meta: f(self.meta),
        }
    }

    /// Applies an [`IOperator`] to this frame.
    pub fn apply<O: IOperator<Self>>(self, op: &O) -> Result<O::Output, O::Error> { op.apply(self) }
}
