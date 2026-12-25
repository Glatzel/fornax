//! Chromatic adaptation transforms (CAT) matching `colour.adaptation`.

use std::fmt;
use std::str::FromStr;

use crate::error::ColourError;
use crate::math::{IDENTITY_MAT3, Mat3, Vec3, mat3_diag, mat3_inv, mat3_mul, mat3_mul_vec3};

/// Chromatic adaptation transform method used to adapt CIE XYZ tristimulus
/// values between illuminant whitepoints.
///
/// # Examples
///
/// ```
/// use fornax_colour::ChromaticAdaptationTransform;
///
/// assert_eq!(
///     ChromaticAdaptationTransform::default(),
///     ChromaticAdaptationTransform::Bradford
/// );
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ChromaticAdaptationTransform {
    /// Bradford (Lam, 1985) — standard in ICC, DNG, and `colour-science`.
    #[default]
    Bradford,
    /// CAT02 (CIECAM02, Moroney et al., 2002).
    Cat02,
    /// CAT16 (CAM16, Li et al., 2017).
    Cat16,
    /// Von Kries (König-1894 / Hunt-Pointer-Estevez D65-normalized).
    VonKries,
    /// Sharp (Finlayson & Süsstrunk, 2000).
    Sharp,
    /// Direct XYZ scaling without cone-space transform.
    XyzScaling,
}

impl ChromaticAdaptationTransform {
    /// All supported chromatic adaptation transforms.
    pub const ALL: [Self; 6] = [
        Self::Bradford,
        Self::Cat02,
        Self::Cat16,
        Self::VonKries,
        Self::Sharp,
        Self::XyzScaling,
    ];

    /// Returns the human-readable name of this transform.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::ChromaticAdaptationTransform;
    ///
    /// assert_eq!(ChromaticAdaptationTransform::Bradford.name(), "Bradford");
    /// ```
    pub const fn name(self) -> &'static str {
        match self {
            Self::Bradford => "Bradford",
            Self::Cat02 => "CAT02",
            Self::Cat16 => "CAT16",
            Self::VonKries => "Von Kries",
            Self::Sharp => "Sharp",
            Self::XyzScaling => "XYZ Scaling",
        }
    }

    /// Returns the 3x3 XYZ-to-cone-response matrix `M_A` for this transform.
    ///
    /// # References
    ///
    /// * `colour.adaptation.CAT_BRADFORD`, `CAT_CAT02`, `CAT_CAT16`,
    ///   `CAT_VON_KRIES`, `CAT_SHARP`, `CAT_XYZ_SCALING` in
    ///   `colour-science/colour`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{ChromaticAdaptationTransform, IDENTITY_MAT3};
    ///
    /// assert_eq!(
    ///     ChromaticAdaptationTransform::XyzScaling.matrix(),
    ///     IDENTITY_MAT3
    /// );
    /// ```
    pub const fn matrix(self) -> Mat3 {
        match self {
            Self::Bradford => [
                [0.8951, 0.2664, -0.1614],
                [-0.7502, 1.7135, 0.0367],
                [0.0389, -0.0685, 1.0296],
            ],
            Self::Cat02 => [
                [0.7328, 0.4296, -0.1624],
                [-0.7036, 1.6975, 0.0061],
                [0.0030, 0.0136, 0.9834],
            ],
            Self::Cat16 => [
                [0.401288, 0.650173, -0.051461],
                [-0.250268, 1.204414, 0.045854],
                [-0.002079, 0.048952, 0.953127],
            ],
            Self::VonKries => [
                [0.40024, 0.70760, -0.08081],
                [-0.22630, 1.16532, 0.04570],
                [0.00000, 0.00000, 0.91822],
            ],
            Self::Sharp => [
                [1.2694, -0.0988, -0.1706],
                [-0.8364, 1.8006, 0.0357],
                [0.0297, -0.0315, 1.0018],
            ],
            Self::XyzScaling => IDENTITY_MAT3,
        }
    }
}

impl fmt::Display for ChromaticAdaptationTransform {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

impl FromStr for ChromaticAdaptationTransform {
    type Err = ColourError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value
            .trim()
            .to_ascii_lowercase()
            .replace(['_', '-', ' '], "")
            .as_str()
        {
            "bradford" => Ok(Self::Bradford),
            "cat02" => Ok(Self::Cat02),
            "cat16" => Ok(Self::Cat16),
            "vonkries" => Ok(Self::VonKries),
            "sharp" => Ok(Self::Sharp),
            "xyzscaling" => Ok(Self::XyzScaling),
            _ => Err(ColourError::InvalidParameter(
                format!("unknown chromatic adaptation transform '{value}'").into(),
            )),
        }
    }
}

/// Computes the 3x3 chromatic adaptation matrix mapping CIE XYZ from
/// `src_white_xyz` to `dst_white_xyz` using `cat`.
///
/// # Arguments
///
/// * `src_white_xyz` - Source illuminant whitepoint in CIE XYZ.
/// * `dst_white_xyz` - Target illuminant whitepoint in CIE XYZ.
/// * `cat` - Chromatic adaptation transform method.
///
/// # Returns
///
/// The 3x3 matrix `M_CAT = M_A^-1 * diag(rho_dst / rho_src) * M_A`.
///
/// # Errors
///
/// Returns [`ColourError::SingularMatrix`] if the cone response of
/// `src_white_xyz` has a zero/non-finite component.
///
/// # Examples
///
/// ```
/// use fornax_colour::{
///     ChromaticAdaptationTransform, Illuminant, mat3_mul_vec3, matrix_chromatic_adaptation,
/// };
///
/// let d65 = Illuminant::D65.xyz();
/// let d50 = Illuminant::D50.xyz();
/// let m = matrix_chromatic_adaptation(d65, d50, ChromaticAdaptationTransform::Bradford)?;
/// let adapted = mat3_mul_vec3(&m, d65);
/// assert!((adapted[0] - d50[0]).abs() < 1e-12);
/// assert!((adapted[2] - d50[2]).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn matrix_chromatic_adaptation(
    src_white_xyz: Vec3,
    dst_white_xyz: Vec3,
    cat: ChromaticAdaptationTransform,
) -> Result<Mat3, ColourError> {
    if src_white_xyz == dst_white_xyz {
        return Ok(IDENTITY_MAT3);
    }

    let m_a = cat.matrix();
    let m_a_inv = mat3_inv(&m_a)?;
    let src_cone = mat3_mul_vec3(&m_a, src_white_xyz);
    let dst_cone = mat3_mul_vec3(&m_a, dst_white_xyz);

    if src_cone.iter().any(|v| !v.is_finite() || v.abs() < 1e-12)
        || dst_cone.iter().any(|v| !v.is_finite())
    {
        return Err(ColourError::SingularMatrix(
            "degenerate whitepoint in chromatic adaptation".into(),
        ));
    }

    let scale = [
        dst_cone[0] / src_cone[0],
        dst_cone[1] / src_cone[1],
        dst_cone[2] / src_cone[2],
    ];
    Ok(mat3_mul(&m_a_inv, &mat3_mul(&mat3_diag(scale), &m_a)))
}

/// Adapts a CIE XYZ tristimulus vector from `src_white_xyz` to `dst_white_xyz`
/// using `cat`.
///
/// # Arguments
///
/// * `xyz` - Input CIE XYZ tristimulus values under `src_white_xyz`.
/// * `src_white_xyz` - Source illuminant whitepoint in CIE XYZ.
/// * `dst_white_xyz` - Target illuminant whitepoint in CIE XYZ.
/// * `cat` - Chromatic adaptation transform method.
///
/// # Returns
///
/// Adapted CIE XYZ tristimulus values under `dst_white_xyz`.
///
/// # Errors
///
/// Returns [`ColourError::SingularMatrix`] if `src_white_xyz` produces a
/// degenerate cone response.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ChromaticAdaptationTransform, Illuminant, chromatic_adaptation};
///
/// let d65 = Illuminant::D65.xyz();
/// let d50 = Illuminant::D50.xyz();
/// let adapted = chromatic_adaptation(d65, d65, d50, ChromaticAdaptationTransform::Cat16)?;
/// assert!((adapted[0] - d50[0]).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn chromatic_adaptation(
    xyz: Vec3,
    src_white_xyz: Vec3,
    dst_white_xyz: Vec3,
    cat: ChromaticAdaptationTransform,
) -> Result<Vec3, ColourError> {
    let mat = matrix_chromatic_adaptation(src_white_xyz, dst_white_xyz, cat)?;
    Ok(mat3_mul_vec3(&mat, xyz))
}
