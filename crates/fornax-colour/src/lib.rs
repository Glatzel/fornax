//! Pure-Rust colourimetry and automatic colour-conversion graph inspired by
//! [`colour-science/colour`](https://github.com/colour-science/colour).
//!
//! `fornax-colour` provides standard CIE illuminants, chromatic adaptation
//! transforms, RGB colourspaces and transfer functions, perceptual/cylindrical
//! colour models, and an automatic conversion graph ([`ConversionGraph`]) with
//! linear-matrix fusion and route printing ([`RouteFormat`]: Mermaid, Unicode,
//! ASCII, Short, Detailed, and Graphviz DOT).
//!
//! All math, graphs, and plans are generic over [`ColourFloat`] (`f32` and
//! `f64`, defaulting to `f64`), with constants constructed from exact `i128`
//! ratios so future `f128` support can achieve full quad precision without
//! `f64` truncation.
//!
//! # Examples
//!
//! ```
//! use fornax_colour::{ColourNode, RouteFormat, convert, describe_conversion_path};
//!
//! let oklab = convert([1.0, 0.0, 0.0], &ColourNode::srgb(), &ColourNode::oklab())?;
//! assert!((oklab[0] - 0.627955).abs() < 1e-4);
//!
//! let route = describe_conversion_path(
//!     &ColourNode::prophoto_rgb(),
//!     &ColourNode::srgb(),
//!     RouteFormat::Mermaid,
//! )?;
//! assert!(route.contains("flowchart LR"));
//! # Ok::<(), fornax_colour::ColourError>(())
//! ```

pub mod adaptation;
pub mod error;
pub mod graph;
pub mod illuminant;
pub mod math;
pub mod models;
pub mod rgb;
pub mod route;
pub mod scalar;
mod simd;
pub mod transfer;

pub use adaptation::{
    ChromaticAdaptationTransform, chromatic_adaptation, matrix_chromatic_adaptation,
};
pub use error::ColourError;
pub use graph::{
    ColourNode, ConversionGraph, ConversionPlan, ConversionStep, FusionGroup, NodeCategory,
    StepKind,
};
pub use illuminant::{Chromaticity, Illuminant, cct_to_xy, xy_to_cct};
pub use math::{
    IDENTITY_MAT3, Mat3, Vec3, identity_mat3, mat3_diag, mat3_inv, mat3_is_approx_identity,
    mat3_mul, mat3_mul_vec3, normalised_primary_matrix, spow,
};
pub use models::{
    YCbCrWeights, delta_e_cie1976, delta_e_cie2000, hsl_to_rgb, hsv_to_rgb, lab_to_lchab,
    lab_to_xyz, lchab_to_lab, lchuv_to_luv, lms_to_xyz, luv_to_lchuv, luv_to_xyz, oklab_to_oklch,
    oklab_to_xyz, oklch_to_oklab, rgb_to_hsl, rgb_to_hsv, rgb_to_ycbcr, ucs_to_xyz, xyy_to_xyz,
    xyz_to_lab, xyz_to_lms, xyz_to_luv, xyz_to_oklab, xyz_to_ucs, xyz_to_xyy, ycbcr_to_rgb,
};
pub use rgb::{
    RgbColourspaceSpec, RgbSpace, matrix_rgb_to_rgb, rgb_to_rgb, rgb_to_xyz, xyz_to_rgb,
};
pub use route::{MermaidDirection, MermaidOptions, RouteFormat};
pub use scalar::ColourFloat;
pub use transfer::TransferFunction;

/// Returns a reference to the shared lazily initialized default
/// [`ConversionGraph<T>`] for precision `T`.
///
/// # Examples
///
/// ```
/// use fornax_colour::default_graph_as;
///
/// assert!(default_graph_as::<f32>().edge_count() > 0);
/// ```
pub fn default_graph_as<T: ColourFloat>() -> &'static ConversionGraph<T> { T::default_graph() }

/// Returns a reference to the shared lazily initialized default
/// [`ConversionGraph<f64>`].
///
/// # Examples
///
/// ```
/// use fornax_colour::default_graph;
///
/// assert!(default_graph().edge_count() > 0);
/// ```
pub fn default_graph() -> &'static ConversionGraph<f64> { default_graph_as::<f64>() }

/// Plans the shortest conversion route between `source` and `target` on the
/// default [`ConversionGraph<T>`].
///
/// # Errors
///
/// Returns [`ColourError::NoConversionPath`] if no path connects `source` and
/// `target`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, plan_as};
///
/// let p = plan_as::<f32>(&ColourNode::srgb(), &ColourNode::lab_d65())?;
/// assert!(!p.steps().is_empty());
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn plan_as<T: ColourFloat>(
    source: &ColourNode<T>,
    target: &ColourNode<T>,
) -> Result<ConversionPlan<T>, ColourError> {
    default_graph_as::<T>().plan(source, target)
}

/// Plans the shortest conversion route between `source` and `target` on the
/// default [`ConversionGraph<f64>`].
///
/// # Errors
///
/// Returns [`ColourError::NoConversionPath`] if no path connects `source` and
/// `target`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, plan};
///
/// let p = plan(&ColourNode::srgb(), &ColourNode::lab_d65())?;
/// assert!(!p.steps().is_empty());
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn plan(
    source: &ColourNode<f64>,
    target: &ColourNode<f64>,
) -> Result<ConversionPlan<f64>, ColourError> {
    plan_as::<f64>(source, target)
}

/// Parses `source` and `target` node names and plans the shortest conversion
/// route on the default [`ConversionGraph<T>`].
///
/// # Errors
///
/// Returns [`ColourError::UnknownNode`] or [`ColourError::NoConversionPath`].
///
/// # Examples
///
/// ```
/// use fornax_colour::plan_str_as;
///
/// let p = plan_str_as::<f32>("ProPhoto RGB", "Oklch")?;
/// assert!(!p.steps().is_empty());
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn plan_str_as<T: ColourFloat>(
    source: &str,
    target: &str,
) -> Result<ConversionPlan<T>, ColourError> {
    default_graph_as::<T>().plan_str(source, target)
}

/// Parses `source` and `target` node names and plans the shortest conversion
/// route on the default [`ConversionGraph<f64>`].
///
/// # Errors
///
/// Returns [`ColourError::UnknownNode`] or [`ColourError::NoConversionPath`].
///
/// # Examples
///
/// ```
/// use fornax_colour::plan_str;
///
/// let p = plan_str("ProPhoto RGB", "Oklch")?;
/// assert!(!p.steps().is_empty());
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn plan_str(source: &str, target: &str) -> Result<ConversionPlan<f64>, ColourError> {
    plan_str_as::<f64>(source, target)
}

/// Converts a single 3-channel colour vector from `source` to `target` using
/// the default [`ConversionGraph<T>`].
///
/// # Errors
///
/// Returns [`ColourError::NoConversionPath`] if no path connects `source` and
/// `target`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, convert_as};
///
/// let lab = convert_as::<f32>(
///     [1.0_f32, 1.0, 1.0],
///     &ColourNode::srgb(),
///     &ColourNode::lab_d65(),
/// )?;
/// assert!((lab[0] - 100.0).abs() < 1e-3);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn convert_as<T: ColourFloat>(
    value: Vec3<T>,
    source: &ColourNode<T>,
    target: &ColourNode<T>,
) -> Result<Vec3<T>, ColourError> {
    default_graph_as::<T>().convert(value, source, target)
}

/// Converts a single 3-channel colour vector from `source` to `target` using
/// the default [`ConversionGraph<f64>`].
///
/// # Errors
///
/// Returns [`ColourError::NoConversionPath`] if no path connects `source` and
/// `target`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, convert};
///
/// let lab = convert([1.0, 1.0, 1.0], &ColourNode::srgb(), &ColourNode::lab_d65())?;
/// assert!((lab[0] - 100.0).abs() < 1e-4);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn convert(
    value: Vec3<f64>,
    source: &ColourNode<f64>,
    target: &ColourNode<f64>,
) -> Result<Vec3<f64>, ColourError> {
    convert_as::<f64>(value, source, target)
}

/// Parses `source` and `target` node names and converts `value` in precision
/// `T` using the default [`ConversionGraph<T>`].
///
/// # Errors
///
/// Returns [`ColourError::UnknownNode`] or [`ColourError::NoConversionPath`].
///
/// # Examples
///
/// ```
/// use fornax_colour::convert_str_as;
///
/// let xyz = convert_str_as::<f32>([1.0_f32, 0.0, 0.0], "sRGB", "CIE XYZ")?;
/// assert!((xyz[0] - 0.41239).abs() < 1e-4);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn convert_str_as<T: ColourFloat>(
    value: Vec3<T>,
    source: &str,
    target: &str,
) -> Result<Vec3<T>, ColourError> {
    Ok(plan_str_as::<T>(source, target)?.convert(value))
}

/// Parses `source` and `target` node names and converts `value` using the
/// default [`ConversionGraph<f64>`].
///
/// # Errors
///
/// Returns [`ColourError::UnknownNode`] or [`ColourError::NoConversionPath`].
///
/// # Examples
///
/// ```
/// use fornax_colour::convert_str;
///
/// let xyz = convert_str([1.0, 0.0, 0.0], "sRGB", "CIE XYZ")?;
/// assert!((xyz[0] - 0.4123908).abs() < 1e-6);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn convert_str(value: Vec3<f64>, source: &str, target: &str) -> Result<Vec3<f64>, ColourError> {
    convert_str_as::<f64>(value, source, target)
}

/// Formats the conversion route between `source` and `target` on
/// [`ConversionGraph<T>`] in `format`.
///
/// # Errors
///
/// Returns [`ColourError::NoConversionPath`] if no path connects `source` and
/// `target`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, RouteFormat, describe_conversion_path_as};
///
/// let out = describe_conversion_path_as::<f32>(
///     &ColourNode::srgb(),
///     &ColourNode::oklch(),
///     RouteFormat::Short,
/// )?;
/// assert!(out.contains("Oklch"));
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn describe_conversion_path_as<T: ColourFloat>(
    source: &ColourNode<T>,
    target: &ColourNode<T>,
    format: RouteFormat,
) -> Result<String, ColourError> {
    Ok(plan_as::<T>(source, target)?.format_route(format))
}

/// Formats the conversion route between `source` and `target` in `format`.
///
/// # Errors
///
/// Returns [`ColourError::NoConversionPath`] if no path connects `source` and
/// `target`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, RouteFormat, describe_conversion_path};
///
/// let out = describe_conversion_path(
///     &ColourNode::srgb(),
///     &ColourNode::oklch(),
///     RouteFormat::Short,
/// )?;
/// assert!(out.contains("Oklch"));
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn describe_conversion_path(
    source: &ColourNode<f64>,
    target: &ColourNode<f64>,
    format: RouteFormat,
) -> Result<String, ColourError> {
    describe_conversion_path_as::<f64>(source, target, format)
}

/// Parses `source` and `target` node names and formats the conversion route in
/// `format`.
///
/// # Errors
///
/// Returns [`ColourError::UnknownNode`] or [`ColourError::NoConversionPath`].
///
/// # Examples
///
/// ```
/// use fornax_colour::{RouteFormat, describe_conversion_path_str};
///
/// let out = describe_conversion_path_str("ACEScg", "sRGB", RouteFormat::Unicode)?;
/// assert!(out.contains("ACEScg"));
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn describe_conversion_path_str(
    source: &str,
    target: &str,
    format: RouteFormat,
) -> Result<String, ColourError> {
    Ok(plan_str(source, target)?.format_route(format))
}

/// Prints the conversion route between `source` and `target` to standard output
/// in `format`.
///
/// # Errors
///
/// Returns [`ColourError::NoConversionPath`] if no path connects `source` and
/// `target`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, RouteFormat, print_conversion_path};
///
/// print_conversion_path(
///     &ColourNode::srgb(),
///     &ColourNode::xyz_d65(),
///     RouteFormat::Short,
/// )?;
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn print_conversion_path(
    source: &ColourNode<f64>,
    target: &ColourNode<f64>,
    format: RouteFormat,
) -> Result<(), ColourError> {
    plan(source, target)?.print_route(format);
    Ok(())
}
