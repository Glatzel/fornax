//! Standard RGB colourspaces and direct RGB/XYZ transforms
//! (`colour.models.rgb`).

use std::fmt;
use std::str::FromStr;

use crate::adaptation::{ChromaticAdaptationTransform, matrix_chromatic_adaptation};
use crate::error::ColourError;
use crate::illuminant::{Chromaticity, Illuminant};
use crate::math::{Mat3, Vec3, mat3_inv, mat3_mul, mat3_mul_vec3, normalised_primary_matrix};
use crate::scalar::ColourFloat;
use crate::transfer::TransferFunction;

/// Standard RGB colourspaces with primaries, reference whitepoint, and default
/// transfer function.
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, RgbSpace};
///
/// assert_eq!(RgbSpace::Srgb.whitepoint::<f64>(), Illuminant::D65);
/// assert_eq!(RgbSpace::AcesCg.whitepoint::<f64>(), Illuminant::D60);
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum RgbSpace {
    /// sRGB (IEC 61966-2-1, D65).
    #[default]
    Srgb,
    /// Display P3 (DCI-P3 primaries, D65 whitepoint, sRGB transfer).
    DisplayP3,
    /// DCI-P3 (SMPTE ST 431-2, DCI whitepoint, gamma 2.6).
    DciP3,
    /// Adobe RGB (1998) (D65, gamma 563/256).
    AdobeRgb,
    /// Adobe Wide Gamut RGB (D50, gamma 563/256).
    AdobeWideGamutRgb,
    /// ProPhoto RGB / ROMM RGB (D50, gamma 1.8 with toe).
    ProPhotoRgb,
    /// ITU-R BT.709 (D65, BT.709 OETF).
    Bt709,
    /// ITU-R BT.2020 (D65, BT.2020 OETF).
    Bt2020,
    /// ACES2065-1 (AP0 primaries, D60, linear).
    Aces2065_1,
    /// ACEScg (AP1 primaries, D60, linear).
    AcesCg,
    /// ACEScct (AP1 primaries, D60, ACEScct log/toe).
    AcesCct,
}

impl RgbSpace {
    /// All built-in [`RgbSpace`] variants.
    pub const ALL: [Self; 11] = [
        Self::Srgb,
        Self::DisplayP3,
        Self::DciP3,
        Self::AdobeRgb,
        Self::AdobeWideGamutRgb,
        Self::ProPhotoRgb,
        Self::Bt709,
        Self::Bt2020,
        Self::Aces2065_1,
        Self::AcesCg,
        Self::AcesCct,
    ];

    /// Returns the canonical human-readable name of this RGB colourspace.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::RgbSpace;
    ///
    /// assert_eq!(RgbSpace::Bt2020.name(), "ITU-R BT.2020");
    /// ```
    pub const fn name(self) -> &'static str {
        match self {
            Self::Srgb => "sRGB",
            Self::DisplayP3 => "Display P3",
            Self::DciP3 => "DCI-P3",
            Self::AdobeRgb => "Adobe RGB (1998)",
            Self::AdobeWideGamutRgb => "Adobe Wide Gamut RGB",
            Self::ProPhotoRgb => "ProPhoto RGB",
            Self::Bt709 => "ITU-R BT.709",
            Self::Bt2020 => "ITU-R BT.2020",
            Self::Aces2065_1 => "ACES2065-1",
            Self::AcesCg => "ACEScg",
            Self::AcesCct => "ACEScct",
        }
    }

    /// Returns the CIE 1931 `(x, y)` red, green, and blue primaries in scalar
    /// precision `T`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::RgbSpace;
    ///
    /// let primaries = RgbSpace::Srgb.primaries::<f64>();
    /// assert!((primaries[0].x - 0.64).abs() < 1e-12);
    /// ```
    pub fn primaries<T: ColourFloat>(self) -> [Chromaticity<T>; 3] {
        let c = |nx: i128, dx: i128, ny: i128, dy: i128| Chromaticity {
            x: T::from_ratio(nx, dx),
            y: T::from_ratio(ny, dy),
        };
        match self {
            Self::Srgb | Self::Bt709 => {
                [c(64, 100, 33, 100), c(30, 100, 60, 100), c(15, 100, 6, 100)]
            }
            Self::DisplayP3 | Self::DciP3 => [
                c(680, 1000, 320, 1000),
                c(265, 1000, 690, 1000),
                c(150, 1000, 60, 1000),
            ],
            Self::AdobeRgb => [c(64, 100, 33, 100), c(21, 100, 71, 100), c(15, 100, 6, 100)],
            Self::AdobeWideGamutRgb => [
                c(7347, 10_000, 2653, 10_000),
                c(1152, 10_000, 8264, 10_000),
                c(1566, 10_000, 177, 10_000),
            ],
            Self::ProPhotoRgb => [
                c(734_699, 1_000_000, 265_301, 1_000_000),
                c(159_597, 1_000_000, 840_403, 1_000_000),
                c(36_598, 1_000_000, 105, 1_000_000),
            ],
            Self::Bt2020 => [
                c(708, 1000, 292, 1000),
                c(170, 1000, 797, 1000),
                c(131, 1000, 46, 1000),
            ],
            Self::Aces2065_1 => [
                c(73_470, 100_000, 26_530, 100_000),
                c(0, 1, 1, 1),
                c(10, 100_000, -7_700, 100_000),
            ],
            Self::AcesCg | Self::AcesCct => [
                c(713, 1000, 293, 1000),
                c(165, 1000, 830, 1000),
                c(128, 1000, 44, 1000),
            ],
        }
    }

    /// Returns the reference illuminant whitepoint of this RGB colourspace.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{Illuminant, RgbSpace};
    ///
    /// assert_eq!(RgbSpace::ProPhotoRgb.whitepoint::<f64>(), Illuminant::D50);
    /// ```
    pub const fn whitepoint<T>(self) -> Illuminant<T> {
        match self {
            Self::Srgb | Self::DisplayP3 | Self::AdobeRgb | Self::Bt709 | Self::Bt2020 => {
                Illuminant::D65
            }
            Self::DciP3 => Illuminant::Dci,
            Self::AdobeWideGamutRgb | Self::ProPhotoRgb => Illuminant::D50,
            Self::Aces2065_1 | Self::AcesCg | Self::AcesCct => Illuminant::D60,
        }
    }

    /// Returns the default opto-electronic transfer function for this RGB
    /// colourspace.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{RgbSpace, TransferFunction};
    ///
    /// assert_eq!(RgbSpace::AcesCg.transfer::<f64>(), TransferFunction::Linear);
    /// assert_eq!(RgbSpace::Srgb.transfer::<f64>(), TransferFunction::Srgb);
    /// ```
    pub const fn transfer<T>(self) -> TransferFunction<T> {
        match self {
            Self::Srgb | Self::DisplayP3 => TransferFunction::Srgb,
            Self::DciP3 => TransferFunction::DciP3,
            Self::AdobeRgb | Self::AdobeWideGamutRgb => TransferFunction::AdobeRgb,
            Self::ProPhotoRgb => TransferFunction::ProPhotoRgb,
            Self::Bt709 => TransferFunction::Bt709,
            Self::Bt2020 => TransferFunction::Bt2020,
            Self::Aces2065_1 | Self::AcesCg => TransferFunction::Linear,
            Self::AcesCct => TransferFunction::AcesCct,
        }
    }

    /// Builds a full [`RgbColourspaceSpec`] with derived NPM matrices in
    /// precision `T`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::RgbSpace;
    ///
    /// let spec = RgbSpace::Srgb.spec::<f64>();
    /// assert_eq!(spec.name, "sRGB");
    /// ```
    pub fn spec<T: ColourFloat>(self) -> RgbColourspaceSpec<T> {
        RgbColourspaceSpec::new(
            self.name(),
            self.primaries::<T>(),
            self.whitepoint::<T>(),
            self.transfer::<T>(),
        )
        .expect("built-in RGB space primaries are non-singular")
    }

    /// Computes the 3x3 Normalised Primary Matrix mapping linear RGB to CIE XYZ
    /// at this colourspace's reference whitepoint.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{RgbSpace, mat3_mul_vec3};
    ///
    /// let m = RgbSpace::Srgb.matrix_rgb_to_xyz::<f64>();
    /// let red_xyz = mat3_mul_vec3(&m, [1.0, 0.0, 0.0]);
    /// assert!((red_xyz[0] - 0.4123908).abs() < 1e-6);
    /// assert!((red_xyz[1] - 0.2126390).abs() < 1e-6);
    /// ```
    pub fn matrix_rgb_to_xyz<T: ColourFloat>(self) -> Mat3<T> {
        normalised_primary_matrix(self.primaries::<T>(), self.whitepoint::<T>().xy())
            .expect("built-in RGB space primaries are non-singular")
    }

    /// Computes the 3x3 inverse Normalised Primary Matrix mapping CIE XYZ to
    /// linear RGB at this colourspace's reference whitepoint.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{RgbSpace, mat3_is_approx_identity, mat3_mul};
    ///
    /// let fwd = RgbSpace::Srgb.matrix_rgb_to_xyz::<f64>();
    /// let inv = RgbSpace::Srgb.matrix_xyz_to_rgb::<f64>();
    /// assert!(mat3_is_approx_identity(&mat3_mul(&fwd, &inv), 1e-12));
    /// ```
    pub fn matrix_xyz_to_rgb<T: ColourFloat>(self) -> Mat3<T> {
        mat3_inv(&self.matrix_rgb_to_xyz::<T>()).expect("built-in NPM is invertible")
    }
}

impl fmt::Display for RgbSpace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

impl FromStr for RgbSpace {
    type Err = ColourError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let norm = value
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '-', '_', '(', ')'], "");
        match norm.as_str() {
            "srgb" => Ok(Self::Srgb),
            "displayp3" => Ok(Self::DisplayP3),
            "dcip3" => Ok(Self::DciP3),
            "adobergb" | "adobergb1998" => Ok(Self::AdobeRgb),
            "adobewidegamutrgb" | "widegamutrgb" => Ok(Self::AdobeWideGamutRgb),
            "prophotorgb" | "rommrgb" => Ok(Self::ProPhotoRgb),
            "bt709" | "rec709" | "iturbt709" => Ok(Self::Bt709),
            "bt2020" | "rec2020" | "iturbt2020" => Ok(Self::Bt2020),
            "aces20651" | "aces" | "ap0" => Ok(Self::Aces2065_1),
            "acescg" | "ap1" => Ok(Self::AcesCg),
            "acescct" => Ok(Self::AcesCct),
            _ => Err(ColourError::UnknownNode(value.into())),
        }
    }
}

/// Complete specification of an RGB colourspace (built-in or user-defined).
///
/// # Examples
///
/// ```
/// use fornax_colour::{Chromaticity, Illuminant, RgbColourspaceSpec, TransferFunction};
///
/// let spec = RgbColourspaceSpec::new(
///     "Custom RGB",
///     [
///         Chromaticity::new(0.64, 0.33)?,
///         Chromaticity::new(0.30, 0.60)?,
///         Chromaticity::new(0.15, 0.06)?,
///     ],
///     Illuminant::D65,
///     TransferFunction::Srgb,
/// )?;
/// assert_eq!(spec.name, "Custom RGB");
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RgbColourspaceSpec<T: ColourFloat = f64> {
    /// Human-readable colourspace name.
    pub name: String,
    /// CIE 1931 `(x, y)` red, green, and blue primaries.
    pub primaries: [Chromaticity<T>; 3],
    /// Reference illuminant whitepoint.
    pub whitepoint: Illuminant<T>,
    /// Default opto-electronic transfer function.
    pub transfer: TransferFunction<T>,
    /// Normalised Primary Matrix (linear RGB -> CIE XYZ at `whitepoint`).
    pub matrix_rgb_to_xyz: Mat3<T>,
    /// Inverse Normalised Primary Matrix (CIE XYZ -> linear RGB at
    /// `whitepoint`).
    pub matrix_xyz_to_rgb: Mat3<T>,
}

impl<T: ColourFloat> RgbColourspaceSpec<T> {
    /// Constructs a new [`RgbColourspaceSpec`], deriving its NPM matrices from
    /// `primaries` and `whitepoint`.
    ///
    /// # Arguments
    ///
    /// * `name` - Human-readable colourspace name.
    /// * `primaries` - Red, green, and blue CIE 1931 `(x, y)` primaries.
    /// * `whitepoint` - Reference whitepoint illuminant.
    /// * `transfer` - Default OETF/EOTF transfer function.
    ///
    /// # Returns
    ///
    /// The validated [`RgbColourspaceSpec`].
    ///
    /// # Errors
    ///
    /// Returns [`ColourError::SingularMatrix`] if `primaries` are collinear or
    /// degenerate.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::{Illuminant, RgbColourspaceSpec, RgbSpace, TransferFunction};
    ///
    /// let spec = RgbColourspaceSpec::new(
    ///     "My sRGB",
    ///     RgbSpace::Srgb.primaries::<f64>(),
    ///     Illuminant::D65,
    ///     TransferFunction::Srgb,
    /// )?;
    /// assert_eq!(spec.whitepoint, Illuminant::D65);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn new(
        name: impl Into<String>,
        primaries: [Chromaticity<T>; 3],
        whitepoint: Illuminant<T>,
        transfer: TransferFunction<T>,
    ) -> Result<Self, ColourError> {
        let matrix_rgb_to_xyz = normalised_primary_matrix(primaries, whitepoint.xy())?;
        let matrix_xyz_to_rgb = mat3_inv(&matrix_rgb_to_xyz)?;
        Ok(Self {
            name: name.into(),
            primaries,
            whitepoint,
            transfer,
            matrix_rgb_to_xyz,
            matrix_xyz_to_rgb,
        })
    }
}

/// Computes the 3x3 matrix converting linear RGB from `src` to `dst`, applying
/// chromatic adaptation `cat` when whitepoints differ.
///
/// # Arguments
///
/// * `src` - Source RGB colourspace.
/// * `dst` - Target RGB colourspace.
/// * `cat` - Chromatic adaptation transform used when `src.whitepoint() !=
///   dst.whitepoint()`.
///
/// # Returns
///
/// The composed 3x3 linear transformation matrix.
///
/// # Errors
///
/// Returns [`ColourError::SingularMatrix`] if chromatic adaptation fails.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ChromaticAdaptationTransform, RgbSpace, mat3_mul_vec3, matrix_rgb_to_rgb};
///
/// let m = matrix_rgb_to_rgb::<f64>(
///     RgbSpace::ProPhotoRgb,
///     RgbSpace::Srgb,
///     ChromaticAdaptationTransform::Bradford,
/// )?;
/// let white = mat3_mul_vec3(&m, [1.0, 1.0, 1.0]);
/// assert!((white[0] - 1.0).abs() < 1e-6);
/// assert!((white[1] - 1.0).abs() < 1e-6);
/// assert!((white[2] - 1.0).abs() < 1e-6);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn matrix_rgb_to_rgb<T: ColourFloat>(
    src: RgbSpace,
    dst: RgbSpace,
    cat: ChromaticAdaptationTransform,
) -> Result<Mat3<T>, ColourError> {
    let src_to_xyz = src.matrix_rgb_to_xyz::<T>();
    let xyz_to_dst = dst.matrix_xyz_to_rgb::<T>();
    if src.whitepoint::<T>() == dst.whitepoint::<T>() {
        return Ok(mat3_mul(&xyz_to_dst, &src_to_xyz));
    }
    let adapt = matrix_chromatic_adaptation(
        src.whitepoint::<T>().xyz(),
        dst.whitepoint::<T>().xyz(),
        cat,
    )?;
    Ok(mat3_mul(&xyz_to_dst, &mat3_mul(&adapt, &src_to_xyz)))
}

/// Converts an RGB triplet in `space` to CIE XYZ at `space.whitepoint()`,
/// optionally decoding its transfer function first.
///
/// # Arguments
///
/// * `rgb` - Input RGB triplet.
/// * `space` - Source RGB colourspace.
/// * `decode_transfer` - If `true`, decodes `space.transfer()` before applying
///   the NPM.
///
/// # Returns
///
/// CIE XYZ tristimulus triplet at `space.whitepoint()`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{RgbSpace, rgb_to_xyz};
///
/// let xyz = rgb_to_xyz([1.0_f64, 0.0, 0.0], RgbSpace::Srgb, true);
/// assert!((xyz[0] - 0.4123908).abs() < 1e-6);
/// ```
pub fn rgb_to_xyz<T: ColourFloat>(rgb: Vec3<T>, space: RgbSpace, decode_transfer: bool) -> Vec3<T> {
    let linear = if decode_transfer {
        space.transfer::<T>().decode_rgb(rgb)
    } else {
        rgb
    };
    mat3_mul_vec3(&space.matrix_rgb_to_xyz::<T>(), linear)
}

/// Converts a CIE XYZ triplet at `space.whitepoint()` to RGB in `space`,
/// optionally encoding its transfer function.
///
/// # Arguments
///
/// * `xyz` - Input CIE XYZ tristimulus triplet at `space.whitepoint()`.
/// * `space` - Target RGB colourspace.
/// * `encode_transfer` - If `true`, applies `space.transfer()` after the
///   inverse NPM.
///
/// # Returns
///
/// RGB triplet in `space`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, RgbSpace, xyz_to_rgb};
///
/// let rgb = xyz_to_rgb(Illuminant::<f64>::D65.xyz(), RgbSpace::Srgb, true);
/// assert!((rgb[0] - 1.0).abs() < 1e-6);
/// assert!((rgb[1] - 1.0).abs() < 1e-6);
/// assert!((rgb[2] - 1.0).abs() < 1e-6);
/// ```
pub fn xyz_to_rgb<T: ColourFloat>(xyz: Vec3<T>, space: RgbSpace, encode_transfer: bool) -> Vec3<T> {
    let linear = mat3_mul_vec3(&space.matrix_xyz_to_rgb::<T>(), xyz);
    if encode_transfer {
        space.transfer::<T>().encode_rgb(linear)
    } else {
        linear
    }
}

/// Directly converts an RGB triplet from `src` to `dst` with optional transfer
/// decoding/encoding and chromatic adaptation.
///
/// # Arguments
///
/// * `rgb` - Input RGB triplet.
/// * `src` - Source RGB colourspace.
/// * `dst` - Target RGB colourspace.
/// * `cat` - Chromatic adaptation transform used when whitepoints differ.
/// * `decode_src_transfer` - If `true`, decodes `src.transfer()` first.
/// * `encode_dst_transfer` - If `true`, encodes `dst.transfer()` at the end.
///
/// # Returns
///
/// Converted RGB triplet in `dst`.
///
/// # Errors
///
/// Returns [`ColourError::SingularMatrix`] if chromatic adaptation fails.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ChromaticAdaptationTransform, RgbSpace, rgb_to_rgb};
///
/// let out = rgb_to_rgb(
///     [1.0_f64, 1.0, 1.0],
///     RgbSpace::ProPhotoRgb,
///     RgbSpace::Srgb,
///     ChromaticAdaptationTransform::Bradford,
///     true,
///     true,
/// )?;
/// assert!((out[0] - 1.0).abs() < 1e-6);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn rgb_to_rgb<T: ColourFloat>(
    rgb: Vec3<T>,
    src: RgbSpace,
    dst: RgbSpace,
    cat: ChromaticAdaptationTransform,
    decode_src_transfer: bool,
    encode_dst_transfer: bool,
) -> Result<Vec3<T>, ColourError> {
    let linear_src = if decode_src_transfer {
        src.transfer::<T>().decode_rgb(rgb)
    } else {
        rgb
    };
    let mat = matrix_rgb_to_rgb::<T>(src, dst, cat)?;
    let linear_dst = mat3_mul_vec3(&mat, linear_src);
    Ok(if encode_dst_transfer {
        dst.transfer::<T>().encode_rgb(linear_dst)
    } else {
        linear_dst
    })
}
