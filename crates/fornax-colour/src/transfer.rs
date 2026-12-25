//! Opto-electronic and electro-optical transfer functions (OETF / EOTF).

use std::fmt;

use crate::math::{Vec3, spow};
use crate::scalar::ColourFloat;

/// Opto-electronic / electro-optical transfer function for RGB colourspaces.
///
/// # Examples
///
/// ```
/// use fornax_colour::TransferFunction;
///
/// let encoded = TransferFunction::Srgb.encode(0.2_f64);
/// let decoded = TransferFunction::Srgb.decode(encoded);
/// assert!((decoded - 0.2).abs() < 1e-12);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum TransferFunction<T = f64> {
    /// Linear (identity) transfer function.
    #[default]
    Linear,
    /// IEC 61966-2-1 sRGB transfer function (extended sign-preserving domain).
    Srgb,
    /// Pure power-law gamma `x^(1 / gamma)` (extended sign-preserving domain).
    Gamma(T),
    /// Adobe RGB (1998) gamma `563 / 256` (~2.19921875).
    AdobeRgb,
    /// ProPhoto RGB (ROMM RGB, gamma 1.8 with linear toe).
    ProPhotoRgb,
    /// ITU-R BT.709 OETF / inverse.
    Bt709,
    /// ITU-R BT.2020 OETF / inverse (12-bit precision constants).
    Bt2020,
    /// DCI-P3 pure gamma `2.6`.
    DciP3,
    /// SMPTE ST 2084 Perceptual Quantizer (PQ), normalized `[0, 1]`.
    Pq,
    /// ITU-R BT.2100 Hybrid Log-Gamma (HLG) OETF / inverse.
    Hlg,
    /// ACEScct (Academy S-2016-001) quasi-logarithmic encoding.
    AcesCct,
}

impl<T: ColourFloat> TransferFunction<T> {
    /// Returns the human-readable name of this transfer function.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::TransferFunction;
    ///
    /// assert_eq!(TransferFunction::<f64>::Srgb.name(), "sRGB");
    /// assert_eq!(TransferFunction::<f64>::AcesCct.name(), "ACEScct");
    /// ```
    pub const fn name(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::Srgb => "sRGB",
            Self::Gamma(_) => "Gamma",
            Self::AdobeRgb => "Adobe RGB (1998)",
            Self::ProPhotoRgb => "ProPhoto RGB",
            Self::Bt709 => "ITU-R BT.709",
            Self::Bt2020 => "ITU-R BT.2020",
            Self::DciP3 => "DCI-P3",
            Self::Pq => "ST 2084 (PQ)",
            Self::Hlg => "HLG",
            Self::AcesCct => "ACEScct",
        }
    }

    /// Returns `true` when this transfer function is
    /// [`TransferFunction::Linear`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::TransferFunction;
    ///
    /// assert!(TransferFunction::<f64>::Linear.is_linear());
    /// assert!(!TransferFunction::<f64>::Srgb.is_linear());
    /// ```
    #[inline]
    pub const fn is_linear(self) -> bool { matches!(self, Self::Linear) }

    /// Encodes one scene-linear scalar value into display/log-encoded space
    /// (OETF).
    ///
    /// # Arguments
    ///
    /// * `linear` - Scene-linear channel value.
    ///
    /// # Returns
    ///
    /// Encoded channel value.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::TransferFunction;
    ///
    /// assert!((TransferFunction::Srgb.encode(1.0_f64) - 1.0).abs() < 1e-12);
    /// assert!((TransferFunction::Srgb.encode(0.0_f64)).abs() < 1e-12);
    /// ```
    #[inline]
    pub fn encode(self, linear: T) -> T {
        match self {
            Self::Linear => linear,
            Self::Srgb => {
                let sign = linear.signum();
                let abs = linear.abs();
                let encoded = if abs <= T::from_ratio(31_308, 10_000_000) {
                    T::from_ratio(1292, 100) * abs
                } else {
                    T::from_ratio(1055, 1000) * abs.powf(T::from_ratio(10, 24))
                        - T::from_ratio(55, 1000)
                };
                if linear == T::ZERO {
                    T::ZERO
                } else {
                    sign * encoded
                }
            }
            Self::Gamma(gamma) => {
                if gamma <= T::ZERO || !gamma.is_finite() {
                    linear
                } else {
                    spow(linear, T::ONE / gamma)
                }
            }
            Self::AdobeRgb => spow(linear, T::from_ratio(256, 563)),
            Self::ProPhotoRgb => {
                let et = T::from_ratio(1, 512);
                let sign = linear.signum();
                let abs = linear.abs();
                let encoded = if abs < et {
                    T::from_i32(16) * abs
                } else {
                    abs.powf(T::from_ratio(10, 18))
                };
                if linear == T::ZERO {
                    T::ZERO
                } else {
                    sign * encoded
                }
            }
            Self::Bt709 => encode_bt(linear, T::from_ratio(1099, 1000), T::from_ratio(18, 1000)),
            Self::Bt2020 => encode_bt(
                linear,
                T::from_ratio(109_929_682_680_944, 100_000_000_000_000),
                T::from_ratio(18_053_968_510_807, 1_000_000_000_000_000),
            ),
            Self::DciP3 => spow(linear, T::from_ratio(10, 26)),
            Self::Pq => encode_pq(linear),
            Self::Hlg => encode_hlg(linear),
            Self::AcesCct => encode_acescct(linear),
        }
    }

    /// Decodes one encoded scalar value back into scene-linear space (EOTF).
    ///
    /// # Arguments
    ///
    /// * `encoded` - Encoded channel value.
    ///
    /// # Returns
    ///
    /// Scene-linear channel value.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::TransferFunction;
    ///
    /// let x = 0.5_f64;
    /// let decoded = TransferFunction::Bt709.decode(TransferFunction::Bt709.encode(x));
    /// assert!((decoded - x).abs() < 1e-12);
    /// ```
    #[inline]
    pub fn decode(self, encoded: T) -> T {
        match self {
            Self::Linear => encoded,
            Self::Srgb => {
                let sign = encoded.signum();
                let abs = encoded.abs();
                let linear = if abs <= T::from_ratio(4045, 100_000) {
                    abs / T::from_ratio(1292, 100)
                } else {
                    ((abs + T::from_ratio(55, 1000)) / T::from_ratio(1055, 1000))
                        .powf(T::from_ratio(24, 10))
                };
                if encoded == T::ZERO {
                    T::ZERO
                } else {
                    sign * linear
                }
            }
            Self::Gamma(gamma) => {
                if gamma <= T::ZERO || !gamma.is_finite() {
                    encoded
                } else {
                    spow(encoded, gamma)
                }
            }
            Self::AdobeRgb => spow(encoded, T::from_ratio(563, 256)),
            Self::ProPhotoRgb => {
                let et2 = T::from_ratio(16, 512);
                let sign = encoded.signum();
                let abs = encoded.abs();
                let linear = if abs < et2 {
                    abs / T::from_i32(16)
                } else {
                    abs.powf(T::from_ratio(18, 10))
                };
                if encoded == T::ZERO {
                    T::ZERO
                } else {
                    sign * linear
                }
            }
            Self::Bt709 => decode_bt(encoded, T::from_ratio(1099, 1000), T::from_ratio(18, 1000)),
            Self::Bt2020 => decode_bt(
                encoded,
                T::from_ratio(109_929_682_680_944, 100_000_000_000_000),
                T::from_ratio(18_053_968_510_807, 1_000_000_000_000_000),
            ),
            Self::DciP3 => spow(encoded, T::from_ratio(26, 10)),
            Self::Pq => decode_pq(encoded),
            Self::Hlg => decode_hlg(encoded),
            Self::AcesCct => decode_acescct(encoded),
        }
    }

    /// Encodes a 3-channel linear RGB vector using this transfer function.
    ///
    /// # Arguments
    ///
    /// * `rgb` - Linear RGB triplet.
    ///
    /// # Returns
    ///
    /// Encoded RGB triplet.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::TransferFunction;
    ///
    /// let out = TransferFunction::Linear.encode_rgb([0.1_f64, 0.2, 0.3]);
    /// assert_eq!(out, [0.1, 0.2, 0.3]);
    /// ```
    #[inline]
    pub fn encode_rgb(self, rgb: Vec3<T>) -> Vec3<T> {
        [
            self.encode(rgb[0]),
            self.encode(rgb[1]),
            self.encode(rgb[2]),
        ]
    }

    /// Decodes a 3-channel encoded RGB vector to linear RGB.
    ///
    /// # Arguments
    ///
    /// * `rgb` - Encoded RGB triplet.
    ///
    /// # Returns
    ///
    /// Linear RGB triplet.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::TransferFunction;
    ///
    /// let out = TransferFunction::Srgb.decode_rgb([1.0_f64, 0.0, 0.5]);
    /// assert!((out[0] - 1.0).abs() < 1e-12);
    /// assert!((out[1]).abs() < 1e-12);
    /// ```
    #[inline]
    pub fn decode_rgb(self, rgb: Vec3<T>) -> Vec3<T> {
        [
            self.decode(rgb[0]),
            self.decode(rgb[1]),
            self.decode(rgb[2]),
        ]
    }
}

impl<T: ColourFloat> fmt::Display for TransferFunction<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gamma(g) => write!(formatter, "Gamma({g})"),
            _ => formatter.write_str(self.name()),
        }
    }
}

#[inline]
fn encode_bt<T: ColourFloat>(linear: T, alpha: T, beta: T) -> T {
    let sign = linear.signum();
    let abs = linear.abs();
    let k = T::from_ratio(45, 10);
    let encoded = if abs < beta {
        k * abs
    } else {
        alpha * abs.powf(T::from_ratio(45, 100)) - (alpha - T::ONE)
    };
    if linear == T::ZERO {
        T::ZERO
    } else {
        sign * encoded
    }
}

#[inline]
fn decode_bt<T: ColourFloat>(encoded: T, alpha: T, beta: T) -> T {
    let sign = encoded.signum();
    let abs = encoded.abs();
    let k = T::from_ratio(45, 10);
    let linear = if abs < k * beta {
        abs / k
    } else {
        ((abs + (alpha - T::ONE)) / alpha).powf(T::from_ratio(100, 45))
    };
    if encoded == T::ZERO {
        T::ZERO
    } else {
        sign * linear
    }
}

#[inline]
fn encode_pq<T: ColourFloat>(linear: T) -> T {
    let m1 = T::from_ratio(2610, 16_384);
    let m2 = T::from_ratio(2523 * 128, 4096);
    let c1 = T::from_ratio(3424, 4096);
    let c2 = T::from_ratio(2413 * 32, 4096);
    let c3 = T::from_ratio(2392 * 32, 4096);
    let y = linear.max(T::ZERO);
    let y_m1 = y.powf(m1);
    ((c1 + c2 * y_m1) / (T::ONE + c3 * y_m1)).powf(m2)
}

#[inline]
fn decode_pq<T: ColourFloat>(encoded: T) -> T {
    let m1 = T::from_ratio(2610, 16_384);
    let m2 = T::from_ratio(2523 * 128, 4096);
    let c1 = T::from_ratio(3424, 4096);
    let c2 = T::from_ratio(2413 * 32, 4096);
    let c3 = T::from_ratio(2392 * 32, 4096);
    let v = encoded.max(T::ZERO);
    let v_inv_m2 = v.powf(T::ONE / m2);
    let num = (v_inv_m2 - c1).max(T::ZERO);
    let den = (c2 - c3 * v_inv_m2).max(T::EPSILON_ZERO);
    (num / den).powf(T::ONE / m1)
}

#[inline]
fn encode_hlg<T: ColourFloat>(linear: T) -> T {
    let a = T::from_ratio(17_883_277, 100_000_000);
    let b = T::ONE - T::from_i32(4) * a;
    let e = linear.max(T::ZERO);
    if e <= T::from_ratio(1, 12) {
        (T::from_i32(3) * e).sqrt()
    } else {
        let half = T::from_ratio(1, 2);
        let c = half - a * (T::from_i32(4) * a).ln();
        a * (T::from_i32(12) * e - b).ln() + c
    }
}

#[inline]
fn decode_hlg<T: ColourFloat>(encoded: T) -> T {
    let a = T::from_ratio(17_883_277, 100_000_000);
    let b = T::ONE - T::from_i32(4) * a;
    let e_p = encoded.max(T::ZERO);
    let half = T::from_ratio(1, 2);
    if e_p <= half {
        (e_p * e_p) / T::from_i32(3)
    } else {
        let c = half - a * (T::from_i32(4) * a).ln();
        (((e_p - c) / a).exp() + b) / T::from_i32(12)
    }
}

#[inline]
fn encode_acescct<T: ColourFloat>(linear: T) -> T {
    let x_brk = T::from_ratio(78_125, 10_000_000);
    let a = T::from_ratio(105_402_377_416_545, 10_000_000_000_000);
    let b = T::from_ratio(729_055_341_958_355, 10_000_000_000_000_000);
    if linear <= x_brk {
        a * linear + b
    } else {
        (linear.log2() + T::from_ratio(972, 100)) / T::from_ratio(1752, 100)
    }
}

#[inline]
fn decode_acescct<T: ColourFloat>(encoded: T) -> T {
    let y_brk = T::from_ratio(155_251_141_552_511, 1_000_000_000_000_000);
    let a = T::from_ratio(105_402_377_416_545, 10_000_000_000_000);
    let b = T::from_ratio(729_055_341_958_355, 10_000_000_000_000_000);
    if encoded <= y_brk {
        (encoded - b) / a
    } else {
        T::from_i32(2).powf(encoded * T::from_ratio(1752, 100) - T::from_ratio(972, 100))
    }
}
