//! Automatic colour conversion graph with Dijkstra routing, 3x3 linear
//! matrix fusion, and route introspection (`colour.graph`).

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;
use std::sync::Arc;

#[cfg(feature = "parallel")]
use rayon::prelude::*;

use crate::adaptation::{ChromaticAdaptationTransform, matrix_chromatic_adaptation};
use crate::error::ColourError;
use crate::illuminant::Illuminant;
use crate::math::{Mat3, Vec3, identity_mat3, mat3_inv, mat3_mul, mat3_mul_vec3};
use crate::models::{
    YCbCrWeights, hsl_to_rgb, hsv_to_rgb, lab_to_lchab, lab_to_xyz, lchab_to_lab, lchuv_to_luv,
    lms_to_xyz, luv_to_lchuv, luv_to_xyz, oklab_to_oklch, oklab_to_xyz, oklch_to_oklab, rgb_to_hsl,
    rgb_to_hsv, rgb_to_ycbcr, ucs_to_xyz, xyy_to_xyz, xyz_to_lab, xyz_to_lms, xyz_to_luv,
    xyz_to_oklab, xyz_to_ucs, xyz_to_xyy, ycbcr_to_rgb,
};
use crate::rgb::{RgbColourspaceSpec, RgbSpace};
use crate::route::{
    MermaidOptions, RouteFormat, format_graph_dot, format_graph_mermaid, format_plan,
    format_plan_box_flow, format_plan_detailed, format_plan_dot, format_plan_mermaid,
    format_plan_short,
};
use crate::scalar::ColourFloat;
use crate::transfer::TransferFunction;

type TransformFn<T> = Arc<dyn Fn(Vec3<T>) -> Vec3<T> + Send + Sync>;

/// Visual/semantic category of a [`ColourNode`] used for diagram styling.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum NodeCategory {
    /// Linear or transfer-encoded RGB colourspace.
    Rgb,
    /// Linear tristimulus / cone-response space (XYZ, xyY, UCS, LMS).
    Tristimulus,
    /// Perceptual opponent space (CIE Lab, CIE Luv, Oklab).
    Perceptual,
    /// Cylindrical / video space (LCHab, LCHuv, Oklch, HSV, HSL, YCbCr).
    Cylindrical,
    /// User-registered custom node.
    Custom,
}

/// A node in [`ConversionGraph`] representing a colour space or colour model.
///
/// # Examples
///
/// ```
/// use fornax_colour::ColourNode;
///
/// let src: ColourNode = "sRGB".parse()?;
/// assert_eq!(src, ColourNode::srgb());
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ColourNode<T = f64> {
    /// Scene-linear RGB colourspace.
    LinearRgb(RgbSpace),
    /// Transfer-encoded (OETF-applied) RGB colourspace.
    EncodedRgb(RgbSpace),
    /// CIE XYZ tristimulus space under the given illuminant.
    CieXyz(Illuminant<T>),
    /// CIE xyY chromaticity-luminance space under the given illuminant.
    CieXyy(Illuminant<T>),
    /// CIE 1960 UCS space under the given illuminant.
    CieUcs(Illuminant<T>),
    /// CIE L*a*b* space under the given illuminant.
    CieLab(Illuminant<T>),
    /// Cylindrical CIE L*C*h(ab) space under the given illuminant.
    CieLchab(Illuminant<T>),
    /// CIE L*u*v* space under the given illuminant.
    CieLuv(Illuminant<T>),
    /// Cylindrical CIE L*C*h(uv) space under the given illuminant.
    CieLchuv(Illuminant<T>),
    /// Oklab perceptual space (D65-referenced).
    Oklab,
    /// Cylindrical Oklch space (D65-referenced).
    Oklch,
    /// Cone-response LMS space under the given illuminant.
    Lms(Illuminant<T>),
    /// HSV normalized `[0, 1]` derived from an encoded RGB space.
    Hsv(RgbSpace),
    /// HSL normalized `[0, 1]` derived from an encoded RGB space.
    Hsl(RgbSpace),
    /// Full-range Y'CbCr `[0, 1]` derived from an encoded RGB space.
    YCbCr(RgbSpace),
    /// User-defined custom node name.
    Custom(String),
}

impl<T> ColourNode<T> {
    /// Encoded sRGB node.
    pub const fn srgb() -> Self { Self::EncodedRgb(RgbSpace::Srgb) }
    /// Linear sRGB node.
    pub const fn linear_srgb() -> Self { Self::LinearRgb(RgbSpace::Srgb) }
    /// Linear ACEScg node.
    pub const fn acescg() -> Self { Self::LinearRgb(RgbSpace::AcesCg) }
    /// Linear ACES2065-1 node.
    pub const fn aces2065_1() -> Self { Self::LinearRgb(RgbSpace::Aces2065_1) }
    /// Encoded ProPhoto RGB node.
    pub const fn prophoto_rgb() -> Self { Self::EncodedRgb(RgbSpace::ProPhotoRgb) }
    /// Encoded Display P3 node.
    pub const fn display_p3() -> Self { Self::EncodedRgb(RgbSpace::DisplayP3) }
    /// Encoded DCI-P3 node.
    pub const fn dci_p3() -> Self { Self::EncodedRgb(RgbSpace::DciP3) }
    /// Encoded Adobe RGB (1998) node.
    pub const fn adobe_rgb() -> Self { Self::EncodedRgb(RgbSpace::AdobeRgb) }
    /// Encoded ITU-R BT.2020 node.
    pub const fn bt2020() -> Self { Self::EncodedRgb(RgbSpace::Bt2020) }
    /// Encoded ITU-R BT.709 node.
    pub const fn bt709() -> Self { Self::EncodedRgb(RgbSpace::Bt709) }
    /// CIE XYZ under D65.
    pub const fn xyz_d65() -> Self { Self::CieXyz(Illuminant::D65) }
    /// CIE XYZ under D50.
    pub const fn xyz_d50() -> Self { Self::CieXyz(Illuminant::D50) }
    /// CIE XYZ under `illuminant`.
    pub const fn xyz(illuminant: Illuminant<T>) -> Self { Self::CieXyz(illuminant) }
    /// CIE xyY under D65.
    pub const fn xyy_d65() -> Self { Self::CieXyy(Illuminant::D65) }
    /// CIE L*a*b* under D65.
    pub const fn lab_d65() -> Self { Self::CieLab(Illuminant::D65) }
    /// CIE L*a*b* under D50.
    pub const fn lab_d50() -> Self { Self::CieLab(Illuminant::D50) }
    /// Cylindrical CIE L*C*h(ab) under D65.
    pub const fn lchab_d65() -> Self { Self::CieLchab(Illuminant::D65) }
    /// CIE L*u*v* under D65.
    pub const fn luv_d65() -> Self { Self::CieLuv(Illuminant::D65) }
    /// Cylindrical CIE L*C*h(uv) under D65.
    pub const fn lchuv_d65() -> Self { Self::CieLchuv(Illuminant::D65) }
    /// Oklab node.
    pub const fn oklab() -> Self { Self::Oklab }
    /// Oklch node.
    pub const fn oklch() -> Self { Self::Oklch }
    /// LMS cone-response node under D65.
    pub const fn lms_d65() -> Self { Self::Lms(Illuminant::D65) }
    /// sRGB HSV node.
    pub const fn hsv() -> Self { Self::Hsv(RgbSpace::Srgb) }
    /// sRGB HSL node.
    pub const fn hsl() -> Self { Self::Hsl(RgbSpace::Srgb) }
    /// sRGB Y'CbCr node.
    pub const fn ycbcr() -> Self { Self::YCbCr(RgbSpace::Srgb) }
    /// Custom user-defined node.
    pub fn custom(name: impl Into<String>) -> Self { Self::Custom(name.into()) }

    /// Returns the semantic [`NodeCategory`] for diagram styling.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, NodeCategory};
    ///
    /// assert_eq!(ColourNode::<f64>::srgb().category(), NodeCategory::Rgb);
    /// assert_eq!(
    ///     ColourNode::<f64>::xyz_d65().category(),
    ///     NodeCategory::Tristimulus
    /// );
    /// assert_eq!(
    ///     ColourNode::<f64>::oklab().category(),
    ///     NodeCategory::Perceptual
    /// );
    /// ```
    pub const fn category(&self) -> NodeCategory {
        match self {
            Self::LinearRgb(_) | Self::EncodedRgb(_) => NodeCategory::Rgb,
            Self::CieXyz(_) | Self::CieXyy(_) | Self::CieUcs(_) | Self::Lms(_) => {
                NodeCategory::Tristimulus
            }
            Self::CieLab(_) | Self::CieLuv(_) | Self::Oklab => NodeCategory::Perceptual,
            Self::CieLchab(_)
            | Self::CieLchuv(_)
            | Self::Oklch
            | Self::Hsv(_)
            | Self::Hsl(_)
            | Self::YCbCr(_) => NodeCategory::Cylindrical,
            Self::Custom(_) => NodeCategory::Custom,
        }
    }
}

impl<T: ColourFloat> PartialEq for ColourNode<T> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::LinearRgb(a), Self::LinearRgb(b))
            | (Self::EncodedRgb(a), Self::EncodedRgb(b))
            | (Self::Hsv(a), Self::Hsv(b))
            | (Self::Hsl(a), Self::Hsl(b))
            | (Self::YCbCr(a), Self::YCbCr(b)) => a == b,
            (Self::CieXyz(a), Self::CieXyz(b))
            | (Self::CieXyy(a), Self::CieXyy(b))
            | (Self::CieUcs(a), Self::CieUcs(b))
            | (Self::CieLab(a), Self::CieLab(b))
            | (Self::CieLchab(a), Self::CieLchab(b))
            | (Self::CieLuv(a), Self::CieLuv(b))
            | (Self::CieLchuv(a), Self::CieLchuv(b))
            | (Self::Lms(a), Self::Lms(b)) => a == b,
            (Self::Oklab, Self::Oklab) | (Self::Oklch, Self::Oklch) => true,
            (Self::Custom(a), Self::Custom(b)) => a == b,
            _ => false,
        }
    }
}

impl<T: ColourFloat> Eq for ColourNode<T> {}

impl<T: ColourFloat> Hash for ColourNode<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::LinearRgb(s)
            | Self::EncodedRgb(s)
            | Self::Hsv(s)
            | Self::Hsl(s)
            | Self::YCbCr(s) => s.hash(state),
            Self::CieXyz(ill)
            | Self::CieXyy(ill)
            | Self::CieUcs(ill)
            | Self::CieLab(ill)
            | Self::CieLchab(ill)
            | Self::CieLuv(ill)
            | Self::CieLchuv(ill)
            | Self::Lms(ill) => ill.hash(state),
            Self::Oklab | Self::Oklch => {}
            Self::Custom(name) => name.hash(state),
        }
    }
}

impl<T: ColourFloat> fmt::Display for ColourNode<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LinearRgb(space) => {
                if space.transfer::<T>().is_linear() {
                    write!(formatter, "{space} (Linear)")
                } else {
                    write!(formatter, "Linear {space}")
                }
            }
            Self::EncodedRgb(space) => write!(formatter, "{space}"),
            Self::CieXyz(ill) => write!(formatter, "CIE XYZ ({ill})"),
            Self::CieXyy(ill) => write!(formatter, "CIE xyY ({ill})"),
            Self::CieUcs(ill) => write!(formatter, "CIE UCS ({ill})"),
            Self::CieLab(ill) => write!(formatter, "CIE Lab ({ill})"),
            Self::CieLchab(ill) => write!(formatter, "CIE LCHab ({ill})"),
            Self::CieLuv(ill) => write!(formatter, "CIE Luv ({ill})"),
            Self::CieLchuv(ill) => write!(formatter, "CIE LCHuv ({ill})"),
            Self::Oklab => formatter.write_str("Oklab"),
            Self::Oklch => formatter.write_str("Oklch"),
            Self::Lms(ill) => write!(formatter, "LMS ({ill})"),
            Self::Hsv(space) => write!(formatter, "HSV ({space})"),
            Self::Hsl(space) => write!(formatter, "HSL ({space})"),
            Self::YCbCr(space) => write!(formatter, "YCbCr ({space})"),
            Self::Custom(name) => formatter.write_str(name),
        }
    }
}

impl<T: ColourFloat> FromStr for ColourNode<T> {
    type Err = ColourError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let trimmed = value.trim();
        let lower = trimmed.to_ascii_lowercase();

        if let Some(rest) = lower.strip_prefix("linear ")
            && let Ok(space) = RgbSpace::from_str(rest)
        {
            return Ok(Self::LinearRgb(space));
        }
        if let Some(rest) = lower.strip_suffix(" (linear)")
            && let Ok(space) = RgbSpace::from_str(rest)
        {
            return Ok(Self::LinearRgb(space));
        }
        if let Ok(space) = RgbSpace::from_str(trimmed) {
            return Ok(if space.transfer::<T>().is_linear() {
                Self::LinearRgb(space)
            } else {
                Self::EncodedRgb(space)
            });
        }

        if let Some((prefix, ill)) = split_illuminant_suffix::<T>(trimmed) {
            return match prefix.as_str() {
                "ciexyz" | "xyz" => Ok(Self::CieXyz(ill)),
                "ciexyy" | "xyy" => Ok(Self::CieXyy(ill)),
                "cieucs" | "ucs" => Ok(Self::CieUcs(ill)),
                "cielab" | "lab" => Ok(Self::CieLab(ill)),
                "cielchab" | "lchab" => Ok(Self::CieLchab(ill)),
                "cieluv" | "luv" => Ok(Self::CieLuv(ill)),
                "cielchuv" | "lchuv" => Ok(Self::CieLchuv(ill)),
                "lms" => Ok(Self::Lms(ill)),
                _ => Err(ColourError::UnknownNode(trimmed.into())),
            };
        }

        let compact = lower.replace([' ', '-', '_'], "");
        match compact.as_str() {
            "ciexyz" | "xyz" => Ok(Self::xyz_d65()),
            "ciexyy" | "xyy" => Ok(Self::xyy_d65()),
            "cieucs" | "ucs" => Ok(Self::CieUcs(Illuminant::D65)),
            "cielab" | "lab" => Ok(Self::lab_d65()),
            "cielchab" | "lchab" => Ok(Self::lchab_d65()),
            "cieluv" | "luv" => Ok(Self::luv_d65()),
            "cielchuv" | "lchuv" => Ok(Self::lchuv_d65()),
            "oklab" => Ok(Self::Oklab),
            "oklch" => Ok(Self::Oklch),
            "lms" => Ok(Self::lms_d65()),
            "hsv" => Ok(Self::hsv()),
            "hsl" => Ok(Self::hsl()),
            "ycbcr" | "ypbpr" => Ok(Self::ycbcr()),
            _ => Err(ColourError::UnknownNode(trimmed.into())),
        }
    }
}

fn split_illuminant_suffix<T: ColourFloat>(input: &str) -> Option<(String, Illuminant<T>)> {
    let open = input.rfind('(')?;
    let close = input.rfind(')')?;
    if close <= open {
        return None;
    }
    let ill_str = input[open + 1..close].trim();
    let ill = Illuminant::<T>::from_str(ill_str).ok()?;
    let prefix = input[..open]
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '-', '_'], "");
    Some((prefix, ill))
}

/// Classification of a single conversion edge in [`ConversionPlan`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StepKind<T: ColourFloat = f64> {
    /// Identity no-op.
    Identity,
    /// Linear 3x3 matrix transformation (eligible for consecutive matrix
    /// fusion).
    LinearMatrix(Mat3<T>),
    /// Linear 3x3 chromatic adaptation transform (eligible for fusion).
    ChromaticAdaptation {
        /// Source illuminant.
        source: Illuminant<T>,
        /// Target illuminant.
        target: Illuminant<T>,
        /// Chromatic adaptation method.
        cat: ChromaticAdaptationTransform,
        /// Resolved 3x3 adaptation matrix.
        matrix: Mat3<T>,
    },
    /// Non-linear OETF decoding (encoded -> linear).
    TransferDecode(TransferFunction<T>),
    /// Non-linear OETF encoding (linear -> encoded).
    TransferEncode(TransferFunction<T>),
    /// General non-linear model transform (Lab, Oklab, HSV, etc.).
    NonLinear,
    /// User-registered custom non-linear transform.
    Custom,
}

/// Metadata describing one logical hop along a [`ConversionPlan`].
#[derive(Clone, Debug, PartialEq)]
pub struct ConversionStep<T: ColourFloat = f64> {
    /// Source node for this hop.
    pub source: ColourNode<T>,
    /// Target node for this hop.
    pub target: ColourNode<T>,
    /// Canonical function identifier (e.g. `RGB_to_XYZ`, `XYZ_to_Lab`).
    pub function_name: String,
    /// Concise label used on Mermaid / DOT / box-flow edges.
    pub label: String,
    /// Detailed human-readable description of the operation.
    pub description: String,
    /// Mathematical classification of this hop.
    pub kind: StepKind<T>,
}

/// Contiguous run of two or more linear 3x3 steps collapsed into a single 3x3
/// matrix during plan compilation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FusionGroup<T = f64> {
    /// Inclusive index of the first logical [`ConversionStep`] in this group.
    pub start_step: usize,
    /// Inclusive index of the last logical [`ConversionStep`] in this group.
    pub end_step: usize,
    /// Combined 3x3 matrix (`M_{end} * ... * M_{start}`).
    pub matrix: Mat3<T>,
}

#[derive(Clone)]
enum EdgeOp<T> {
    Matrix(Mat3<T>),
    TransferEncode(TransferFunction<T>),
    TransferDecode(TransferFunction<T>),
    XyzToLab(Vec3<T>),
    LabToXyz(Vec3<T>),
    XyzToOklab,
    OklabToXyz,
    Fn(TransformFn<T>),
}

#[derive(Clone)]
struct GraphEdge<T: ColourFloat> {
    target: ColourNode<T>,
    function_name: String,
    label: String,
    description: String,
    cost: u32,
    kind: StepKind<T>,
    op: EdgeOp<T>,
}

#[derive(Clone)]
pub(crate) enum CompiledStage<T> {
    Matrix(Mat3<T>),
    TransferEncode(TransferFunction<T>),
    TransferDecode(TransferFunction<T>),
    XyzToLab(Vec3<T>),
    LabToXyz(Vec3<T>),
    XyzToOklab,
    OklabToXyz,
    Fn(TransformFn<T>),
}

impl<T: ColourFloat> fmt::Debug for CompiledStage<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Matrix(m) => formatter.debug_tuple("Matrix").field(m).finish(),
            Self::TransferEncode(tf) => formatter.debug_tuple("TransferEncode").field(tf).finish(),
            Self::TransferDecode(tf) => formatter.debug_tuple("TransferDecode").field(tf).finish(),
            Self::XyzToLab(wp) => formatter.debug_tuple("XyzToLab").field(wp).finish(),
            Self::LabToXyz(wp) => formatter.debug_tuple("LabToXyz").field(wp).finish(),
            Self::XyzToOklab => formatter.write_str("XyzToOklab"),
            Self::OklabToXyz => formatter.write_str("OklabToXyz"),
            Self::Fn(_) => formatter.write_str("Fn(<closure>)"),
        }
    }
}

/// Directed automatic colour conversion graph supporting shortest-path
/// routing, custom node/space registration, and route visualization.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, ConversionGraph, RouteFormat};
///
/// let graph = ConversionGraph::<f64>::new();
/// let plan = graph.plan(&ColourNode::prophoto_rgb(), &ColourNode::srgb())?;
/// let route = plan.format_route(RouteFormat::Short);
/// assert!(route.contains("ProPhoto RGB"));
/// assert!(route.contains("sRGB"));
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
#[derive(Clone)]
pub struct ConversionGraph<T: ColourFloat = f64> {
    cat: ChromaticAdaptationTransform,
    adjacency: HashMap<ColourNode<T>, Vec<GraphEdge<T>>>,
    nodes: Vec<ColourNode<T>>,
}

impl<T: ColourFloat> fmt::Debug for ConversionGraph<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConversionGraph")
            .field("cat", &self.cat)
            .field("node_count", &self.nodes.len())
            .field("edge_count", &self.edge_count())
            .finish()
    }
}

impl<T: ColourFloat> Default for ConversionGraph<T> {
    fn default() -> Self { Self::new() }
}

impl<T: ColourFloat> ConversionGraph<T> {
    /// Builds the default automatic conversion graph using Bradford chromatic
    /// adaptation in precision `T`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::ConversionGraph;
    ///
    /// let graph = ConversionGraph::<f64>::new();
    /// assert!(graph.edge_count() > 0);
    /// ```
    pub fn new() -> Self { Self::with_cat(ChromaticAdaptationTransform::Bradford) }

    /// Builds an automatic conversion graph using the specified chromatic
    /// adaptation transform `cat`.
    ///
    /// # Arguments
    ///
    /// * `cat` - Chromatic adaptation transform used between illuminants.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ChromaticAdaptationTransform, ConversionGraph};
    ///
    /// let graph = ConversionGraph::<f64>::with_cat(ChromaticAdaptationTransform::Cat16);
    /// assert_eq!(graph.cat(), ChromaticAdaptationTransform::Cat16);
    /// ```
    pub fn with_cat(cat: ChromaticAdaptationTransform) -> Self {
        let mut graph = Self {
            cat,
            adjacency: HashMap::new(),
            nodes: Vec::new(),
        };
        graph.populate_defaults();
        graph
    }

    /// Returns the chromatic adaptation transform configured for this graph.
    pub const fn cat(&self) -> ChromaticAdaptationTransform { self.cat }

    /// Returns all registered nodes in deterministic insertion order.
    pub fn nodes(&self) -> &[ColourNode<T>] { &self.nodes }

    /// Returns the total number of directed edges in the graph.
    pub fn edge_count(&self) -> usize { self.adjacency.values().map(Vec::len).sum() }

    /// Registers a custom linear 3x3 matrix conversion edge between `source`
    /// and `target`.
    ///
    /// Consecutive linear edges automatically fuse into a single 3x3 matrix
    /// during [`ConversionGraph::plan`].
    ///
    /// # Arguments
    ///
    /// * `source` - Source node.
    /// * `target` - Target node.
    /// * `function_name` - Canonical function identifier for route printing.
    /// * `label` - Short edge label for diagrams.
    /// * `description` - Detailed step description.
    /// * `cost` - Dijkstra routing cost (standard edges use `10`).
    /// * `matrix` - Row-major 3x3 linear transformation matrix.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, ConversionGraph, IDENTITY_MAT3};
    ///
    /// let mut graph = ConversionGraph::<f64>::new();
    /// let cam = ColourNode::custom("CameraRaw");
    /// graph.add_linear_conversion(
    ///     cam.clone(),
    ///     ColourNode::xyz_d50(),
    ///     "camera_to_XYZ",
    ///     "Camera Matrix",
    ///     "Camera RGB to CIE XYZ D50",
    ///     10,
    ///     IDENTITY_MAT3,
    /// );
    /// let plan = graph.plan(&cam, &ColourNode::srgb())?;
    /// assert!(plan.steps().len() >= 2);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    #[allow(clippy::too_many_arguments)]
    pub fn add_linear_conversion(
        &mut self,
        source: ColourNode<T>,
        target: ColourNode<T>,
        function_name: impl Into<String>,
        label: impl Into<String>,
        description: impl Into<String>,
        cost: u32,
        matrix: Mat3<T>,
    ) {
        self.insert_edge(
            source,
            GraphEdge {
                target,
                function_name: function_name.into(),
                label: label.into(),
                description: description.into(),
                cost,
                kind: StepKind::LinearMatrix(matrix),
                op: EdgeOp::Matrix(matrix),
            },
        );
    }

    /// Registers a custom non-linear conversion edge between `source` and
    /// `target`.
    ///
    /// # Arguments
    ///
    /// * `source` - Source node.
    /// * `target` - Target node.
    /// * `function_name` - Canonical function identifier for route printing.
    /// * `label` - Short edge label for diagrams.
    /// * `description` - Detailed step description.
    /// * `cost` - Dijkstra routing cost (standard edges use `10`).
    /// * `func` - Pure transformation function `Fn(Vec3<T>) -> Vec3<T> + Send +
    ///   Sync`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, ConversionGraph};
    ///
    /// let mut graph = ConversionGraph::<f64>::new();
    /// let custom = ColourNode::custom("HalfSrgb");
    /// graph.add_conversion(
    ///     ColourNode::srgb(),
    ///     custom.clone(),
    ///     "scale_half",
    ///     "x 0.5",
    ///     "Scale sRGB by 0.5",
    ///     10,
    ///     |v| [v[0] * 0.5, v[1] * 0.5, v[2] * 0.5],
    /// );
    /// let out = graph.convert([1.0, 0.5, 0.0], &ColourNode::srgb(), &custom)?;
    /// assert!((out[0] - 0.5).abs() < 1e-12);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    #[allow(clippy::too_many_arguments)]
    pub fn add_conversion<F>(
        &mut self,
        source: ColourNode<T>,
        target: ColourNode<T>,
        function_name: impl Into<String>,
        label: impl Into<String>,
        description: impl Into<String>,
        cost: u32,
        func: F,
    ) where
        F: Fn(Vec3<T>) -> Vec3<T> + Send + Sync + 'static,
    {
        self.insert_edge(
            source,
            GraphEdge {
                target,
                function_name: function_name.into(),
                label: label.into(),
                description: description.into(),
                cost,
                kind: StepKind::Custom,
                op: EdgeOp::Fn(Arc::new(func)),
            },
        );
    }

    /// Registers a custom [`RgbColourspaceSpec`] into the graph, returning its
    /// `(linear_node, encoded_node)` pair.
    ///
    /// # Arguments
    ///
    /// * `spec` - Complete RGB colourspace specification.
    ///
    /// # Returns
    ///
    /// `(linear_node, encoded_node)` created in the graph (equal if
    /// `spec.transfer.is_linear()`).
    ///
    /// # Errors
    ///
    /// Returns [`ColourError::SingularMatrix`] if chromatic adaptation to D65
    /// fails for a custom whitepoint.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{
    ///     ColourNode, ConversionGraph, Illuminant, RgbColourspaceSpec, RgbSpace, TransferFunction,
    /// };
    ///
    /// let mut graph = ConversionGraph::<f64>::new();
    /// let spec = RgbColourspaceSpec::new(
    ///     "CustomGamma22",
    ///     RgbSpace::Srgb.primaries::<f64>(),
    ///     Illuminant::D65,
    ///     TransferFunction::Gamma(2.2),
    /// )?;
    /// let (lin, enc) = graph.register_rgb_space(spec)?;
    /// let plan = graph.plan(&enc, &ColourNode::oklab())?;
    /// assert!(plan.steps().len() >= 2);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn register_rgb_space(
        &mut self,
        spec: RgbColourspaceSpec<T>,
    ) -> Result<(ColourNode<T>, ColourNode<T>), ColourError> {
        let lin = ColourNode::Custom(format!("Linear {}", spec.name));
        let enc = if spec.transfer.is_linear() {
            lin.clone()
        } else {
            ColourNode::Custom(spec.name.clone())
        };
        let xyz_node = ColourNode::CieXyz(spec.whitepoint);

        if !self.adjacency.contains_key(&xyz_node) {
            self.register_xyz_links_to_standard(spec.whitepoint)?;
        }

        self.add_linear_conversion(
            lin.clone(),
            xyz_node.clone(),
            "RGB_to_XYZ",
            format!("{} NPM", spec.name),
            format!("Convert linear {} to {xyz_node}", spec.name),
            10,
            spec.matrix_rgb_to_xyz,
        );
        let desc_to_lin = format!("Convert {xyz_node} to linear {}", spec.name);
        self.add_linear_conversion(
            xyz_node,
            lin.clone(),
            "XYZ_to_RGB",
            format!("{} NPM^-1", spec.name),
            desc_to_lin,
            10,
            spec.matrix_xyz_to_rgb,
        );

        if !spec.transfer.is_linear() {
            let tf = spec.transfer;
            self.insert_edge(
                enc.clone(),
                GraphEdge {
                    target: lin.clone(),
                    function_name: "cctf_decoding".into(),
                    label: format!("Decode {tf}"),
                    description: format!("Decode {} transfer function ({tf})", spec.name),
                    cost: 12,
                    kind: StepKind::TransferDecode(tf),
                    op: EdgeOp::TransferDecode(tf),
                },
            );
            self.insert_edge(
                lin.clone(),
                GraphEdge {
                    target: enc.clone(),
                    function_name: "cctf_encoding".into(),
                    label: format!("Encode {tf}"),
                    description: format!("Encode {} transfer function ({tf})", spec.name),
                    cost: 12,
                    kind: StepKind::TransferEncode(tf),
                    op: EdgeOp::TransferEncode(tf),
                },
            );
        }

        Ok((lin, enc))
    }

    /// Computes the shortest conversion route from `source` to `target` and
    /// compiles it into a [`ConversionPlan`].
    ///
    /// # Arguments
    ///
    /// * `source` - Starting colour node.
    /// * `target` - Destination colour node.
    ///
    /// # Returns
    ///
    /// A compiled [`ConversionPlan`] with consecutive linear 3x3 stages fused.
    ///
    /// # Errors
    ///
    /// Returns [`ColourError::NoConversionPath`] if either node is unregistered
    /// or no directed path connects `source` to `target`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, ConversionGraph};
    ///
    /// let graph = ConversionGraph::<f64>::new();
    /// let plan = graph.plan(&ColourNode::srgb(), &ColourNode::lab_d65())?;
    /// assert!(!plan.steps().is_empty());
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn plan(
        &self,
        source: &ColourNode<T>,
        target: &ColourNode<T>,
    ) -> Result<ConversionPlan<T>, ColourError> {
        if !self.adjacency.contains_key(source) || !self.adjacency.contains_key(target) {
            return Err(ColourError::NoConversionPath {
                source: source.to_string().into(),
                target: target.to_string().into(),
            });
        }

        if source == target {
            return Ok(ConversionPlan {
                source: source.clone(),
                target: target.clone(),
                steps: Vec::new(),
                fusion_groups: Vec::new(),
                stages: Vec::new(),
            });
        }

        let mut dist: HashMap<&ColourNode<T>, u32> = HashMap::new();
        let mut prev: HashMap<&ColourNode<T>, (&ColourNode<T>, usize)> = HashMap::new();
        let mut heap = BinaryHeap::new();

        dist.insert(source, 0);
        heap.push(QueueState {
            cost: 0,
            hops: 0,
            node: source,
        });

        while let Some(QueueState { cost, hops, node }) = heap.pop() {
            if node == target {
                break;
            }
            if cost > *dist.get(node).unwrap_or(&u32::MAX) {
                continue;
            }
            if let Some(edges) = self.adjacency.get(node) {
                for (edge_idx, edge) in edges.iter().enumerate() {
                    let next_cost = cost.saturating_add(edge.cost);
                    let best = *dist.get(&edge.target).unwrap_or(&u32::MAX);
                    if next_cost < best {
                        dist.insert(&edge.target, next_cost);
                        prev.insert(&edge.target, (node, edge_idx));
                        heap.push(QueueState {
                            cost: next_cost,
                            hops: hops + 1,
                            node: &edge.target,
                        });
                    }
                }
            }
        }

        if !prev.contains_key(target) {
            return Err(ColourError::NoConversionPath {
                source: source.to_string().into(),
                target: target.to_string().into(),
            });
        }

        let mut rev_hops = Vec::new();
        let mut cursor = target;
        while cursor != source {
            let &(parent, edge_idx) = &prev[cursor];
            let edge = &self.adjacency[parent][edge_idx];
            rev_hops.push((parent, edge));
            cursor = parent;
        }
        rev_hops.reverse();

        let steps: Vec<ConversionStep<T>> = rev_hops
            .iter()
            .map(|(src, edge)| ConversionStep {
                source: (*src).clone(),
                target: edge.target.clone(),
                function_name: edge.function_name.clone(),
                label: edge.label.clone(),
                description: edge.description.clone(),
                kind: edge.kind,
            })
            .collect();

        let (stages, fusion_groups) = compile_stages(&rev_hops);

        Ok(ConversionPlan {
            source: source.clone(),
            target: target.clone(),
            steps,
            fusion_groups,
            stages,
        })
    }

    /// Parses `source` and `target` node names and computes a
    /// [`ConversionPlan`].
    ///
    /// # Errors
    ///
    /// Returns [`ColourError::UnknownNode`] if either string cannot be parsed,
    /// or [`ColourError::NoConversionPath`] if no path exists.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::ConversionGraph;
    ///
    /// let graph = ConversionGraph::<f64>::new();
    /// let plan = graph.plan_str("sRGB", "Oklab")?;
    /// assert_eq!(plan.target().to_string(), "Oklab");
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn plan_str(&self, source: &str, target: &str) -> Result<ConversionPlan<T>, ColourError> {
        let src = ColourNode::<T>::from_str(source)?;
        let dst = ColourNode::<T>::from_str(target)?;
        self.plan(&src, &dst)
    }

    /// Plans and converts a single 3-channel value from `source` to `target`.
    ///
    /// # Errors
    ///
    /// Returns [`ColourError::NoConversionPath`] if no path connects `source`
    /// and `target`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, ConversionGraph};
    ///
    /// let graph = ConversionGraph::<f64>::new();
    /// let lab = graph.convert([1.0, 1.0, 1.0], &ColourNode::srgb(), &ColourNode::lab_d65())?;
    /// assert!((lab[0] - 100.0).abs() < 1e-4);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn convert(
        &self,
        value: Vec3<T>,
        source: &ColourNode<T>,
        target: &ColourNode<T>,
    ) -> Result<Vec3<T>, ColourError> {
        Ok(self.plan(source, target)?.convert(value))
    }

    /// Renders the entire conversion graph as a Mermaid flowchart.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::ConversionGraph;
    ///
    /// let mermaid = ConversionGraph::<f64>::new().to_mermaid();
    /// assert!(mermaid.starts_with("flowchart LR"));
    /// ```
    pub fn to_mermaid(&self) -> String { format_graph_mermaid(self) }

    /// Renders the entire conversion graph in Graphviz DOT format.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::ConversionGraph;
    ///
    /// let dot = ConversionGraph::<f64>::new().to_dot();
    /// assert!(dot.starts_with("digraph colour_conversion_graph"));
    /// ```
    pub fn to_dot(&self) -> String { format_graph_dot(self) }

    pub(crate) fn raw_edges(&self) -> Vec<(ColourNode<T>, ColourNode<T>, &str)> {
        let mut out = Vec::new();
        for node in &self.nodes {
            if let Some(edges) = self.adjacency.get(node) {
                for edge in edges {
                    out.push((node.clone(), edge.target.clone(), edge.label.as_str()));
                }
            }
        }
        out
    }

    fn ensure_node(&mut self, node: ColourNode<T>) {
        if !self.adjacency.contains_key(&node) {
            self.nodes.push(node.clone());
            self.adjacency.insert(node, Vec::new());
        }
    }

    fn insert_edge(&mut self, source: ColourNode<T>, edge: GraphEdge<T>) {
        self.ensure_node(source.clone());
        self.ensure_node(edge.target.clone());
        self.adjacency
            .get_mut(&source)
            .expect("source node inserted")
            .push(edge);
    }

    fn register_xyz_links_to_standard(
        &mut self,
        custom_ill: Illuminant<T>,
    ) -> Result<(), ColourError> {
        let custom_xyz = ColourNode::CieXyz(custom_ill);
        for std_ill in Illuminant::<T>::STANDARD {
            let std_xyz = ColourNode::CieXyz(std_ill);
            let fwd = matrix_chromatic_adaptation(custom_ill.xyz(), std_ill.xyz(), self.cat)?;
            let rev = matrix_chromatic_adaptation(std_ill.xyz(), custom_ill.xyz(), self.cat)?;
            self.insert_edge(
                custom_xyz.clone(),
                GraphEdge {
                    target: std_xyz.clone(),
                    function_name: "chromatic_adaptation".into(),
                    label: format!("CAT {} ({} -> {})", self.cat, custom_ill, std_ill),
                    description: format!(
                        "Chromatic adaptation from {custom_ill} to {std_ill} via {}",
                        self.cat
                    ),
                    cost: 15,
                    kind: StepKind::ChromaticAdaptation {
                        source: custom_ill,
                        target: std_ill,
                        cat: self.cat,
                        matrix: fwd,
                    },
                    op: EdgeOp::Matrix(fwd),
                },
            );
            self.insert_edge(
                std_xyz,
                GraphEdge {
                    target: custom_xyz.clone(),
                    function_name: "chromatic_adaptation".into(),
                    label: format!("CAT {} ({} -> {})", self.cat, std_ill, custom_ill),
                    description: format!(
                        "Chromatic adaptation from {std_ill} to {custom_ill} via {}",
                        self.cat
                    ),
                    cost: 15,
                    kind: StepKind::ChromaticAdaptation {
                        source: std_ill,
                        target: custom_ill,
                        cat: self.cat,
                        matrix: rev,
                    },
                    op: EdgeOp::Matrix(rev),
                },
            );
        }
        Ok(())
    }

    fn populate_defaults(&mut self) {
        // 1. Chromatic adaptation edges between all standard illuminants.
        for (i, &w1) in Illuminant::<T>::STANDARD.iter().enumerate() {
            for &w2 in Illuminant::<T>::STANDARD.iter().skip(i + 1) {
                let n1 = ColourNode::CieXyz(w1);
                let n2 = ColourNode::CieXyz(w2);
                let m12 = matrix_chromatic_adaptation(w1.xyz(), w2.xyz(), self.cat)
                    .expect("standard illuminant CAT is valid");
                let m21 = matrix_chromatic_adaptation(w2.xyz(), w1.xyz(), self.cat)
                    .expect("standard illuminant CAT is valid");

                self.insert_edge(
                    n1.clone(),
                    GraphEdge {
                        target: n2.clone(),
                        function_name: "chromatic_adaptation".into(),
                        label: format!("CAT {} ({w1} -> {w2})", self.cat),
                        description: format!(
                            "Chromatic adaptation from {w1} to {w2} via {}",
                            self.cat
                        ),
                        cost: 15,
                        kind: StepKind::ChromaticAdaptation {
                            source: w1,
                            target: w2,
                            cat: self.cat,
                            matrix: m12,
                        },
                        op: EdgeOp::Matrix(m12),
                    },
                );
                self.insert_edge(
                    n2,
                    GraphEdge {
                        target: n1,
                        function_name: "chromatic_adaptation".into(),
                        label: format!("CAT {} ({w2} -> {w1})", self.cat),
                        description: format!(
                            "Chromatic adaptation from {w2} to {w1} via {}",
                            self.cat
                        ),
                        cost: 15,
                        kind: StepKind::ChromaticAdaptation {
                            source: w2,
                            target: w1,
                            cat: self.cat,
                            matrix: m21,
                        },
                        op: EdgeOp::Matrix(m21),
                    },
                );
            }
        }

        // 2. CIE and LMS models per standard illuminant.
        for &ill in &Illuminant::<T>::STANDARD {
            let xyz_node = ColourNode::CieXyz(ill);
            let wp_xy = ill.xy();
            let wp_xyz = ill.xyz();

            // XYZ <-> xyY
            let xyy_node = ColourNode::CieXyy(ill);
            self.insert_edge(
                xyz_node.clone(),
                GraphEdge {
                    target: xyy_node.clone(),
                    function_name: "XYZ_to_xyY".into(),
                    label: "XYZ to xyY".into(),
                    description: format!("Convert CIE XYZ ({ill}) to CIE xyY ({ill})"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(move |xyz| xyz_to_xyy(xyz, wp_xy))),
                },
            );
            self.insert_edge(
                xyy_node,
                GraphEdge {
                    target: xyz_node.clone(),
                    function_name: "xyY_to_XYZ".into(),
                    label: "xyY to XYZ".into(),
                    description: format!("Convert CIE xyY ({ill}) to CIE XYZ ({ill})"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(xyy_to_xyz)),
                },
            );

            // XYZ <-> UCS
            let ucs_node = ColourNode::CieUcs(ill);
            self.insert_edge(
                xyz_node.clone(),
                GraphEdge {
                    target: ucs_node.clone(),
                    function_name: "XYZ_to_UCS".into(),
                    label: "XYZ to UCS".into(),
                    description: format!("Convert CIE XYZ ({ill}) to CIE 1960 UCS ({ill})"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(xyz_to_ucs)),
                },
            );
            self.insert_edge(
                ucs_node,
                GraphEdge {
                    target: xyz_node.clone(),
                    function_name: "UCS_to_XYZ".into(),
                    label: "UCS to XYZ".into(),
                    description: format!("Convert CIE 1960 UCS ({ill}) to CIE XYZ ({ill})"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(ucs_to_xyz)),
                },
            );

            // XYZ <-> Lab <-> LCHab
            let lab_node = ColourNode::CieLab(ill);
            let lchab_node = ColourNode::CieLchab(ill);
            self.insert_edge(
                xyz_node.clone(),
                GraphEdge {
                    target: lab_node.clone(),
                    function_name: "XYZ_to_Lab".into(),
                    label: format!("XYZ to Lab ({ill})"),
                    description: format!("Convert CIE XYZ ({ill}) to CIE L*a*b* ({ill})"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::XyzToLab(wp_xyz),
                },
            );
            self.insert_edge(
                lab_node.clone(),
                GraphEdge {
                    target: xyz_node.clone(),
                    function_name: "Lab_to_XYZ".into(),
                    label: format!("Lab to XYZ ({ill})"),
                    description: format!("Convert CIE L*a*b* ({ill}) to CIE XYZ ({ill})"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::LabToXyz(wp_xyz),
                },
            );
            self.insert_edge(
                lab_node.clone(),
                GraphEdge {
                    target: lchab_node.clone(),
                    function_name: "Lab_to_LCHab".into(),
                    label: "Lab to LCHab".into(),
                    description: "Convert rectangular CIE L*a*b* to cylindrical CIE L*C*h(ab)"
                        .into(),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(lab_to_lchab)),
                },
            );
            self.insert_edge(
                lchab_node,
                GraphEdge {
                    target: lab_node,
                    function_name: "LCHab_to_Lab".into(),
                    label: "LCHab to Lab".into(),
                    description: "Convert cylindrical CIE L*C*h(ab) to rectangular CIE L*a*b*"
                        .into(),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(lchab_to_lab)),
                },
            );

            // XYZ <-> Luv <-> LCHuv
            let luv_node = ColourNode::CieLuv(ill);
            let lchuv_node = ColourNode::CieLchuv(ill);
            self.insert_edge(
                xyz_node.clone(),
                GraphEdge {
                    target: luv_node.clone(),
                    function_name: "XYZ_to_Luv".into(),
                    label: format!("XYZ to Luv ({ill})"),
                    description: format!("Convert CIE XYZ ({ill}) to CIE L*u*v* ({ill})"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(move |xyz| xyz_to_luv(xyz, wp_xyz))),
                },
            );
            self.insert_edge(
                luv_node.clone(),
                GraphEdge {
                    target: xyz_node.clone(),
                    function_name: "Luv_to_XYZ".into(),
                    label: format!("Luv to XYZ ({ill})"),
                    description: format!("Convert CIE L*u*v* ({ill}) to CIE XYZ ({ill})"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(move |luv| luv_to_xyz(luv, wp_xyz))),
                },
            );
            self.insert_edge(
                luv_node.clone(),
                GraphEdge {
                    target: lchuv_node.clone(),
                    function_name: "Luv_to_LCHuv".into(),
                    label: "Luv to LCHuv".into(),
                    description: "Convert rectangular CIE L*u*v* to cylindrical CIE L*C*h(uv)"
                        .into(),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(luv_to_lchuv)),
                },
            );
            self.insert_edge(
                lchuv_node,
                GraphEdge {
                    target: luv_node,
                    function_name: "LCHuv_to_Luv".into(),
                    label: "LCHuv to Luv".into(),
                    description: "Convert cylindrical CIE L*C*h(uv) to rectangular CIE L*u*v*"
                        .into(),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(lchuv_to_luv)),
                },
            );

            // XYZ <-> LMS (linear matrix using graph CAT)
            let lms_node = ColourNode::Lms(ill);
            let cat_mat = self.cat.matrix::<T>();
            let cat_inv = mat3_inv(&cat_mat).expect("built-in CAT matrix is invertible");
            let cat = self.cat;
            self.insert_edge(
                xyz_node.clone(),
                GraphEdge {
                    target: lms_node.clone(),
                    function_name: "XYZ_to_LMS".into(),
                    label: format!("XYZ to LMS ({cat})"),
                    description: format!("Convert CIE XYZ ({ill}) to LMS via {cat}"),
                    cost: 10,
                    kind: StepKind::LinearMatrix(cat_mat),
                    op: EdgeOp::Matrix(cat_mat),
                },
            );
            self.insert_edge(
                lms_node,
                GraphEdge {
                    target: xyz_node,
                    function_name: "LMS_to_XYZ".into(),
                    label: format!("LMS to XYZ ({cat})"),
                    description: format!("Convert LMS to CIE XYZ ({ill}) via {cat}"),
                    cost: 10,
                    kind: StepKind::LinearMatrix(cat_inv),
                    op: EdgeOp::Matrix(cat_inv),
                },
            );
        }

        // 3. CIE XYZ (D65) <-> Oklab <-> Oklch
        let xyz_d65 = ColourNode::CieXyz(Illuminant::D65);
        self.insert_edge(
            xyz_d65.clone(),
            GraphEdge {
                target: ColourNode::Oklab,
                function_name: "XYZ_to_Oklab".into(),
                label: "XYZ to Oklab".into(),
                description: "Convert CIE XYZ (D65) to Oklab".into(),
                cost: 10,
                kind: StepKind::NonLinear,
                op: EdgeOp::XyzToOklab,
            },
        );
        self.insert_edge(
            ColourNode::Oklab,
            GraphEdge {
                target: xyz_d65,
                function_name: "Oklab_to_XYZ".into(),
                label: "Oklab to XYZ".into(),
                description: "Convert Oklab to CIE XYZ (D65)".into(),
                cost: 10,
                kind: StepKind::NonLinear,
                op: EdgeOp::OklabToXyz,
            },
        );
        self.insert_edge(
            ColourNode::Oklab,
            GraphEdge {
                target: ColourNode::Oklch,
                function_name: "Oklab_to_Oklch".into(),
                label: "Oklab to Oklch".into(),
                description: "Convert Oklab to cylindrical Oklch".into(),
                cost: 10,
                kind: StepKind::NonLinear,
                op: EdgeOp::Fn(Arc::new(oklab_to_oklch)),
            },
        );
        self.insert_edge(
            ColourNode::Oklch,
            GraphEdge {
                target: ColourNode::Oklab,
                function_name: "Oklch_to_Oklab".into(),
                label: "Oklch to Oklab".into(),
                description: "Convert cylindrical Oklch to Oklab".into(),
                cost: 10,
                kind: StepKind::NonLinear,
                op: EdgeOp::Fn(Arc::new(oklch_to_oklab)),
            },
        );

        // 4. All built-in RGB colourspaces + HSV/HSL/YCbCr
        for &space in &RgbSpace::ALL {
            let lin = ColourNode::LinearRgb(space);
            let xyz_node = ColourNode::CieXyz(space.whitepoint());
            let npm = space.matrix_rgb_to_xyz::<T>();
            let npm_inv = space.matrix_xyz_to_rgb::<T>();

            self.insert_edge(
                lin.clone(),
                GraphEdge {
                    target: xyz_node.clone(),
                    function_name: "RGB_to_XYZ".into(),
                    label: format!("{space} NPM"),
                    description: format!("Convert linear {space} to {xyz_node}"),
                    cost: 10,
                    kind: StepKind::LinearMatrix(npm),
                    op: EdgeOp::Matrix(npm),
                },
            );
            let desc_to_lin = format!("Convert {xyz_node} to linear {space}");
            self.insert_edge(
                xyz_node,
                GraphEdge {
                    target: lin.clone(),
                    function_name: "XYZ_to_RGB".into(),
                    label: format!("{space} NPM^-1"),
                    description: desc_to_lin,
                    cost: 10,
                    kind: StepKind::LinearMatrix(npm_inv),
                    op: EdgeOp::Matrix(npm_inv),
                },
            );

            let tf = space.transfer::<T>();
            let rgb_model_anchor = if tf.is_linear() {
                lin.clone()
            } else {
                let enc = ColourNode::EncodedRgb(space);
                self.insert_edge(
                    enc.clone(),
                    GraphEdge {
                        target: lin.clone(),
                        function_name: "cctf_decoding".into(),
                        label: format!("Decode {tf}"),
                        description: format!("Decode {space} transfer function ({tf})"),
                        cost: 12,
                        kind: StepKind::TransferDecode(tf),
                        op: EdgeOp::TransferDecode(tf),
                    },
                );
                self.insert_edge(
                    lin,
                    GraphEdge {
                        target: enc.clone(),
                        function_name: "cctf_encoding".into(),
                        label: format!("Encode {tf}"),
                        description: format!("Encode {space} transfer function ({tf})"),
                        cost: 12,
                        kind: StepKind::TransferEncode(tf),
                        op: EdgeOp::TransferEncode(tf),
                    },
                );
                enc
            };

            let hsv = ColourNode::Hsv(space);
            self.insert_edge(
                rgb_model_anchor.clone(),
                GraphEdge {
                    target: hsv.clone(),
                    function_name: "RGB_to_HSV".into(),
                    label: "RGB to HSV".into(),
                    description: format!("Convert {space} RGB to normalized HSV"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(rgb_to_hsv)),
                },
            );
            self.insert_edge(
                hsv,
                GraphEdge {
                    target: rgb_model_anchor.clone(),
                    function_name: "HSV_to_RGB".into(),
                    label: "HSV to RGB".into(),
                    description: format!("Convert normalized HSV to {space} RGB"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(hsv_to_rgb)),
                },
            );

            let hsl = ColourNode::Hsl(space);
            self.insert_edge(
                rgb_model_anchor.clone(),
                GraphEdge {
                    target: hsl.clone(),
                    function_name: "RGB_to_HSL".into(),
                    label: "RGB to HSL".into(),
                    description: format!("Convert {space} RGB to normalized HSL"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(rgb_to_hsl)),
                },
            );
            self.insert_edge(
                hsl,
                GraphEdge {
                    target: rgb_model_anchor.clone(),
                    function_name: "HSL_to_RGB".into(),
                    label: "HSL to RGB".into(),
                    description: format!("Convert normalized HSL to {space} RGB"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(hsl_to_rgb)),
                },
            );

            let ycbcr = ColourNode::YCbCr(space);
            let weights: YCbCrWeights<T> = match space {
                RgbSpace::Bt2020 => YCbCrWeights::Bt2020,
                _ => YCbCrWeights::Bt709,
            };
            self.insert_edge(
                rgb_model_anchor.clone(),
                GraphEdge {
                    target: ycbcr.clone(),
                    function_name: "RGB_to_YCbCr".into(),
                    label: "RGB to YCbCr".into(),
                    description: format!("Convert {space} RGB to full-range Y'CbCr"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(move |rgb| rgb_to_ycbcr(rgb, weights))),
                },
            );
            self.insert_edge(
                ycbcr,
                GraphEdge {
                    target: rgb_model_anchor,
                    function_name: "YCbCr_to_RGB".into(),
                    label: "YCbCr to RGB".into(),
                    description: format!("Convert full-range Y'CbCr to {space} RGB"),
                    cost: 10,
                    kind: StepKind::NonLinear,
                    op: EdgeOp::Fn(Arc::new(move |ycc| ycbcr_to_rgb(ycc, weights))),
                },
            );
        }

        let _ = (xyz_to_lms::<T>, lms_to_xyz::<T>);
    }
}

struct QueueState<'a, T> {
    cost: u32,
    hops: u32,
    node: &'a ColourNode<T>,
}

impl<T: PartialEq> Eq for QueueState<'_, T> {}

impl<T: PartialEq> PartialEq for QueueState<'_, T> {
    fn eq(&self, other: &Self) -> bool { self.cost == other.cost && self.hops == other.hops }
}

impl<T: PartialEq> Ord for QueueState<'_, T> {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .cmp(&self.cost)
            .then_with(|| other.hops.cmp(&self.hops))
    }
}

impl<T: PartialEq> PartialOrd for QueueState<'_, T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> { Some(self.cmp(other)) }
}

fn compile_stages<T: ColourFloat>(
    hops: &[(&ColourNode<T>, &GraphEdge<T>)],
) -> (Vec<CompiledStage<T>>, Vec<FusionGroup<T>>) {
    let mut stages = Vec::new();
    let mut fusion_groups = Vec::new();
    let mut pending_matrix: Option<(usize, usize, Mat3<T>)> = None;

    for (idx, (_, edge)) in hops.iter().enumerate() {
        match &edge.op {
            EdgeOp::Matrix(m) => {
                pending_matrix = Some(match pending_matrix {
                    Some((start, _, acc)) => (start, idx, mat3_mul(m, &acc)),
                    None => (idx, idx, *m),
                });
            }
            op => {
                if let Some((start, end, acc)) = pending_matrix.take() {
                    if end > start {
                        fusion_groups.push(FusionGroup {
                            start_step: start,
                            end_step: end,
                            matrix: acc,
                        });
                    }
                    stages.push(CompiledStage::Matrix(acc));
                }
                stages.push(match op {
                    EdgeOp::Matrix(_) => unreachable!(),
                    EdgeOp::TransferEncode(tf) => CompiledStage::TransferEncode(*tf),
                    EdgeOp::TransferDecode(tf) => CompiledStage::TransferDecode(*tf),
                    EdgeOp::XyzToLab(wp) => CompiledStage::XyzToLab(*wp),
                    EdgeOp::LabToXyz(wp) => CompiledStage::LabToXyz(*wp),
                    EdgeOp::XyzToOklab => CompiledStage::XyzToOklab,
                    EdgeOp::OklabToXyz => CompiledStage::OklabToXyz,
                    EdgeOp::Fn(f) => CompiledStage::Fn(Arc::clone(f)),
                });
            }
        }
    }

    if let Some((start, end, acc)) = pending_matrix {
        if end > start {
            fusion_groups.push(FusionGroup {
                start_step: start,
                end_step: end,
                matrix: acc,
            });
        }
        stages.push(CompiledStage::Matrix(acc));
    }

    (stages, fusion_groups)
}

/// Compiled colour conversion route produced by [`ConversionGraph::plan`].
///
/// Stores both the logical [`ConversionStep`] sequence (for route printing)
/// and the fused execution stages (for fast pixel/slice/image conversion in
/// precision `T`).
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, RouteFormat, plan};
///
/// let p = plan(&ColourNode::acescg(), &ColourNode::srgb())?;
/// let out = p.convert([0.5, 0.25, 0.1]);
/// assert!(out[0].is_finite());
/// assert!(p.format_route(RouteFormat::Short).contains("ACEScg"));
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
#[derive(Clone)]
pub struct ConversionPlan<T: ColourFloat = f64> {
    source: ColourNode<T>,
    target: ColourNode<T>,
    steps: Vec<ConversionStep<T>>,
    fusion_groups: Vec<FusionGroup<T>>,
    stages: Vec<CompiledStage<T>>,
}

impl<T: ColourFloat> fmt::Debug for ConversionPlan<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConversionPlan")
            .field("source", &self.source)
            .field("target", &self.target)
            .field("steps", &self.steps)
            .field("fusion_groups", &self.fusion_groups)
            .field("stages", &self.stages)
            .finish()
    }
}

impl<T: ColourFloat> ConversionPlan<T> {
    /// Returns the source [`ColourNode`].
    pub const fn source(&self) -> &ColourNode<T> { &self.source }

    /// Returns the target [`ColourNode`].
    pub const fn target(&self) -> &ColourNode<T> { &self.target }

    /// Returns the ordered logical conversion steps along this route.
    pub fn steps(&self) -> &[ConversionStep<T>] { &self.steps }

    /// Returns the fused 3x3 linear matrix groups detected in this route.
    pub fn fusion_groups(&self) -> &[FusionGroup<T>] { &self.fusion_groups }

    /// Returns `true` when `source == target` and no operations are required.
    pub fn is_identity(&self) -> bool { self.steps.is_empty() }

    /// Returns the single 3x3 matrix if the entire route reduces to a purely
    /// linear 3x3 transform (or [`identity_mat3()`] if `is_identity()`).
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, RgbSpace, plan};
    ///
    /// let p = plan(
    ///     &ColourNode::LinearRgb(RgbSpace::ProPhotoRgb),
    ///     &ColourNode::linear_srgb(),
    /// )?;
    /// assert!(p.fused_matrix().is_some());
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn fused_matrix(&self) -> Option<Mat3<T>> {
        if self.stages.is_empty() {
            return Some(identity_mat3());
        }
        if self.stages.len() == 1
            && let CompiledStage::Matrix(m) = self.stages[0]
        {
            return Some(m);
        }
        None
    }

    /// Converts a single 3-channel colour vector in precision `T` along this
    /// plan.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, plan};
    ///
    /// let p = plan(&ColourNode::srgb(), &ColourNode::oklab())?;
    /// let white = p.convert([1.0, 1.0, 1.0]);
    /// assert!((white[0] - 1.0).abs() < 2e-4);
    /// assert!(white[1].abs() < 2e-4);
    /// assert!(white[2].abs() < 2e-4);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    #[inline]
    pub fn convert(&self, mut value: Vec3<T>) -> Vec3<T> {
        for stage in &self.stages {
            value = match stage {
                CompiledStage::Matrix(m) => mat3_mul_vec3(m, value),
                CompiledStage::TransferEncode(tf) => tf.encode_rgb(value),
                CompiledStage::TransferDecode(tf) => tf.decode_rgb(value),
                CompiledStage::XyzToLab(wp) => xyz_to_lab(value, *wp),
                CompiledStage::LabToXyz(wp) => lab_to_xyz(value, *wp),
                CompiledStage::XyzToOklab => xyz_to_oklab(value),
                CompiledStage::OklabToXyz => oklab_to_xyz(value),
                CompiledStage::Fn(f) => f(value),
            };
        }
        value
    }

    /// Converts an interleaved 3-channel slice in precision `T` in place.
    ///
    /// Uses a fast fused 3x3 matrix loop when [`Self::fused_matrix`] is `Some`.
    ///
    /// # Errors
    ///
    /// Returns [`ColourError::InvalidSliceLength`] if `samples.len() % 3 != 0`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, plan_as};
    ///
    /// let p = plan_as::<f32>(&ColourNode::srgb(), &ColourNode::linear_srgb())?;
    /// let mut buf = [1.0_f32, 0.5, 0.0];
    /// p.convert_slice(&mut buf)?;
    /// assert!(buf[1] < 0.5);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn convert_slice(&self, samples: &mut [T]) -> Result<(), ColourError> {
        if !samples.len().is_multiple_of(3) {
            return Err(ColourError::InvalidSliceLength { len: samples.len() });
        }
        if self.is_identity() {
            return Ok(());
        }

        if let Some(m) = self.fused_matrix() {
            apply_matrix_slice(&m, samples);
            return Ok(());
        }

        #[cfg(feature = "parallel")]
        if samples.len() >= 12_288 {
            samples.par_chunks_mut(12_288).for_each(|chunk| {
                T::execute_stages_chunk_simd(&self.stages, chunk);
            });
            return Ok(());
        }

        T::execute_stages_chunk_simd(&self.stages, samples);
        Ok(())
    }

    /// Converts an [`RgbImage<T>`](fornax_core::RgbImage) in place.
    #[cfg(feature = "image")]
    pub fn convert_rgb_image(&self, image: &mut fornax_core::RgbImage<T>)
    where
        T: image::Primitive,
    {
        let _ = self.convert_slice(image.as_mut());
    }

    /// Formats this conversion route in the requested [`RouteFormat`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, RouteFormat, plan};
    ///
    /// let p = plan(&ColourNode::srgb(), &ColourNode::oklab())?;
    /// let mermaid = p.format_route(RouteFormat::Mermaid);
    /// assert!(mermaid.contains("flowchart LR"));
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn format_route(&self, format: RouteFormat) -> String { format_plan(self, format) }

    /// Formats this conversion route as a Mermaid flowchart (`flowchart LR`).
    pub fn to_mermaid(&self) -> String { format_plan_mermaid(self, &MermaidOptions::default()) }

    /// Formats this conversion route as a Mermaid flowchart with custom
    /// [`MermaidOptions`].
    pub fn to_mermaid_with(&self, options: &MermaidOptions) -> String {
        format_plan_mermaid(self, options)
    }

    /// Formats this conversion route as a Unicode vertical box-flow diagram.
    pub fn to_unicode(&self) -> String { format_plan_box_flow(self, true) }

    /// Formats this conversion route as an ASCII vertical box-flow diagram.
    pub fn to_ascii(&self) -> String { format_plan_box_flow(self, false) }

    /// Formats this conversion route as a Graphviz DOT `digraph`.
    pub fn to_dot(&self) -> String { format_plan_dot(self) }

    /// Formats this conversion route as a compact single-line arrow chain.
    pub fn describe_short(&self) -> String { format_plan_short(self) }

    /// Formats this conversion route as a numbered multi-line breakdown with
    /// matrices and fusion summaries.
    pub fn describe_detailed(&self) -> String { format_plan_detailed(self) }

    /// Prints this conversion route to standard output in `format`.
    pub fn print_route(&self, format: RouteFormat) {
        println!("{}", self.format_route(format));
    }
}

impl ConversionPlan<f64> {
    /// Converts a single `f32` 3-channel colour vector along this `f64` plan.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, plan};
    ///
    /// let p = plan(&ColourNode::srgb(), &ColourNode::linear_srgb())?;
    /// let lin = p.convert_f32([1.0, 0.0, 0.0]);
    /// assert!((lin[0] - 1.0).abs() < 1e-6);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    #[inline]
    pub fn convert_f32(&self, value: [f32; 3]) -> [f32; 3] {
        let out = self.convert([
            f64::from(value[0]),
            f64::from(value[1]),
            f64::from(value[2]),
        ]);
        [out[0] as f32, out[1] as f32, out[2] as f32]
    }

    /// Converts an interleaved `f64` 3-channel slice in place.
    ///
    /// # Errors
    ///
    /// Returns [`ColourError::InvalidSliceLength`] if `samples.len() % 3 != 0`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, plan};
    ///
    /// let p = plan(&ColourNode::srgb(), &ColourNode::linear_srgb())?;
    /// let mut buf = [1.0_f64, 0.0, 0.0, 0.0, 1.0, 0.0];
    /// p.convert_slice_f64(&mut buf)?;
    /// assert!((buf[0] - 1.0).abs() < 1e-12);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn convert_slice_f64(&self, samples: &mut [f64]) -> Result<(), ColourError> {
        self.convert_slice(samples)
    }

    /// Converts an interleaved `f32` 3-channel slice in place using this `f64`
    /// plan.
    ///
    /// Uses a fast direct `f32` 3x3 matrix loop when [`Self::fused_matrix`] is
    /// `Some`.
    ///
    /// # Errors
    ///
    /// Returns [`ColourError::InvalidSliceLength`] if `samples.len() % 3 != 0`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ColourNode, plan};
    ///
    /// let p = plan(&ColourNode::srgb(), &ColourNode::linear_srgb())?;
    /// let mut buf = [1.0_f32, 0.5, 0.0];
    /// p.convert_slice_f32(&mut buf)?;
    /// assert!(buf[1] < 0.5);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn convert_slice_f32(&self, samples: &mut [f32]) -> Result<(), ColourError> {
        if !samples.len().is_multiple_of(3) {
            return Err(ColourError::InvalidSliceLength { len: samples.len() });
        }
        if self.is_identity() {
            return Ok(());
        }

        if let Some(m) = self.fused_matrix() {
            let mf = cast_mat3_f32(&m);
            apply_matrix_slice(&mf, samples);
            return Ok(());
        }

        if let Some(stages_f32) = compile_stages_f32(&self.stages) {
            #[cfg(feature = "parallel")]
            if samples.len() >= 12_288 {
                samples.par_chunks_mut(12_288).for_each(|chunk| {
                    crate::simd::execute_stages_chunk_f32(&stages_f32, chunk);
                });
                return Ok(());
            }

            crate::simd::execute_stages_chunk_f32(&stages_f32, samples);
            return Ok(());
        }

        #[cfg(feature = "parallel")]
        if samples.len() >= 12_288 {
            samples.par_chunks_mut(12_288).for_each(|chunk| {
                for px in chunk.as_chunks_mut::<3>().0 {
                    let out = self.convert_f32([px[0], px[1], px[2]]);
                    px[0] = out[0];
                    px[1] = out[1];
                    px[2] = out[2];
                }
            });
            return Ok(());
        }

        for px in samples.as_chunks_mut::<3>().0 {
            let out = self.convert_f32([px[0], px[1], px[2]]);
            px[0] = out[0];
            px[1] = out[1];
            px[2] = out[2];
        }
        Ok(())
    }

    /// Converts an [`RgbImage<f32>`](fornax_core::RgbImage) in place.
    #[cfg(feature = "image")]
    pub fn convert_rgb_image_f32(&self, image: &mut fornax_core::RgbImage<f32>) {
        let _ = self.convert_slice_f32(image.as_mut());
    }

    /// Converts an [`RgbImage<f64>`](fornax_core::RgbImage) in place.
    #[cfg(feature = "image")]
    pub fn convert_rgb_image_f64(&self, image: &mut fornax_core::RgbImage<f64>) {
        let _ = self.convert_slice_f64(image.as_mut());
    }
}

impl<T: ColourFloat> fmt::Display for ConversionPlan<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.describe_short())
    }
}

fn cast_mat3_f32(m: &Mat3<f64>) -> Mat3<f32> {
    [
        [m[0][0] as f32, m[0][1] as f32, m[0][2] as f32],
        [m[1][0] as f32, m[1][1] as f32, m[1][2] as f32],
        [m[2][0] as f32, m[2][1] as f32, m[2][2] as f32],
    ]
}

fn cast_tf_f32(tf: TransferFunction<f64>) -> TransferFunction<f32> {
    match tf {
        TransferFunction::Linear => TransferFunction::Linear,
        TransferFunction::Srgb => TransferFunction::Srgb,
        TransferFunction::Gamma(g) => TransferFunction::Gamma(g as f32),
        TransferFunction::AdobeRgb => TransferFunction::AdobeRgb,
        TransferFunction::ProPhotoRgb => TransferFunction::ProPhotoRgb,
        TransferFunction::Bt709 => TransferFunction::Bt709,
        TransferFunction::Bt2020 => TransferFunction::Bt2020,
        TransferFunction::DciP3 => TransferFunction::DciP3,
        TransferFunction::Pq => TransferFunction::Pq,
        TransferFunction::Hlg => TransferFunction::Hlg,
        TransferFunction::AcesCct => TransferFunction::AcesCct,
    }
}

fn compile_stages_f32(stages: &[CompiledStage<f64>]) -> Option<Vec<CompiledStage<f32>>> {
    stages
        .iter()
        .map(|s| match s {
            CompiledStage::Matrix(m) => Some(CompiledStage::Matrix(cast_mat3_f32(m))),
            CompiledStage::TransferEncode(tf) => {
                Some(CompiledStage::TransferEncode(cast_tf_f32(*tf)))
            }
            CompiledStage::TransferDecode(tf) => {
                Some(CompiledStage::TransferDecode(cast_tf_f32(*tf)))
            }
            CompiledStage::XyzToLab(wp) => Some(CompiledStage::XyzToLab([
                wp[0] as f32,
                wp[1] as f32,
                wp[2] as f32,
            ])),
            CompiledStage::LabToXyz(wp) => Some(CompiledStage::LabToXyz([
                wp[0] as f32,
                wp[1] as f32,
                wp[2] as f32,
            ])),
            CompiledStage::XyzToOklab => Some(CompiledStage::XyzToOklab),
            CompiledStage::OklabToXyz => Some(CompiledStage::OklabToXyz),
            CompiledStage::Fn(_) => None,
        })
        .collect()
}

fn apply_matrix_slice<T: ColourFloat>(m: &Mat3<T>, samples: &mut [T]) {
    #[cfg(feature = "parallel")]
    if samples.len() >= 12_288 {
        samples.par_chunks_mut(12_288).for_each(|chunk| {
            T::apply_matrix_slice_simd(m, chunk);
        });
        return;
    }

    T::apply_matrix_slice_simd(m, samples);
}
