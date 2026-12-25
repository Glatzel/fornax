//! Pure-Rust colourimetry and automatic colour-conversion graph inspired by
//! [`colour-science/colour`](https://github.com/colour-science/colour).
//!
//! `fornax-colour` provides standard CIE illuminants, chromatic adaptation
//! transforms, RGB colourspaces and transfer functions, perceptual/cylindrical
//! colour models, and an automatic conversion graph ([`ConversionGraph`]) with
//! linear-matrix fusion and route printing ([`RouteFormat`]: Mermaid, Unicode,
//! ASCII, Short, Detailed, and Graphviz DOT).
//!
//! # Examples
//!
//! ```
//! use fornax_colour::{ColourNode, RouteFormat, convert, describe_conversion_path};
//!
//! let oklab = convert([1.0, 0.0, 0.0], &ColourNode::srgb(), &ColourNode::oklab())?;
//! assert!((oklab[0] - 0.627955).abs() < 1e-5);
//!
//! let route = describe_conversion_path(
//!     &ColourNode::prophoto_rgb(),
//!     &ColourNode::srgb(),
//!     RouteFormat::Mermaid,
//! )?;
//! assert!(route.contains("flowchart LR"));
//! # Ok::<(), fornax_colour::ColourError>(())
//! ```

use std::sync::OnceLock;

pub mod adaptation;
pub mod error;
pub mod graph;
pub mod illuminant;
pub mod math;
pub mod models;
pub mod rgb;
pub mod route;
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
    IDENTITY_MAT3, Mat3, Vec3, mat3_diag, mat3_inv, mat3_is_approx_identity, mat3_mul,
    mat3_mul_vec3, normalised_primary_matrix, spow,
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
pub use transfer::TransferFunction;

static DEFAULT_GRAPH: OnceLock<ConversionGraph> = OnceLock::new();

/// Returns a reference to the shared lazily initialized default
/// [`ConversionGraph`].
///
/// # Examples
///
/// ```
/// use fornax_colour::default_graph;
///
/// assert!(default_graph().edge_count() > 0);
/// ```
pub fn default_graph() -> &'static ConversionGraph {
    DEFAULT_GRAPH.get_or_init(ConversionGraph::new)
}

/// Plans the shortest conversion route between `source` and `target` on the
/// default [`ConversionGraph`].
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
pub fn plan(source: &ColourNode, target: &ColourNode) -> Result<ConversionPlan, ColourError> {
    default_graph().plan(source, target)
}

/// Parses `source` and `target` node names and plans the shortest conversion
/// route on the default [`ConversionGraph`].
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
pub fn plan_str(source: &str, target: &str) -> Result<ConversionPlan, ColourError> {
    default_graph().plan_str(source, target)
}

/// Converts a single 3-channel colour vector from `source` to `target` using
/// the default [`ConversionGraph`].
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
pub fn convert(value: Vec3, source: &ColourNode, target: &ColourNode) -> Result<Vec3, ColourError> {
    default_graph().convert(value, source, target)
}

/// Parses `source` and `target` node names and converts `value` using the
/// default [`ConversionGraph`].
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
pub fn convert_str(value: Vec3, source: &str, target: &str) -> Result<Vec3, ColourError> {
    Ok(plan_str(source, target)?.convert(value))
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
    source: &ColourNode,
    target: &ColourNode,
    format: RouteFormat,
) -> Result<String, ColourError> {
    Ok(plan(source, target)?.format_route(format))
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
    source: &ColourNode,
    target: &ColourNode,
    format: RouteFormat,
) -> Result<(), ColourError> {
    plan(source, target)?.print_route(format);
    Ok(())
}
