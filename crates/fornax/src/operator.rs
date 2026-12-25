//! Composable operator trait and static combinators.

use crate::Error;
use crate::frame::Frame;

/// Unified interface for both atomic processing stages and reusable compound
/// operators.
pub trait IOperator<In> {
    /// Output type produced by this operator.
    type Output;
    /// Error type returned on failure.
    type Error;

    /// Executes the operator on `input`.
    fn apply(&self, input: In) -> Result<Self::Output, Self::Error>;
}

/// Extension combinators for statically composing [`IOperator`] values.
pub trait IOperatorExt: Sized {
    /// Chains `self` into `next`, producing a new reusable [`IOperator`].
    fn then<Next>(self, next: Next) -> Chain<Self, Next> {
        Chain {
            first: self,
            second: next,
        }
    }

    /// Observes the output of `self` without modifying or consuming it.
    fn tap<F>(self, f: F) -> Tap<Self, F> { Tap { inner: self, f } }

    /// Transforms the metadata of a [`Frame`] output while preserving its
    /// payload.
    fn map_meta<F>(self, f: F) -> MapMeta<Self, F> { MapMeta { inner: self, f } }
}

impl<T: Sized> IOperatorExt for T {}

/// Static composition of two operators (`first` followed by `second`).
#[derive(Clone, Copy, Debug)]
pub struct Chain<A, B> {
    /// First operator to execute.
    pub first: A,
    /// Second operator to execute on `first`'s output.
    pub second: B,
}

impl<In, A, B> IOperator<In> for Chain<A, B>
where
    A: IOperator<In>,
    B: IOperator<A::Output>,
    A::Error: Into<Error>,
    B::Error: Into<Error>,
{
    type Output = B::Output;
    type Error = Error;

    fn apply(&self, input: In) -> Result<Self::Output, Self::Error> {
        let mid = self.first.apply(input).map_err(Into::into)?;
        self.second.apply(mid).map_err(Into::into)
    }
}

/// Non-destructive inspection combinator created by [`IOperatorExt::tap`].
#[derive(Clone, Copy, Debug)]
pub struct Tap<O, F> {
    /// Wrapped operator.
    pub inner: O,
    /// Inspection callback.
    pub f: F,
}

impl<In, O, F> IOperator<In> for Tap<O, F>
where
    O: IOperator<In>,
    F: Fn(&O::Output),
{
    type Output = O::Output;
    type Error = O::Error;

    fn apply(&self, input: In) -> Result<Self::Output, Self::Error> {
        let out = self.inner.apply(input)?;
        (self.f)(&out);
        Ok(out)
    }
}

/// Metadata-mapping combinator created by [`IOperatorExt::map_meta`].
#[derive(Clone, Copy, Debug)]
pub struct MapMeta<O, F> {
    /// Wrapped operator.
    pub inner: O,
    /// Metadata mapping function.
    pub f: F,
}

impl<In, D, M, M2, O, F> IOperator<In> for MapMeta<O, F>
where
    O: IOperator<In, Output = Frame<D, M>>,
    F: Fn(M) -> M2,
{
    type Output = Frame<D, M2>;
    type Error = O::Error;

    fn apply(&self, input: In) -> Result<Self::Output, Self::Error> {
        let out = self.inner.apply(input)?;
        Ok(out.map_meta(&self.f))
    }
}

/// No-op identity operator.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Identity;

impl<In> IOperator<In> for Identity {
    type Output = In;
    type Error = std::convert::Infallible;

    fn apply(&self, input: In) -> Result<Self::Output, Self::Error> { Ok(input) }
}
