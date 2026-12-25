//! CIE 1931 2-degree standard observer chromaticity coordinates and
//! illuminants.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use crate::error::ColourError;
use crate::math::Vec3;
use crate::scalar::ColourFloat;

/// CIE 1931 `(x, y)` chromaticity coordinates.
///
/// # Examples
///
/// ```
/// use fornax_colour::Chromaticity;
///
/// let d65 = Chromaticity::new(0.3127_f64, 0.3290)?;
/// let xyz = d65.to_xyz();
/// assert!((xyz[1] - 1.0).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Chromaticity<T = f64> {
    /// CIE `x` chromaticity coordinate.
    pub x: T,
    /// CIE `y` chromaticity coordinate (`> 0.0`).
    pub y: T,
}

impl<T: ColourFloat> Chromaticity<T> {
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
    /// let xy = Chromaticity::new(0.3127_f64, 0.3290)?;
    /// assert!((xy.x - 0.3127).abs() < 1e-12);
    /// # Ok::<(), fornax_colour::ColourError>(())
    /// ```
    pub fn new(x: T, y: T) -> Result<Self, ColourError> {
        if !x.is_finite() || !y.is_finite() || y <= T::ZERO {
            return Err(ColourError::InvalidParameter(
                format!("chromaticity ({x}, {y}) must be finite with y > 0").into(),
            ));
        }
        Ok(Self {
            x: if x == T::ZERO { T::ZERO } else { x },
            y,
        })
    }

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
    /// let xyz = Illuminant::<f64>::E.xy().to_xyz();
    /// assert!((xyz[0] - 1.0).abs() < 1e-12);
    /// assert!((xyz[1] - 1.0).abs() < 1e-12);
    /// assert!((xyz[2] - 1.0).abs() < 1e-12);
    /// ```
    #[inline]
    pub fn to_xyz(self) -> Vec3<T> {
        [self.x / self.y, T::ONE, (T::ONE - self.x - self.y) / self.y]
    }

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
    /// let xy = Chromaticity::from_xyz([1.0_f64, 1.0, 1.0]).expect("non-zero XYZ");
    /// assert!((xy.x - 1.0 / 3.0).abs() < 1e-12);
    /// assert!((xy.y - 1.0 / 3.0).abs() < 1e-12);
    /// ```
    pub fn from_xyz(xyz: Vec3<T>) -> Option<Self> {
        let sum = xyz[0] + xyz[1] + xyz[2];
        if !sum.is_finite() || sum <= T::ZERO || xyz[1] <= T::ZERO {
            return None;
        }
        Self::new(xyz[0] / sum, xyz[1] / sum).ok()
    }
}

impl<T: ColourFloat> PartialEq for Chromaticity<T> {
    fn eq(&self, other: &Self) -> bool {
        self.x.to_canonical_bits() == other.x.to_canonical_bits()
            && self.y.to_canonical_bits() == other.y.to_canonical_bits()
    }
}

impl<T: ColourFloat> Eq for Chromaticity<T> {}

impl<T: ColourFloat> Hash for Chromaticity<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.x.to_canonical_bits().hash(state);
        self.y.to_canonical_bits().hash(state);
    }
}

impl<T: ColourFloat> fmt::Display for Chromaticity<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "({:.5}, {:.5})",
            self.x.to_f64(),
            self.y.to_f64()
        )
    }
}

/// CIE 1931 2-degree standard observer illuminants and custom whitepoints.
///
/// # Examples
///
/// ```
/// use fornax_colour::Illuminant;
///
/// let d65: Illuminant = Illuminant::D65;
/// assert_eq!(d65.name(), "D65");
/// assert!((d65.xy().x - 0.3127).abs() < 1e-12);
/// ```
#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Illuminant<T = f64> {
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
    Custom(Chromaticity<T>),
}

impl<T: ColourFloat> Illuminant<T> {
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
    /// assert!((Illuminant::<f64>::D50.xy().x - 0.34567).abs() < 1e-12);
    /// ```
    pub fn xy(self) -> Chromaticity<T> {
        let ratio = |nx: i128, dx: i128, ny: i128, dy: i128| Chromaticity {
            x: T::from_ratio(nx, dx),
            y: T::from_ratio(ny, dy),
        };
        match self {
            Self::A => ratio(44_757, 100_000, 40_745, 100_000),
            Self::B => ratio(34_842, 100_000, 35_161, 100_000),
            Self::C => ratio(31_006, 100_000, 31_616, 100_000),
            Self::D50 => ratio(34_567, 100_000, 35_850, 100_000),
            Self::D55 => ratio(33_242, 100_000, 34_743, 100_000),
            Self::D60 => ratio(32_168, 100_000, 33_767, 100_000),
            Self::D65 => ratio(31_270, 100_000, 32_900, 100_000),
            Self::D75 => ratio(29_902, 100_000, 31_485, 100_000),
            Self::E => ratio(1, 3, 1, 3),
            Self::Dci => ratio(31_400, 100_000, 35_100, 100_000),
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
    /// let d65 = Illuminant::<f64>::D65.xyz();
    /// assert!((d65[0] - 0.95046).abs() < 1e-4);
    /// assert!((d65[1] - 1.0).abs() < 1e-12);
    /// assert!((d65[2] - 1.08906).abs() < 1e-4);
    /// ```
    #[inline]
    pub fn xyz(self) -> Vec3<T> { self.xy().to_xyz() }

    /// Returns the human-readable name of this illuminant.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::Illuminant;
    ///
    /// assert_eq!(Illuminant::<f64>::Dci.name(), "DCI");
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

impl<T: ColourFloat> PartialEq for Illuminant<T> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::A, Self::A)
            | (Self::B, Self::B)
            | (Self::C, Self::C)
            | (Self::D50, Self::D50)
            | (Self::D55, Self::D55)
            | (Self::D60, Self::D60)
            | (Self::D65, Self::D65)
            | (Self::D75, Self::D75)
            | (Self::E, Self::E)
            | (Self::Dci, Self::Dci) => true,
            (Self::Custom(a), Self::Custom(b)) => a == b,
            _ => false,
        }
    }
}

impl<T: ColourFloat> Eq for Illuminant<T> {}

impl<T: ColourFloat> Hash for Illuminant<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        if let Self::Custom(xy) = self {
            xy.hash(state);
        }
    }
}

impl<T: ColourFloat> fmt::Display for Illuminant<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Custom(xy) => write!(formatter, "Custom{xy}"),
            _ => formatter.write_str(self.name()),
        }
    }
}

impl<T: ColourFloat> FromStr for Illuminant<T> {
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
/// let cct = xy_to_cct(Illuminant::<f64>::D65.xy());
/// assert!((cct - 6504.0).abs() < 25.0);
/// ```
pub fn xy_to_cct<T: ColourFloat>(xy: Chromaticity<T>) -> T {
    let n = (xy.x - T::from_ratio(3320, 10_000)) / (T::from_ratio(1858, 10_000) - xy.y);
    let c3 = T::from_i32(449) * n * n * n;
    let c2 = T::from_i32(3525) * n * n;
    let c1 = T::from_ratio(68_233, 10) * n;
    c3 + c2 + c1 + T::from_ratio(552_033, 100)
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
/// let xy = cct_to_xy(6500.0_f64);
/// assert!((xy.x - 0.313).abs() < 0.01);
/// assert!((xy.y - 0.324).abs() < 0.01);
/// ```
pub fn cct_to_xy<T: ColourFloat>(cct: T) -> Chromaticity<T> {
    let t = cct.clamp(T::from_i32(1667), T::from_i32(25_000));
    let t2 = t * t;
    let t3 = t2 * t;
    let x = if t <= T::from_i32(4000) {
        T::from_ratio(-266_123_900, 1) / t3 - T::from_ratio(234_358_900, 1_000) / t2
            + T::from_ratio(877_695_600, 1_000_000) / t
            + T::from_ratio(179_910, 1_000_000)
    } else {
        T::from_ratio(-3_025_846_900, 1) / t3
            + T::from_ratio(2_107_037_900, 1_000) / t2
            + T::from_ratio(222_634_700, 1_000_000) / t
            + T::from_ratio(240_390, 1_000_000)
    };
    let x2 = x * x;
    let x3 = x2 * x;
    let y = if t <= T::from_i32(2222) {
        T::from_ratio(-110_638_140, 100_000_000) * x3 - T::from_ratio(134_811_020, 100_000_000) * x2
            + T::from_ratio(218_555_832, 100_000_000) * x
            - T::from_ratio(20_219_683, 100_000_000)
    } else if t <= T::from_i32(4000) {
        T::from_ratio(-95_494_760, 100_000_000) * x3 - T::from_ratio(137_418_593, 100_000_000) * x2
            + T::from_ratio(209_137_015, 100_000_000) * x
            - T::from_ratio(16_748_867, 100_000_000)
    } else {
        T::from_ratio(308_175_800, 100_000_000) * x3 - T::from_ratio(587_338_670, 100_000_000) * x2
            + T::from_ratio(375_112_997, 100_000_000) * x
            - T::from_ratio(37_001_483, 100_000_000)
    };
    Chromaticity { x, y }
}
