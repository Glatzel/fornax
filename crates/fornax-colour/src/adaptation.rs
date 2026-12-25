//! Chromatic adaptation transforms (CAT) matching `colour.adaptation`.

use std::fmt;
use std::str::FromStr;

use crate::error::ColourError;
use crate::math::{Mat3, Vec3, identity_mat3, mat3_diag, mat3_inv, mat3_mul, mat3_mul_vec3};
use crate::scalar::ColourFloat;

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

    /// Returns the 3x3 XYZ-to-cone-response matrix `M_A` for this transform in
    /// scalar precision `T`.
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
    ///     ChromaticAdaptationTransform::XyzScaling.matrix::<f64>(),
    ///     IDENTITY_MAT3
    /// );
    /// ```
    pub fn matrix<T: ColourFloat>(self) -> Mat3<T> {
        let r = |num: i128, den: i128| T::from_ratio(num, den);
        match self {
            Self::Bradford => [
                [r(8951, 10_000), r(2664, 10_000), r(-1614, 10_000)],
                [r(-7502, 10_000), r(17_135, 10_000), r(367, 10_000)],
                [r(389, 10_000), r(-685, 10_000), r(10_296, 10_000)],
            ],
            Self::Cat02 => [
                [r(7328, 10_000), r(4296, 10_000), r(-1624, 10_000)],
                [r(-7036, 10_000), r(16_975, 10_000), r(61, 10_000)],
                [r(30, 10_000), r(136, 10_000), r(9834, 10_000)],
            ],
            Self::Cat16 => [
                [
                    r(401_288, 1_000_000),
                    r(650_173, 1_000_000),
                    r(-51_461, 1_000_000),
                ],
                [
                    r(-250_268, 1_000_000),
                    r(1_204_414, 1_000_000),
                    r(45_854, 1_000_000),
                ],
                [
                    r(-2_079, 1_000_000),
                    r(48_952, 1_000_000),
                    r(953_127, 1_000_000),
                ],
            ],
            Self::VonKries => [
                [r(40_024, 100_000), r(70_760, 100_000), r(-8_081, 100_000)],
                [r(-22_630, 100_000), r(116_532, 100_000), r(4_570, 100_000)],
                [T::ZERO, T::ZERO, r(91_822, 100_000)],
            ],
            Self::Sharp => [
                [r(12_694, 10_000), r(-988, 10_000), r(-1706, 10_000)],
                [r(-8364, 10_000), r(18_006, 10_000), r(357, 10_000)],
                [r(297, 10_000), r(-315, 10_000), r(10_018, 10_000)],
            ],
            Self::XyzScaling => identity_mat3(),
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
/// let d65 = Illuminant::<f64>::D65.xyz();
/// let d50 = Illuminant::<f64>::D50.xyz();
/// let m = matrix_chromatic_adaptation(d65, d50, ChromaticAdaptationTransform::Bradford)?;
/// let adapted = mat3_mul_vec3(&m, d65);
/// assert!((adapted[0] - d50[0]).abs() < 1e-12);
/// assert!((adapted[2] - d50[2]).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn matrix_chromatic_adaptation<T: ColourFloat>(
    src_white_xyz: Vec3<T>,
    dst_white_xyz: Vec3<T>,
    cat: ChromaticAdaptationTransform,
) -> Result<Mat3<T>, ColourError> {
    if src_white_xyz == dst_white_xyz {
        return Ok(identity_mat3());
    }

    let m_a = cat.matrix::<T>();
    let m_a_inv = mat3_inv(&m_a)?;
    let src_cone = mat3_mul_vec3(&m_a, src_white_xyz);
    let dst_cone = mat3_mul_vec3(&m_a, dst_white_xyz);

    if src_cone
        .iter()
        .any(|v| !v.is_finite() || v.abs() < T::EPSILON_DET)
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
/// let d65 = Illuminant::<f64>::D65.xyz();
/// let d50 = Illuminant::<f64>::D50.xyz();
/// let adapted = chromatic_adaptation(d65, d65, d50, ChromaticAdaptationTransform::Cat16)?;
/// assert!((adapted[0] - d50[0]).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn chromatic_adaptation<T: ColourFloat>(
    xyz: Vec3<T>,
    src_white_xyz: Vec3<T>,
    dst_white_xyz: Vec3<T>,
    cat: ChromaticAdaptationTransform,
) -> Result<Vec3<T>, ColourError> {
    let mat = matrix_chromatic_adaptation(src_white_xyz, dst_white_xyz, cat)?;
    Ok(mat3_mul_vec3(&mat, xyz))
}
