//! Sealed floating-point scalar abstraction ([`ColourFloat`]) enabling
//! end-to-end generic colourimetry in `f32`, `f64`, and future `f128`.
//!
//! # Max-precision `f128` design
//!
//! All standard constants (illuminants, RGB primaries, chromatic adaptation
//! matrices, Oklab matrices, and transfer-function breakpoints) are constructed
//! from exact `i128` ratios via [`ColourFloat::from_ratio`] rather than `f64`
//! literals. When Rust stabilizes `f128` (IEEE 754 binary128, 113-bit
//! significand, ~34 decimal digits), an opt-in `f128` feature can implement
//! [`ColourFloat`] for `f128` and evaluate every matrix, inverse, and
//! non-linear transform at full 128-bit precision with zero `f64` truncation.

use std::fmt;
use std::ops::{Add, Div, Mul, Neg, Sub};
use std::sync::OnceLock;

use crate::graph::ConversionGraph;

#[allow(
    private_interfaces,
    reason = "Sealed is pub(crate) while ColourFloat is pub; CompiledStage is crate-internal"
)]
pub(crate) mod sealed {
    use crate::graph::CompiledStage;
    use crate::math::Mat3;

    pub trait Sealed: Sized {
        fn apply_matrix_slice_simd(m: &Mat3<Self>, samples: &mut [Self]);
        fn execute_stages_chunk_simd(stages: &[CompiledStage<Self>], chunk: &mut [Self]);
    }

    impl Sealed for f32 {
        #[inline]
        fn apply_matrix_slice_simd(m: &Mat3<Self>, samples: &mut [Self]) {
            crate::simd::apply_matrix_slice_f32(m, samples);
        }

        #[inline]
        fn execute_stages_chunk_simd(stages: &[CompiledStage<Self>], chunk: &mut [Self]) {
            crate::simd::execute_stages_chunk_f32(stages, chunk);
        }
    }

    impl Sealed for f64 {
        #[inline]
        fn apply_matrix_slice_simd(m: &Mat3<Self>, samples: &mut [Self]) {
            crate::simd::apply_matrix_slice_f64(m, samples);
        }

        #[inline]
        fn execute_stages_chunk_simd(stages: &[CompiledStage<Self>], chunk: &mut [Self]) {
            crate::simd::execute_stages_chunk_f64(stages, chunk);
        }
    }
}

static DEFAULT_GRAPH_F32: OnceLock<ConversionGraph<f32>> = OnceLock::new();
static DEFAULT_GRAPH_F64: OnceLock<ConversionGraph<f64>> = OnceLock::new();

/// Sealed floating-point scalar supported by `fornax-colour` (`f32` and `f64`,
/// extensible to `f128` in the future).
///
/// # Examples
///
/// ```
/// use fornax_colour::ColourFloat;
///
/// let half_f32 = f32::from_ratio(1, 2);
/// let half_f64 = f64::from_ratio(1, 2);
/// assert!((half_f32 - 0.5).abs() < 1e-6);
/// assert!((half_f64 - 0.5).abs() < 1e-12);
/// ```
pub trait ColourFloat:
    sealed::Sealed
    + Copy
    + PartialEq
    + PartialOrd
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
    + Neg<Output = Self>
    + fmt::Debug
    + fmt::Display
    + Send
    + Sync
    + 'static
{
    /// Additive identity (`0.0`).
    const ZERO: Self;
    /// Multiplicative identity (`1.0`).
    const ONE: Self;
    /// Determinant singularity threshold for [`mat3_inv`](crate::mat3_inv).
    const EPSILON_DET: Self;
    /// Near-zero guard for division and achromatic checks.
    const EPSILON_ZERO: Self;
    /// Archimedes' constant `π`.
    const PI: Self;

    /// Constructs `num / den` directly in `Self` precision without `f64`
    /// intermediate rounding.
    fn from_ratio(num: i128, den: i128) -> Self;

    /// Converts an `i32` integer to `Self`.
    fn from_i32(value: i32) -> Self;

    /// Converts an `f64` literal or external parameter to `Self`.
    fn from_f64(value: f64) -> Self;

    /// Converts `self` to `f64` (primarily for display or mixed-precision
    /// interop).
    fn to_f64(self) -> f64;

    /// Returns canonical bit representation for `Eq` and `Hash` (`-0.0` maps to
    /// `+0.0`).
    fn to_canonical_bits(self) -> u128;

    /// Truncates `floor(self)` to `i32`.
    fn to_i32_floor(self) -> i32;

    /// Absolute value `|self|`.
    fn abs(self) -> Self;
    /// Sign of `self` (`1.0`, `-1.0`, or `NaN`).
    fn signum(self) -> Self;
    /// Square root.
    fn sqrt(self) -> Self;
    /// Cube root.
    fn cbrt(self) -> Self;
    /// Real power `self^exp`.
    fn powf(self, exp: Self) -> Self;
    /// Integer power `self^exp`.
    fn powi(self, exp: i32) -> Self;
    /// Natural logarithm.
    fn ln(self) -> Self;
    /// Base-2 logarithm.
    fn log2(self) -> Self;
    /// Natural exponential `e^self`.
    fn exp(self) -> Self;
    /// Sine (radians).
    fn sin(self) -> Self;
    /// Cosine (radians).
    fn cos(self) -> Self;
    /// Four-quadrant arctangent `atan2(self, other)`.
    fn atan2(self, other: Self) -> Self;
    /// Euclidean hypotenuse `sqrt(self^2 + other^2)`.
    fn hypot(self, other: Self) -> Self;
    /// Largest integer `<= self`.
    fn floor(self) -> Self;
    /// Euclidean remainder in `[0, rhs)`.
    fn rem_euclid(self, rhs: Self) -> Self;
    /// Minimum of `self` and `other`.
    fn min(self, other: Self) -> Self;
    /// Maximum of `self` and `other`.
    fn max(self, other: Self) -> Self;
    /// Clamps `self` to `[min, max]`.
    fn clamp(self, min: Self, max: Self) -> Self;
    /// Fused multiply-add `self * a + b`.
    fn mul_add(self, a: Self, b: Self) -> Self;
    /// Degrees to radians.
    fn to_radians(self) -> Self;
    /// Radians to degrees.
    fn to_degrees(self) -> Self;
    /// Returns `true` when `self` is neither `NaN` nor infinite.
    fn is_finite(self) -> bool;

    /// Returns the lazily initialized default [`ConversionGraph`] for `Self`.
    fn default_graph() -> &'static ConversionGraph<Self>;
}

impl ColourFloat for f32 {
    const ZERO: Self = 0.0;
    const ONE: Self = 1.0;
    const EPSILON_DET: Self = 1.0e-6;
    const EPSILON_ZERO: Self = 1.0e-7;
    const PI: Self = std::f32::consts::PI;

    #[inline]
    fn from_ratio(num: i128, den: i128) -> Self { (num as Self) / (den as Self) }
    #[inline]
    fn from_i32(value: i32) -> Self { value as Self }
    #[inline]
    fn from_f64(value: f64) -> Self { value as Self }
    #[inline]
    fn to_f64(self) -> f64 { f64::from(self) }
    #[inline]
    fn to_canonical_bits(self) -> u128 {
        let canonical = if self == 0.0 { 0.0_f32 } else { self };
        u128::from(canonical.to_bits())
    }
    #[inline]
    fn to_i32_floor(self) -> i32 { self.floor() as i32 }

    #[inline]
    fn abs(self) -> Self { self.abs() }
    #[inline]
    fn signum(self) -> Self { self.signum() }
    #[inline]
    fn sqrt(self) -> Self { self.sqrt() }
    #[inline]
    fn cbrt(self) -> Self { self.cbrt() }
    #[inline]
    fn powf(self, exp: Self) -> Self { self.powf(exp) }
    #[inline]
    fn powi(self, exp: i32) -> Self { self.powi(exp) }
    #[inline]
    fn ln(self) -> Self { self.ln() }
    #[inline]
    fn log2(self) -> Self { self.log2() }
    #[inline]
    fn exp(self) -> Self { self.exp() }
    #[inline]
    fn sin(self) -> Self { self.sin() }
    #[inline]
    fn cos(self) -> Self { self.cos() }
    #[inline]
    fn atan2(self, other: Self) -> Self { self.atan2(other) }
    #[inline]
    fn hypot(self, other: Self) -> Self { self.hypot(other) }
    #[inline]
    fn floor(self) -> Self { self.floor() }
    #[inline]
    fn rem_euclid(self, rhs: Self) -> Self { self.rem_euclid(rhs) }
    #[inline]
    fn min(self, other: Self) -> Self { self.min(other) }
    #[inline]
    fn max(self, other: Self) -> Self { self.max(other) }
    #[inline]
    fn clamp(self, min: Self, max: Self) -> Self { self.clamp(min, max) }
    #[inline]
    fn mul_add(self, a: Self, b: Self) -> Self { self.mul_add(a, b) }
    #[inline]
    fn to_radians(self) -> Self { self.to_radians() }
    #[inline]
    fn to_degrees(self) -> Self { self.to_degrees() }
    #[inline]
    fn is_finite(self) -> bool { self.is_finite() }

    fn default_graph() -> &'static ConversionGraph<Self> {
        DEFAULT_GRAPH_F32.get_or_init(ConversionGraph::<Self>::new)
    }
}

impl ColourFloat for f64 {
    const ZERO: Self = 0.0;
    const ONE: Self = 1.0;
    const EPSILON_DET: Self = 1.0e-12;
    const EPSILON_ZERO: Self = 1.0e-15;
    const PI: Self = std::f64::consts::PI;

    #[inline]
    fn from_ratio(num: i128, den: i128) -> Self { (num as Self) / (den as Self) }
    #[inline]
    fn from_i32(value: i32) -> Self { f64::from(value) }
    #[inline]
    fn from_f64(value: f64) -> Self { value }
    #[inline]
    fn to_f64(self) -> f64 { self }
    #[inline]
    fn to_canonical_bits(self) -> u128 {
        let canonical = if self == 0.0 { 0.0_f64 } else { self };
        u128::from(canonical.to_bits())
    }
    #[inline]
    fn to_i32_floor(self) -> i32 { self.floor() as i32 }

    #[inline]
    fn abs(self) -> Self { self.abs() }
    #[inline]
    fn signum(self) -> Self { self.signum() }
    #[inline]
    fn sqrt(self) -> Self { self.sqrt() }
    #[inline]
    fn cbrt(self) -> Self { self.cbrt() }
    #[inline]
    fn powf(self, exp: Self) -> Self { self.powf(exp) }
    #[inline]
    fn powi(self, exp: i32) -> Self { self.powi(exp) }
    #[inline]
    fn ln(self) -> Self { self.ln() }
    #[inline]
    fn log2(self) -> Self { self.log2() }
    #[inline]
    fn exp(self) -> Self { self.exp() }
    #[inline]
    fn sin(self) -> Self { self.sin() }
    #[inline]
    fn cos(self) -> Self { self.cos() }
    #[inline]
    fn atan2(self, other: Self) -> Self { self.atan2(other) }
    #[inline]
    fn hypot(self, other: Self) -> Self { self.hypot(other) }
    #[inline]
    fn floor(self) -> Self { self.floor() }
    #[inline]
    fn rem_euclid(self, rhs: Self) -> Self { self.rem_euclid(rhs) }
    #[inline]
    fn min(self, other: Self) -> Self { self.min(other) }
    #[inline]
    fn max(self, other: Self) -> Self { self.max(other) }
    #[inline]
    fn clamp(self, min: Self, max: Self) -> Self { self.clamp(min, max) }
    #[inline]
    fn mul_add(self, a: Self, b: Self) -> Self { self.mul_add(a, b) }
    #[inline]
    fn to_radians(self) -> Self { self.to_radians() }
    #[inline]
    fn to_degrees(self) -> Self { self.to_degrees() }
    #[inline]
    fn is_finite(self) -> bool { self.is_finite() }

    fn default_graph() -> &'static ConversionGraph<Self> {
        DEFAULT_GRAPH_F64.get_or_init(ConversionGraph::<Self>::new)
    }
}
