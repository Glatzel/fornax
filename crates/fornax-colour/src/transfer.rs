//! Opto-electronic and electro-optical transfer functions (OETF / EOTF).

use std::fmt;

use crate::math::{Vec3, spow};

/// Opto-electronic / electro-optical transfer function for RGB colourspaces.
///
/// # Examples
///
/// ```
/// use fornax_colour::TransferFunction;
///
/// let encoded = TransferFunction::Srgb.encode(0.2);
/// let decoded = TransferFunction::Srgb.decode(encoded);
/// assert!((decoded - 0.2).abs() < 1e-12);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum TransferFunction {
    /// Linear (identity) transfer function.
    #[default]
    Linear,
    /// IEC 61966-2-1 sRGB transfer function (extended sign-preserving domain).
    Srgb,
    /// Pure power-law gamma `x^(1 / gamma)` (extended sign-preserving domain).
    Gamma(f64),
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

impl TransferFunction {
    /// Returns the human-readable name of this transfer function.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::TransferFunction;
    ///
    /// assert_eq!(TransferFunction::Srgb.name(), "sRGB");
    /// assert_eq!(TransferFunction::AcesCct.name(), "ACEScct");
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
    /// assert!(TransferFunction::Linear.is_linear());
    /// assert!(!TransferFunction::Srgb.is_linear());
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
    /// assert!((TransferFunction::Srgb.encode(1.0) - 1.0).abs() < 1e-12);
    /// assert!((TransferFunction::Srgb.encode(0.0)).abs() < 1e-12);
    /// ```
    #[inline]
    pub fn encode(self, linear: f64) -> f64 {
        match self {
            Self::Linear => linear,
            Self::Srgb => {
                let sign = linear.signum();
                let abs = linear.abs();
                let encoded = if abs <= 0.003_130_8 {
                    12.92 * abs
                } else {
                    1.055 * abs.powf(1.0 / 2.4) - 0.055
                };
                if linear == 0.0 { 0.0 } else { sign * encoded }
            }
            Self::Gamma(gamma) => {
                if gamma <= 0.0 || !gamma.is_finite() {
                    linear
                } else {
                    spow(linear, 1.0 / gamma)
                }
            }
            Self::AdobeRgb => spow(linear, 256.0 / 563.0),
            Self::ProPhotoRgb => {
                const ET: f64 = 1.0 / 512.0;
                let sign = linear.signum();
                let abs = linear.abs();
                let encoded = if abs < ET {
                    16.0 * abs
                } else {
                    abs.powf(1.0 / 1.8)
                };
                if linear == 0.0 { 0.0 } else { sign * encoded }
            }
            Self::Bt709 => encode_bt(linear, 1.099, 0.018),
            Self::Bt2020 => encode_bt(linear, 1.099_296_826_809_44, 0.018_053_968_510_807),
            Self::DciP3 => spow(linear, 1.0 / 2.6),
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
    /// let x = 0.5;
    /// let decoded = TransferFunction::Bt709.decode(TransferFunction::Bt709.encode(x));
    /// assert!((decoded - x).abs() < 1e-12);
    /// ```
    #[inline]
    pub fn decode(self, encoded: f64) -> f64 {
        match self {
            Self::Linear => encoded,
            Self::Srgb => {
                let sign = encoded.signum();
                let abs = encoded.abs();
                let linear = if abs <= 0.040_45 {
                    abs / 12.92
                } else {
                    ((abs + 0.055) / 1.055).powf(2.4)
                };
                if encoded == 0.0 { 0.0 } else { sign * linear }
            }
            Self::Gamma(gamma) => {
                if gamma <= 0.0 || !gamma.is_finite() {
                    encoded
                } else {
                    spow(encoded, gamma)
                }
            }
            Self::AdobeRgb => spow(encoded, 563.0 / 256.0),
            Self::ProPhotoRgb => {
                const ET2: f64 = 16.0 / 512.0;
                let sign = encoded.signum();
                let abs = encoded.abs();
                let linear = if abs < ET2 { abs / 16.0 } else { abs.powf(1.8) };
                if encoded == 0.0 { 0.0 } else { sign * linear }
            }
            Self::Bt709 => decode_bt(encoded, 1.099, 0.018),
            Self::Bt2020 => decode_bt(encoded, 1.099_296_826_809_44, 0.018_053_968_510_807),
            Self::DciP3 => spow(encoded, 2.6),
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
    /// let out = TransferFunction::Linear.encode_rgb([0.1, 0.2, 0.3]);
    /// assert_eq!(out, [0.1, 0.2, 0.3]);
    /// ```
    #[inline]
    pub fn encode_rgb(self, rgb: Vec3) -> Vec3 {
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
    /// let out = TransferFunction::Srgb.decode_rgb([1.0, 0.0, 0.5]);
    /// assert!((out[0] - 1.0).abs() < 1e-12);
    /// assert!((out[1]).abs() < 1e-12);
    /// ```
    #[inline]
    pub fn decode_rgb(self, rgb: Vec3) -> Vec3 {
        [
            self.decode(rgb[0]),
            self.decode(rgb[1]),
            self.decode(rgb[2]),
        ]
    }
}

impl fmt::Display for TransferFunction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gamma(g) => write!(formatter, "Gamma({g})"),
            _ => formatter.write_str(self.name()),
        }
    }
}

#[inline]
fn encode_bt(linear: f64, alpha: f64, beta: f64) -> f64 {
    let sign = linear.signum();
    let abs = linear.abs();
    let encoded = if abs < beta {
        4.5 * abs
    } else {
        alpha * abs.powf(0.45) - (alpha - 1.0)
    };
    if linear == 0.0 { 0.0 } else { sign * encoded }
}

#[inline]
fn decode_bt(encoded: f64, alpha: f64, beta: f64) -> f64 {
    let sign = encoded.signum();
    let abs = encoded.abs();
    let linear = if abs < 4.5 * beta {
        abs / 4.5
    } else {
        ((abs + (alpha - 1.0)) / alpha).powf(1.0 / 0.45)
    };
    if encoded == 0.0 { 0.0 } else { sign * linear }
}

const PQ_M1: f64 = 2610.0 / 16384.0;
const PQ_M2: f64 = (2523.0 / 4096.0) * 128.0;
const PQ_C1: f64 = 3424.0 / 4096.0;
const PQ_C2: f64 = (2413.0 / 4096.0) * 32.0;
const PQ_C3: f64 = (2392.0 / 4096.0) * 32.0;

#[inline]
fn encode_pq(linear: f64) -> f64 {
    let y = linear.max(0.0);
    let y_m1 = y.powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * y_m1) / (1.0 + PQ_C3 * y_m1)).powf(PQ_M2)
}

#[inline]
fn decode_pq(encoded: f64) -> f64 {
    let v = encoded.max(0.0);
    let v_inv_m2 = v.powf(1.0 / PQ_M2);
    let num = (v_inv_m2 - PQ_C1).max(0.0);
    let den = (PQ_C2 - PQ_C3 * v_inv_m2).max(1e-18);
    (num / den).powf(1.0 / PQ_M1)
}

const HLG_A: f64 = 0.178_832_77;
const HLG_B: f64 = 1.0 - 4.0 * HLG_A;

#[inline]
fn encode_hlg(linear: f64) -> f64 {
    let e = linear.max(0.0);
    if e <= 1.0 / 12.0 {
        (3.0 * e).sqrt()
    } else {
        let c = 0.5 - HLG_A * (4.0 * HLG_A).ln();
        HLG_A * (12.0 * e - HLG_B).ln() + c
    }
}

#[inline]
fn decode_hlg(encoded: f64) -> f64 {
    let e_p = encoded.max(0.0);
    if e_p <= 0.5 {
        (e_p * e_p) / 3.0
    } else {
        let c = 0.5 - HLG_A * (4.0 * HLG_A).ln();
        (((e_p - c) / HLG_A).exp() + HLG_B) / 12.0
    }
}

const ACESCCT_X_BRK: f64 = 0.007_812_5;
const ACESCCT_Y_BRK: f64 = 0.155_251_141_552_511;
const ACESCCT_A: f64 = 10.540_237_741_654_5;
const ACESCCT_B: f64 = 0.072_905_534_195_835_5;

#[inline]
fn encode_acescct(linear: f64) -> f64 {
    if linear <= ACESCCT_X_BRK {
        ACESCCT_A * linear + ACESCCT_B
    } else {
        (linear.log2() + 9.72) / 17.52
    }
}

#[inline]
fn decode_acescct(encoded: f64) -> f64 {
    if encoded <= ACESCCT_Y_BRK {
        (encoded - ACESCCT_B) / ACESCCT_A
    } else {
        2.0_f64.powf(encoded * 17.52 - 9.72)
    }
}
