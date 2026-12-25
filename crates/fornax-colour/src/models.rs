//! Perceptual, cylindrical, video, and cone-response colour models plus
//! colour-difference metrics (`colour.models`, `colour.difference`).

use crate::adaptation::ChromaticAdaptationTransform;
use crate::error::ColourError;
use crate::illuminant::Chromaticity;
use crate::math::{Mat3, Vec3, mat3_inv, mat3_mul_vec3, spow};

const CIE_E: f64 = 216.0 / 24389.0;
const CIE_K: f64 = 24389.0 / 27.0;

// Björn Ottosson / colour-science Oklab matrices (D65-referenced).
const OKLAB_M1: Mat3 = [
    [0.818_933_010_1, 0.361_866_742_4, -0.128_859_713_7],
    [0.032_984_543_6, 0.929_311_871_5, 0.036_145_638_7],
    [0.048_200_301_8, 0.264_366_269_1, 0.633_851_707_0],
];

const OKLAB_M2: Mat3 = [
    [0.210_454_255_3, 0.793_617_785_0, -0.004_072_046_8],
    [1.977_998_495_1, -2.428_592_205_0, 0.450_593_709_9],
    [0.025_904_037_1, 0.782_771_766_2, -0.808_675_766_0],
];

/// Converts CIE XYZ tristimulus values to CIE xyY (`[x, y, Y]`).
///
/// # Arguments
///
/// * `xyz` - Input CIE XYZ tristimulus values.
/// * `whitepoint` - Fallback chromaticity used when `X + Y + Z == 0`.
///
/// # Returns
///
/// `[x, y, Y]` where `x = X / (X + Y + Z)` and `y = Y / (X + Y + Z)`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, xyz_to_xyy};
///
/// let xyy = xyz_to_xyy(Illuminant::D65.xyz(), Illuminant::D65.xy());
/// assert!((xyy[0] - 0.3127).abs() < 1e-12);
/// assert!((xyy[1] - 0.3290).abs() < 1e-12);
/// assert!((xyy[2] - 1.0).abs() < 1e-12);
/// ```
pub fn xyz_to_xyy(xyz: Vec3, whitepoint: Chromaticity) -> Vec3 {
    let sum = xyz[0] + xyz[1] + xyz[2];
    if sum.abs() < 1e-15 {
        [whitepoint.x, whitepoint.y, 0.0]
    } else {
        [xyz[0] / sum, xyz[1] / sum, xyz[1]]
    }
}

/// Converts CIE xyY (`[x, y, Y]`) to CIE XYZ tristimulus values.
///
/// # Arguments
///
/// * `xyy` - Input `[x, y, Y]` triplet.
///
/// # Returns
///
/// CIE XYZ tristimulus values (returns `[0.0, 0.0, 0.0]` when `y <= 0`).
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, xyy_to_xyz, xyz_to_xyy};
///
/// let xyz = Illuminant::D65.xyz();
/// let back = xyy_to_xyz(xyz_to_xyy(xyz, Illuminant::D65.xy()));
/// assert!((back[0] - xyz[0]).abs() < 1e-12);
/// assert!((back[2] - xyz[2]).abs() < 1e-12);
/// ```
pub fn xyy_to_xyz(xyy: Vec3) -> Vec3 {
    let [x, y, cap_y] = xyy;
    if y.abs() < 1e-15 {
        [0.0, 0.0, 0.0]
    } else {
        [x * cap_y / y, cap_y, (1.0 - x - y) * cap_y / y]
    }
}

/// Converts CIE XYZ to CIE 1960 UCS (`[U, V, W]`).
///
/// # Arguments
///
/// * `xyz` - Input CIE XYZ tristimulus values.
///
/// # Returns
///
/// `[2/3 * X, Y, (-X + 3Y + Z) / 2]`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ucs_to_xyz, xyz_to_ucs};
///
/// let ucs = xyz_to_ucs([0.3, 0.4, 0.5]);
/// let back = ucs_to_xyz(ucs);
/// assert!((back[0] - 0.3).abs() < 1e-12);
/// assert!((back[1] - 0.4).abs() < 1e-12);
/// assert!((back[2] - 0.5).abs() < 1e-12);
/// ```
#[inline]
pub fn xyz_to_ucs(xyz: Vec3) -> Vec3 {
    [
        (2.0 / 3.0) * xyz[0],
        xyz[1],
        0.5 * (-xyz[0] + 3.0 * xyz[1] + xyz[2]),
    ]
}

/// Converts CIE 1960 UCS (`[U, V, W]`) to CIE XYZ.
///
/// # Arguments
///
/// * `ucs` - Input CIE 1960 UCS `[U, V, W]` triplet.
///
/// # Returns
///
/// CIE XYZ tristimulus values.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ucs_to_xyz, xyz_to_ucs};
///
/// let back = ucs_to_xyz(xyz_to_ucs([0.2, 0.5, 0.8]));
/// assert!((back[2] - 0.8).abs() < 1e-12);
/// ```
#[inline]
pub fn ucs_to_xyz(ucs: Vec3) -> Vec3 {
    [
        1.5 * ucs[0],
        ucs[1],
        1.5 * ucs[0] - 3.0 * ucs[1] + 2.0 * ucs[2],
    ]
}

/// Converts CIE XYZ to CIE L*a*b* relative to `whitepoint`.
///
/// # Arguments
///
/// * `xyz` - Input CIE XYZ tristimulus values.
/// * `whitepoint` - Reference illuminant whitepoint in CIE XYZ (`Y = 1.0`).
///
/// # Returns
///
/// `[L*, a*, b*]` where `L*` is in `[0, 100]` for unit-range inputs.
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, xyz_to_lab};
///
/// let lab = xyz_to_lab(Illuminant::D65.xyz(), Illuminant::D65.xyz());
/// assert!((lab[0] - 100.0).abs() < 1e-12);
/// assert!(lab[1].abs() < 1e-12);
/// assert!(lab[2].abs() < 1e-12);
/// ```
pub fn xyz_to_lab(xyz: Vec3, whitepoint: Vec3) -> Vec3 {
    let f = |t: f64| -> f64 {
        if t > CIE_E {
            t.cbrt()
        } else {
            (CIE_K * t + 16.0) / 116.0
        }
    };
    let fx = f(xyz[0] / whitepoint[0]);
    let fy = f(xyz[1] / whitepoint[1]);
    let fz = f(xyz[2] / whitepoint[2]);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// Converts CIE L*a*b* to CIE XYZ relative to `whitepoint`.
///
/// # Arguments
///
/// * `lab` - Input `[L*, a*, b*]` triplet.
/// * `whitepoint` - Reference illuminant whitepoint in CIE XYZ (`Y = 1.0`).
///
/// # Returns
///
/// CIE XYZ tristimulus values.
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, lab_to_xyz, xyz_to_lab};
///
/// let wp = Illuminant::D65.xyz();
/// let xyz = [0.4124, 0.2126, 0.0193];
/// let back = lab_to_xyz(xyz_to_lab(xyz, wp), wp);
/// assert!((back[0] - xyz[0]).abs() < 1e-12);
/// assert!((back[1] - xyz[1]).abs() < 1e-12);
/// assert!((back[2] - xyz[2]).abs() < 1e-12);
/// ```
pub fn lab_to_xyz(lab: Vec3, whitepoint: Vec3) -> Vec3 {
    let [l, a, b] = lab;
    let fy = (l + 16.0) / 116.0;
    let fx = a / 500.0 + fy;
    let fz = fy - b / 200.0;

    let inv_f = |f: f64| -> f64 {
        let f3 = f * f * f;
        if f3 > CIE_E {
            f3
        } else {
            (116.0 * f - 16.0) / CIE_K
        }
    };
    let yr = if l > CIE_K * CIE_E {
        fy * fy * fy
    } else {
        l / CIE_K
    };

    [
        inv_f(fx) * whitepoint[0],
        yr * whitepoint[1],
        inv_f(fz) * whitepoint[2],
    ]
}

/// Converts rectangular `[L, a, b]` coordinates to cylindrical `[L, C, h]`
/// with hue `h` in degrees `[0, 360)`.
///
/// # Examples
///
/// ```
/// use fornax_colour::lab_to_lchab;
///
/// let lch = lab_to_lchab([50.0, 0.0, 10.0]);
/// assert!((lch[1] - 10.0).abs() < 1e-12);
/// assert!((lch[2] - 90.0).abs() < 1e-12);
/// ```
#[inline]
pub fn lab_to_lchab(lab: Vec3) -> Vec3 {
    let [l, a, b] = lab;
    let c = a.hypot(b);
    let h = b.atan2(a).to_degrees().rem_euclid(360.0);
    [l, c, h]
}

/// Converts cylindrical `[L, C, h]` (hue in degrees) to rectangular `[L, a,
/// b]`.
///
/// # Examples
///
/// ```
/// use fornax_colour::lchab_to_lab;
///
/// let lab = lchab_to_lab([50.0, 10.0, 90.0]);
/// assert!(lab[1].abs() < 1e-12);
/// assert!((lab[2] - 10.0).abs() < 1e-12);
/// ```
#[inline]
pub fn lchab_to_lab(lch: Vec3) -> Vec3 {
    let [l, c, h] = lch;
    let rad = h.to_radians();
    [l, c * rad.cos(), c * rad.sin()]
}

/// Converts CIE XYZ to CIE L*u*v* relative to `whitepoint`.
///
/// # Arguments
///
/// * `xyz` - Input CIE XYZ tristimulus values.
/// * `whitepoint` - Reference illuminant whitepoint in CIE XYZ (`Y = 1.0`).
///
/// # Returns
///
/// `[L*, u*, v*]` triplet.
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, xyz_to_luv};
///
/// let luv = xyz_to_luv(Illuminant::D65.xyz(), Illuminant::D65.xyz());
/// assert!((luv[0] - 100.0).abs() < 1e-12);
/// assert!(luv[1].abs() < 1e-12);
/// ```
pub fn xyz_to_luv(xyz: Vec3, whitepoint: Vec3) -> Vec3 {
    let yr = xyz[1] / whitepoint[1];
    let l = if yr > CIE_E {
        116.0 * yr.cbrt() - 16.0
    } else {
        CIE_K * yr
    };

    let (u_p, v_p) = uv_prime(xyz);
    let (un_p, vn_p) = uv_prime(whitepoint);
    [l, 13.0 * l * (u_p - un_p), 13.0 * l * (v_p - vn_p)]
}

/// Converts CIE L*u*v* to CIE XYZ relative to `whitepoint`.
///
/// # Arguments
///
/// * `luv` - Input `[L*, u*, v*]` triplet.
/// * `whitepoint` - Reference illuminant whitepoint in CIE XYZ (`Y = 1.0`).
///
/// # Returns
///
/// CIE XYZ tristimulus values.
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, luv_to_xyz, xyz_to_luv};
///
/// let wp = Illuminant::D65.xyz();
/// let xyz = [0.3, 0.4, 0.5];
/// let back = luv_to_xyz(xyz_to_luv(xyz, wp), wp);
/// assert!((back[0] - xyz[0]).abs() < 1e-12);
/// assert!((back[1] - xyz[1]).abs() < 1e-12);
/// assert!((back[2] - xyz[2]).abs() < 1e-12);
/// ```
pub fn luv_to_xyz(luv: Vec3, whitepoint: Vec3) -> Vec3 {
    let [l, u, v] = luv;
    if l.abs() < 1e-15 {
        return [0.0, 0.0, 0.0];
    }
    let y = if l > CIE_K * CIE_E {
        ((l + 16.0) / 116.0).powi(3) * whitepoint[1]
    } else {
        (l / CIE_K) * whitepoint[1]
    };
    let (un_p, vn_p) = uv_prime(whitepoint);
    let u_p = u / (13.0 * l) + un_p;
    let v_p = v / (13.0 * l) + vn_p;
    if v_p.abs() < 1e-15 {
        return [0.0, 0.0, 0.0];
    }
    let x = y * (9.0 * u_p) / (4.0 * v_p);
    let z = y * (12.0 - 3.0 * u_p - 20.0 * v_p) / (4.0 * v_p);
    [x, y, z]
}

#[inline]
fn uv_prime(xyz: Vec3) -> (f64, f64) {
    let den = xyz[0] + 15.0 * xyz[1] + 3.0 * xyz[2];
    if den.abs() < 1e-15 {
        (0.0, 0.0)
    } else {
        (4.0 * xyz[0] / den, 9.0 * xyz[1] / den)
    }
}

/// Converts CIE L*u*v* to cylindrical CIE L*C*h(uv) (hue in degrees `[0,
/// 360)`).
///
/// # Examples
///
/// ```
/// use fornax_colour::luv_to_lchuv;
///
/// let lch = luv_to_lchuv([50.0, 3.0, 4.0]);
/// assert!((lch[1] - 5.0).abs() < 1e-12);
/// ```
#[inline]
pub fn luv_to_lchuv(luv: Vec3) -> Vec3 { lab_to_lchab(luv) }

/// Converts cylindrical CIE L*C*h(uv) (hue in degrees) to CIE L*u*v*.
///
/// # Examples
///
/// ```
/// use fornax_colour::{lchuv_to_luv, luv_to_lchuv};
///
/// let luv = [50.0, 3.0, 4.0];
/// let back = lchuv_to_luv(luv_to_lchuv(luv));
/// assert!((back[1] - 3.0).abs() < 1e-12);
/// assert!((back[2] - 4.0).abs() < 1e-12);
/// ```
#[inline]
pub fn lchuv_to_luv(lch: Vec3) -> Vec3 { lchab_to_lab(lch) }

/// Converts D65-adapted CIE XYZ to Oklab (`[L, a, b]`).
///
/// # Arguments
///
/// * `xyz_d65` - CIE XYZ tristimulus values under CIE Illuminant D65 (`Y = 1.0`
///   white).
///
/// # Returns
///
/// Oklab `[L, a, b]` coordinates.
///
/// # References
///
/// * B. Ottosson, *A perceptual color space for image processing* (2020).
/// * `colour.models.oklab.XYZ_to_Oklab` in `colour-science/colour`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{RgbSpace, rgb_to_xyz, xyz_to_oklab};
///
/// let xyz = rgb_to_xyz([1.0, 0.0, 0.0], RgbSpace::Srgb, true);
/// let oklab = xyz_to_oklab(xyz);
/// assert!((oklab[0] - 0.627955).abs() < 1e-4);
/// assert!((oklab[1] - 0.224863).abs() < 1e-4);
/// assert!((oklab[2] - 0.125846).abs() < 1e-4);
/// ```
pub fn xyz_to_oklab(xyz_d65: Vec3) -> Vec3 {
    let lms = mat3_mul_vec3(&OKLAB_M1, xyz_d65);
    let lms_cbrt = [lms[0].cbrt(), lms[1].cbrt(), lms[2].cbrt()];
    mat3_mul_vec3(&OKLAB_M2, lms_cbrt)
}

/// Converts Oklab (`[L, a, b]`) to D65-adapted CIE XYZ.
///
/// # Arguments
///
/// * `oklab` - Input Oklab `[L, a, b]` coordinates.
///
/// # Returns
///
/// CIE XYZ tristimulus values under CIE Illuminant D65.
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, oklab_to_xyz, xyz_to_oklab};
///
/// let xyz = Illuminant::D65.xyz();
/// let back = oklab_to_xyz(xyz_to_oklab(xyz));
/// assert!((back[0] - xyz[0]).abs() < 1e-6);
/// assert!((back[1] - xyz[1]).abs() < 1e-6);
/// assert!((back[2] - xyz[2]).abs() < 1e-6);
/// ```
pub fn oklab_to_xyz(oklab: Vec3) -> Vec3 {
    let m2_inv = mat3_inv(&OKLAB_M2).expect("OKLAB_M2 is invertible");
    let m1_inv = mat3_inv(&OKLAB_M1).expect("OKLAB_M1 is invertible");
    let lms_cbrt = mat3_mul_vec3(&m2_inv, oklab);
    let lms = [
        lms_cbrt[0] * lms_cbrt[0] * lms_cbrt[0],
        lms_cbrt[1] * lms_cbrt[1] * lms_cbrt[1],
        lms_cbrt[2] * lms_cbrt[2] * lms_cbrt[2],
    ];
    mat3_mul_vec3(&m1_inv, lms)
}

/// Converts Oklab `[L, a, b]` to cylindrical Oklch `[L, C, h]` (hue in degrees
/// `[0, 360)`).
///
/// # Examples
///
/// ```
/// use fornax_colour::oklab_to_oklch;
///
/// let oklch = oklab_to_oklch([0.7, 0.0, 0.1]);
/// assert!((oklch[1] - 0.1).abs() < 1e-12);
/// assert!((oklch[2] - 90.0).abs() < 1e-12);
/// ```
#[inline]
pub fn oklab_to_oklch(oklab: Vec3) -> Vec3 { lab_to_lchab(oklab) }

/// Converts cylindrical Oklch `[L, C, h]` (hue in degrees) to Oklab `[L, a,
/// b]`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{oklab_to_oklch, oklch_to_oklab};
///
/// let oklab = [0.6, 0.12, -0.05];
/// let back = oklch_to_oklab(oklab_to_oklch(oklab));
/// assert!((back[1] - 0.12).abs() < 1e-12);
/// assert!((back[2] + 0.05).abs() < 1e-12);
/// ```
#[inline]
pub fn oklch_to_oklab(oklch: Vec3) -> Vec3 { lchab_to_lab(oklch) }

/// Converts CIE XYZ to cone responses (`[L, M, S]`) using `cat`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ChromaticAdaptationTransform, lms_to_xyz, xyz_to_lms};
///
/// let xyz = [0.3, 0.4, 0.5];
/// let lms = xyz_to_lms(xyz, ChromaticAdaptationTransform::Bradford);
/// let back = lms_to_xyz(lms, ChromaticAdaptationTransform::Bradford)?;
/// assert!((back[0] - xyz[0]).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
#[inline]
pub fn xyz_to_lms(xyz: Vec3, cat: ChromaticAdaptationTransform) -> Vec3 {
    mat3_mul_vec3(&cat.matrix(), xyz)
}

/// Converts cone responses (`[L, M, S]`) back to CIE XYZ using `cat`.
///
/// # Errors
///
/// Returns [`ColourError::SingularMatrix`] if the CAT matrix cannot be
/// inverted.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ChromaticAdaptationTransform, lms_to_xyz, xyz_to_lms};
///
/// let xyz = [0.2, 0.5, 0.1];
/// let back = lms_to_xyz(
///     xyz_to_lms(xyz, ChromaticAdaptationTransform::Cat16),
///     ChromaticAdaptationTransform::Cat16,
/// )?;
/// assert!((back[1] - xyz[1]).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn lms_to_xyz(lms: Vec3, cat: ChromaticAdaptationTransform) -> Result<Vec3, ColourError> {
    let inv = mat3_inv(&cat.matrix())?;
    Ok(mat3_mul_vec3(&inv, lms))
}

/// Converts RGB `[0, 1]` to HSV `[H, S, V]` with all components normalized to
/// `[0, 1]` (matching `colour.RGB_to_HSV`).
///
/// # Examples
///
/// ```
/// use fornax_colour::{hsv_to_rgb, rgb_to_hsv};
///
/// let hsv = rgb_to_hsv([0.0, 1.0, 0.0]);
/// assert!((hsv[0] - 1.0 / 3.0).abs() < 1e-12);
/// assert!((hsv[1] - 1.0).abs() < 1e-12);
/// assert!((hsv[2] - 1.0).abs() < 1e-12);
/// let back = hsv_to_rgb(hsv);
/// assert!((back[1] - 1.0).abs() < 1e-12);
/// ```
pub fn rgb_to_hsv(rgb: Vec3) -> Vec3 {
    let [r, g, b] = rgb;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let v = max;
    let s = if max.abs() < 1e-15 { 0.0 } else { delta / max };
    let h = if delta.abs() < 1e-15 {
        0.0
    } else if (max - r).abs() < 1e-15 {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if (max - g).abs() < 1e-15 {
        ((b - r) / delta + 2.0) / 6.0
    } else {
        ((r - g) / delta + 4.0) / 6.0
    };
    [h, s, v]
}

/// Converts HSV `[H, S, V]` (normalized to `[0, 1]`) to RGB `[0, 1]`.
///
/// # Examples
///
/// ```
/// use fornax_colour::hsv_to_rgb;
///
/// let rgb = hsv_to_rgb([0.0, 1.0, 1.0]);
/// assert!((rgb[0] - 1.0).abs() < 1e-12);
/// assert!(rgb[1].abs() < 1e-12);
/// ```
pub fn hsv_to_rgb(hsv: Vec3) -> Vec3 {
    let [h, s, v] = hsv;
    if s.abs() < 1e-15 {
        return [v, v, v];
    }
    let h6 = h.rem_euclid(1.0) * 6.0;
    let sector = h6.floor() as i32;
    let f = h6 - f64::from(sector);
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match sector.rem_euclid(6) {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// Converts RGB `[0, 1]` to HSL `[H, S, L]` with all components normalized to
/// `[0, 1]` (matching `colour.RGB_to_HSL`).
///
/// # Examples
///
/// ```
/// use fornax_colour::{hsl_to_rgb, rgb_to_hsl};
///
/// let hsl = rgb_to_hsl([0.2, 0.4, 0.8]);
/// let back = hsl_to_rgb(hsl);
/// assert!((back[0] - 0.2).abs() < 1e-12);
/// assert!((back[1] - 0.4).abs() < 1e-12);
/// assert!((back[2] - 0.8).abs() < 1e-12);
/// ```
pub fn rgb_to_hsl(rgb: Vec3) -> Vec3 {
    let [r, g, b] = rgb;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let l = 0.5 * (max + min);

    if delta.abs() < 1e-15 {
        return [0.0, 0.0, l];
    }

    let s = delta / (1.0 - (2.0 * l - 1.0).abs()).max(1e-15);
    let h = if (max - r).abs() < 1e-15 {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if (max - g).abs() < 1e-15 {
        ((b - r) / delta + 2.0) / 6.0
    } else {
        ((r - g) / delta + 4.0) / 6.0
    };
    [h, s, l]
}

/// Converts HSL `[H, S, L]` (normalized to `[0, 1]`) to RGB `[0, 1]`.
///
/// # Examples
///
/// ```
/// use fornax_colour::hsl_to_rgb;
///
/// let rgb = hsl_to_rgb([2.0 / 3.0, 1.0, 0.5]);
/// assert!(rgb[0].abs() < 1e-12);
/// assert!(rgb[1].abs() < 1e-12);
/// assert!((rgb[2] - 1.0).abs() < 1e-12);
/// ```
pub fn hsl_to_rgb(hsl: Vec3) -> Vec3 {
    let [h, s, l] = hsl;
    if s.abs() < 1e-15 {
        return [l, l, l];
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue_to_rgb = |mut t: f64| -> f64 {
        t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [
        hue_to_rgb(h + 1.0 / 3.0),
        hue_to_rgb(h),
        hue_to_rgb(h - 1.0 / 3.0),
    ]
}

/// Luma/chroma weighting coefficients for full-range Y'CbCr conversion.
///
/// # Examples
///
/// ```
/// use fornax_colour::YCbCrWeights;
///
/// let (kr, kg, kb) = YCbCrWeights::Bt709.coefficients();
/// assert!((kr + kg + kb - 1.0).abs() < 1e-12);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum YCbCrWeights {
    /// ITU-R BT.601 (`Kr = 0.299`, `Kb = 0.114`).
    Bt601,
    /// ITU-R BT.709 (`Kr = 0.2126`, `Kb = 0.0722`).
    #[default]
    Bt709,
    /// ITU-R BT.2020 (`Kr = 0.2627`, `Kb = 0.0593`).
    Bt2020,
    /// Custom `(Kr, Kb)` weights (`Kg = 1 - Kr - Kb`).
    Custom {
        /// Red luma weight.
        kr: f64,
        /// Blue luma weight.
        kb: f64,
    },
}

impl YCbCrWeights {
    /// Returns `(Kr, Kg, Kb)` luma weights summing to `1.0`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::YCbCrWeights;
    ///
    /// let (kr, kg, kb) = YCbCrWeights::Bt601.coefficients();
    /// assert!((kr - 0.299).abs() < 1e-12);
    /// assert!((kg - 0.587).abs() < 1e-12);
    /// assert!((kb - 0.114).abs() < 1e-12);
    /// ```
    pub const fn coefficients(self) -> (f64, f64, f64) {
        match self {
            Self::Bt601 => (0.299, 0.587, 0.114),
            Self::Bt709 => (0.2126, 0.7152, 0.0722),
            Self::Bt2020 => (0.2627, 0.6780, 0.0593),
            Self::Custom { kr, kb } => (kr, 1.0 - kr - kb, kb),
        }
    }
}

/// Converts full-range RGB `[0, 1]` to full-range Y'CbCr `[0, 1]` with neutral
/// chroma centered at `0.5`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{YCbCrWeights, rgb_to_ycbcr, ycbcr_to_rgb};
///
/// let rgb = [0.25, 0.5, 0.75];
/// let ycc = rgb_to_ycbcr(rgb, YCbCrWeights::Bt709);
/// let back = ycbcr_to_rgb(ycc, YCbCrWeights::Bt709);
/// assert!((back[0] - rgb[0]).abs() < 1e-12);
/// assert!((back[1] - rgb[1]).abs() < 1e-12);
/// assert!((back[2] - rgb[2]).abs() < 1e-12);
/// ```
pub fn rgb_to_ycbcr(rgb: Vec3, weights: YCbCrWeights) -> Vec3 {
    let (kr, kg, kb) = weights.coefficients();
    let [r, g, b] = rgb;
    let y = kr * r + kg * g + kb * b;
    let cb = 0.5 * (b - y) / (1.0 - kb) + 0.5;
    let cr = 0.5 * (r - y) / (1.0 - kr) + 0.5;
    [y, cb, cr]
}

/// Converts full-range Y'CbCr `[0, 1]` (neutral chroma `0.5`) back to RGB `[0,
/// 1]`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{YCbCrWeights, ycbcr_to_rgb};
///
/// let rgb = ycbcr_to_rgb([0.5, 0.5, 0.5], YCbCrWeights::Bt709);
/// assert!((rgb[0] - 0.5).abs() < 1e-12);
/// assert!((rgb[1] - 0.5).abs() < 1e-12);
/// assert!((rgb[2] - 0.5).abs() < 1e-12);
/// ```
pub fn ycbcr_to_rgb(ycbcr: Vec3, weights: YCbCrWeights) -> Vec3 {
    let (kr, kg, kb) = weights.coefficients();
    let [y, cb_raw, cr_raw] = ycbcr;
    let cb = cb_raw - 0.5;
    let cr = cr_raw - 0.5;
    let r = y + 2.0 * (1.0 - kr) * cr;
    let b = y + 2.0 * (1.0 - kb) * cb;
    let g = (y - kr * r - kb * b) / kg;
    [r, g, b]
}

/// Computes Euclidean CIE76 Delta E (`ΔE*ab`) between two CIE L*a*b* colours.
///
/// # Examples
///
/// ```
/// use fornax_colour::delta_e_cie1976;
///
/// let de = delta_e_cie1976([50.0, 0.0, 0.0], [53.0, 4.0, 0.0]);
/// assert!((de - 5.0).abs() < 1e-12);
/// ```
#[inline]
pub fn delta_e_cie1976(lab1: Vec3, lab2: Vec3) -> f64 {
    let dl = lab1[0] - lab2[0];
    let da = lab1[1] - lab2[1];
    let db = lab1[2] - lab2[2];
    (dl * dl + da * da + db * db).sqrt()
}

/// Computes CIEDE2000 colour difference (`ΔE_00`) between two CIE L*a*b*
/// colours with parametric weights `kL = kC = kH = 1`.
///
/// # References
///
/// * G. Sharma, W. Wu, and E. N. Dalal, *The CIEDE2000 Color-Difference
///   Formula: Implementation Notes, Supplementary Test Data, and Mathematical
///   Observations*, Color Research & Application 30(1), 2005.
///
/// # Examples
///
/// ```
/// use fornax_colour::delta_e_cie2000;
///
/// let de = delta_e_cie2000([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485]);
/// assert!((de - 2.0425).abs() < 1e-4);
/// ```
pub fn delta_e_cie2000(lab1: Vec3, lab2: Vec3) -> f64 {
    let [l1, a1, b1] = lab1;
    let [l2, a2, b2] = lab2;

    let c1 = a1.hypot(b1);
    let c2 = a2.hypot(b2);
    let c_bar = 0.5 * (c1 + c2);
    let c_bar7 = c_bar.powi(7);
    let twenty_five7 = 25.0_f64.powi(7);
    let g = 0.5 * (1.0 - (c_bar7 / (c_bar7 + twenty_five7)).sqrt());

    let a1_p = (1.0 + g) * a1;
    let a2_p = (1.0 + g) * a2;
    let c1_p = a1_p.hypot(b1);
    let c2_p = a2_p.hypot(b2);

    let hue_prime = |a_p: f64, b: f64| -> f64 {
        if a_p == 0.0 && b == 0.0 {
            0.0
        } else {
            b.atan2(a_p).to_degrees().rem_euclid(360.0)
        }
    };
    let h1_p = hue_prime(a1_p, b1);
    let h2_p = hue_prime(a2_p, b2);

    let dl_p = l2 - l1;
    let dc_p = c2_p - c1_p;

    let c_prod = c1_p * c2_p;
    let dh_p = if c_prod == 0.0 {
        0.0
    } else {
        let diff = h2_p - h1_p;
        if diff.abs() <= 180.0 {
            diff
        } else if diff > 180.0 {
            diff - 360.0
        } else {
            diff + 360.0
        }
    };
    let d_big_h_p = 2.0 * c_prod.sqrt() * (0.5 * dh_p).to_radians().sin();

    let l_bar_p = 0.5 * (l1 + l2);
    let c_bar_p = 0.5 * (c1_p + c2_p);
    let h_bar_p = if c_prod == 0.0 {
        h1_p + h2_p
    } else if (h1_p - h2_p).abs() <= 180.0 {
        0.5 * (h1_p + h2_p)
    } else if h1_p + h2_p < 360.0 {
        0.5 * (h1_p + h2_p + 360.0)
    } else {
        0.5 * (h1_p + h2_p - 360.0)
    };

    let t = 1.0 - 0.17 * (h_bar_p - 30.0).to_radians().cos()
        + 0.24 * (2.0 * h_bar_p).to_radians().cos()
        + 0.32 * (3.0 * h_bar_p + 6.0).to_radians().cos()
        - 0.20 * (4.0 * h_bar_p - 63.0).to_radians().cos();

    let d_theta = 30.0 * (-((h_bar_p - 275.0) / 25.0).powi(2)).exp();
    let c_bar_p7 = c_bar_p.powi(7);
    let r_c = 2.0 * (c_bar_p7 / (c_bar_p7 + twenty_five7)).sqrt();
    let l_term = (l_bar_p - 50.0).powi(2);
    let s_l = 1.0 + (0.015 * l_term) / (20.0 + l_term).sqrt();
    let s_c = 1.0 + 0.045 * c_bar_p;
    let s_h = 1.0 + 0.015 * c_bar_p * t;
    let r_t = -(2.0 * d_theta).to_radians().sin() * r_c;

    let term_l = dl_p / s_l;
    let term_c = dc_p / s_c;
    let term_h = d_big_h_p / s_h;
    (term_l * term_l + term_c * term_c + term_h * term_h + r_t * term_c * term_h).sqrt()
}

/// Computes `spow(x, 1/3)` helper re-exported internally if needed.
#[allow(dead_code)]
#[inline]
pub(crate) fn cbrt_signed(x: f64) -> f64 { spow(x, 1.0 / 3.0) }
