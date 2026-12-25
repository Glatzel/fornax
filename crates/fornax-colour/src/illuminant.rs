//! CIE 1931 2-degree standard observer chromaticity coordinates and
//! illuminants.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use crate::error::ColourError;
use crate::math::Vec3;

/// CIE 1931 `(x, y)` chromaticity coordinates.
///
/// # Examples
///
/// ```
/// use fornax_colour::Chromaticity;
///
/// let d65 = Chromaticity::new(0.3127, 0.3290)?;
/// let xyz = d65.to_xyz();
/// assert!((xyz[1] - 1.0).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Chromaticity {
    /// CIE `x` chromaticity coordinate.
    pub x: f64,
    /// CIE `y` chromaticity coordinate (`> 0.0`).
    pub y: f64,
}

impl Chromaticity {
    /// Creates validated CIE 1931 `(x, y)` chromaticity coordinates.
    ///
    /// # Arguments
    ///
    /// * `x` - Finite CIE `x` coordinate.
    /// * `y` - Finite CIE `y` coordinate strictly greater than `0.0`.
    ///
    /// # Returns
    ///
    /// A validated [`Chromaticity`] value.
    ///
    /// # Errors
    ///
    /// Returns [`ColourError::InvalidParameter`] if `x` or `y` is non-finite
    /// or `y <= 0.0`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::Chromaticity;
    ///
    /// let xy = Chromaticity::new(0.3127, 0.3290)?;
    /// assert!((xy.x - 0.3127).abs() < 1e-12);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn new(x: f64, y: f64) -> Result<Self, ColourError> {
        if !x.is_finite() || !y.is_finite() || y <= 0.0 {
            return Err(ColourError::InvalidParameter(
                format!("chromaticity ({x}, {y}) must be finite with y > 0").into(),
            ));
        }
        Ok(Self {
            x: if x == 0.0 { 0.0 } else { x },
            y,
        })
    }

    pub(crate) const fn from_xy_unchecked(x: f64, y: f64) -> Self { Self { x, y } }

    /// Converts `(x, y)` chromaticity to CIE XYZ tristimulus values with `Y =
    /// 1.0`.
    ///
    /// # Returns
    ///
    /// `[x / y, 1.0, (1.0 - x - y) / y]`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::Illuminant;
    ///
    /// let xyz = Illuminant::E.xy().to_xyz();
    /// assert!((xyz[0] - 1.0).abs() < 1e-12);
    /// assert!((xyz[1] - 1.0).abs() < 1e-12);
    /// assert!((xyz[2] - 1.0).abs() < 1e-12);
    /// ```
    #[inline]
    pub const fn to_xyz(self) -> Vec3 { [self.x / self.y, 1.0, (1.0 - self.x - self.y) / self.y] }

    /// Extracts `(x, y)` chromaticity from CIE XYZ tristimulus values.
    ///
    /// # Arguments
    ///
    /// * `xyz` - CIE XYZ tristimulus vector.
    ///
    /// # Returns
    ///
    /// `Some(Chromaticity)` when `X + Y + Z > 0` and `Y > 0`, or `None` for
    /// black/degenerate tristimulus values.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::Chromaticity;
    ///
    /// let xy = Chromaticity::from_xyz([1.0, 1.0, 1.0]).expect("non-zero XYZ");
    /// assert!((xy.x - 1.0 / 3.0).abs() < 1e-12);
    /// assert!((xy.y - 1.0 / 3.0).abs() < 1e-12);
    /// ```
    pub fn from_xyz(xyz: Vec3) -> Option<Self> {
        let sum = xyz[0] + xyz[1] + xyz[2];
        if !sum.is_finite() || sum <= 0.0 || xyz[1] <= 0.0 {
            return None;
        }
        Self::new(xyz[0] / sum, xyz[1] / sum).ok()
    }
}

#[inline]
fn canonical_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0_f64.to_bits()
    } else {
        v.to_bits()
    }
}

impl PartialEq for Chromaticity {
    fn eq(&self, other: &Self) -> bool {
        canonical_bits(self.x) == canonical_bits(other.x)
            && canonical_bits(self.y) == canonical_bits(other.y)
    }
}

impl Eq for Chromaticity {}

impl Hash for Chromaticity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        canonical_bits(self.x).hash(state);
        canonical_bits(self.y).hash(state);
    }
}

impl fmt::Display for Chromaticity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "({:.5}, {:.5})", self.x, self.y)
    }
}

/// CIE 1931 2-degree standard observer illuminants and custom whitepoints.
///
/// # Examples
///
/// ```
/// use fornax_colour::Illuminant;
///
/// let d65 = Illuminant::D65;
/// assert_eq!(d65.name(), "D65");
/// assert!((d65.xy().x - 0.3127).abs() < 1e-12);
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Illuminant {
    /// CIE Standard Illuminant A (tungsten, ~2856 K).
    A,
    /// CIE Illuminant B (obsolete direct sunlight, ~4874 K).
    B,
    /// CIE Illuminant C (obsolete average daylight, ~6774 K).
    C,
    /// CIE Daylight D50 (~5003 K, ICC/DNG PCS).
    D50,
    /// CIE Daylight D55 (~5503 K).
    D55,
    /// ACES D60 whitepoint (~6000 K).
    D60,
    /// CIE Daylight D65 (~6504 K, sRGB / BT.709 / BT.2020).
    #[default]
    D65,
    /// CIE Daylight D75 (~7504 K).
    D75,
    /// Equal-energy illuminant E (`(1/3, 1/3)`).
    E,
    /// DCI-P3 cinema projector whitepoint (`(0.314, 0.351)`).
    Dci,
    /// Custom CIE 1931 `(x, y)` whitepoint.
    Custom(Chromaticity),
}

impl Illuminant {
    /// All built-in standard illuminant variants (excluding
    /// [`Illuminant::Custom`]).
    pub const STANDARD: [Self; 10] = [
        Self::A,
        Self::B,
        Self::C,
        Self::D50,
        Self::D55,
        Self::D60,
        Self::D65,
        Self::D75,
        Self::E,
        Self::Dci,
    ];

    /// Returns the CIE 1931 2-degree `(x, y)` chromaticity of this illuminant.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::Illuminant;
    ///
    /// assert!((Illuminant::D50.xy().x - 0.34567).abs() < 1e-12);
    /// ```
    pub const fn xy(self) -> Chromaticity {
        match self {
            Self::A => Chromaticity::from_xy_unchecked(0.44757, 0.40745),
            Self::B => Chromaticity::from_xy_unchecked(0.34842, 0.35161),
            Self::C => Chromaticity::from_xy_unchecked(0.31006, 0.31616),
            Self::D50 => Chromaticity::from_xy_unchecked(0.34567, 0.35850),
            Self::D55 => Chromaticity::from_xy_unchecked(0.33242, 0.34743),
            Self::D60 => Chromaticity::from_xy_unchecked(0.32168, 0.33767),
            Self::D65 => Chromaticity::from_xy_unchecked(0.31270, 0.32900),
            Self::D75 => Chromaticity::from_xy_unchecked(0.29902, 0.31485),
            Self::E => Chromaticity::from_xy_unchecked(1.0 / 3.0, 1.0 / 3.0),
            Self::Dci => Chromaticity::from_xy_unchecked(0.31400, 0.35100),
            Self::Custom(xy) => xy,
        }
    }

    /// Returns the CIE XYZ tristimulus whitepoint normalized to `Y = 1.0`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::Illuminant;
    ///
    /// let d65 = Illuminant::D65.xyz();
    /// assert!((d65[0] - 0.95046).abs() < 1e-4);
    /// assert!((d65[1] - 1.0).abs() < 1e-12);
    /// assert!((d65[2] - 1.08906).abs() < 1e-4);
    /// ```
    #[inline]
    pub const fn xyz(self) -> Vec3 { self.xy().to_xyz() }

    /// Returns the human-readable name of this illuminant.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::Illuminant;
    ///
    /// assert_eq!(Illuminant::Dci.name(), "DCI");
    /// ```
    pub const fn name(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::D50 => "D50",
            Self::D55 => "D55",
            Self::D60 => "D60",
            Self::D65 => "D65",
            Self::D75 => "D75",
            Self::E => "E",
            Self::Dci => "DCI",
            Self::Custom(_) => "Custom",
        }
    }
}

impl fmt::Display for Illuminant {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Custom(xy) => write!(formatter, "Custom{xy}"),
            _ => formatter.write_str(self.name()),
        }
    }
}

impl FromStr for Illuminant {
    type Err = ColourError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "a" => Ok(Self::A),
            "b" => Ok(Self::B),
            "c" => Ok(Self::C),
            "d50" => Ok(Self::D50),
            "d55" => Ok(Self::D55),
            "d60" => Ok(Self::D60),
            "d65" => Ok(Self::D65),
            "d75" => Ok(Self::D75),
            "e" => Ok(Self::E),
            "dci" | "dci-p3" => Ok(Self::Dci),
            _ => Err(ColourError::InvalidParameter(
                format!("unknown illuminant '{value}'").into(),
            )),
        }
    }
}

/// Estimates correlated color temperature (CCT, in kelvin) from CIE 1931
/// chromaticity using McCamy's cubic approximation.
///
/// # Arguments
///
/// * `xy` - CIE 1931 `(x, y)` chromaticity coordinates.
///
/// # Returns
///
/// Approximate CCT in kelvin.
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, xy_to_cct};
///
/// let cct = xy_to_cct(Illuminant::D65.xy());
/// assert!((cct - 6504.0).abs() < 25.0);
/// ```
pub fn xy_to_cct(xy: Chromaticity) -> f64 {
    let n = (xy.x - 0.3320) / (0.1858 - xy.y);
    6823.3_f64.mul_add(n, 3525.0_f64.mul_add(n * n, 449.0 * n * n * n)) + 5520.33
}

/// Computes CIE 1931 `(x, y)` chromaticity on the Planckian locus from CCT
/// (clamped to `1667..=25000` K) using Kim et al.'s approximation.
///
/// # Arguments
///
/// * `cct` - Correlated color temperature in kelvin.
///
/// # Returns
///
/// Approximate Planckian-locus [`Chromaticity`].
///
/// # Examples
///
/// ```
/// use fornax_colour::cct_to_xy;
///
/// let xy = cct_to_xy(6500.0);
/// assert!((xy.x - 0.313).abs() < 0.01);
/// assert!((xy.y - 0.324).abs() < 0.01);
/// ```
pub fn cct_to_xy(cct: f64) -> Chromaticity {
    let t = cct.clamp(1667.0, 25000.0);
    let t2 = t * t;
    let t3 = t2 * t;
    let x = if t <= 4000.0 {
        -0.266_123_9e9 / t3 - 0.234_358_9e6 / t2 + 0.877_695_6e3 / t + 0.179_910
    } else {
        -3.025_846_9e9 / t3 + 2.107_037_9e6 / t2 + 0.222_634_7e3 / t + 0.240_390
    };
    let y = if t <= 2222.0 {
        2.185_558_32_f64.mul_add(
            x,
            1.348_110_20_f64.mul_add(-(x * x), -1.106_381_4 * x * x * x),
        ) - 0.202_196_83
    } else if t <= 4000.0 {
        2.091_370_15_f64.mul_add(
            x,
            1.374_185_93_f64.mul_add(-(x * x), -0.954_947_6 * x * x * x),
        ) - 0.167_488_67
    } else {
        3.751_129_97_f64.mul_add(
            x,
            5.873_386_70_f64.mul_add(-(x * x), 3.081_758_0 * x * x * x),
        ) - 0.370_014_83
    };
    Chromaticity::from_xy_unchecked(x, y)
}
