//! Perceptual, cylindrical, video, and cone-response colour models plus
//! colour-difference metrics (`colour.models`, `colour.difference`).

use crate::adaptation::ChromaticAdaptationTransform;
use crate::error::ColourError;
use crate::illuminant::Chromaticity;
use crate::math::{Mat3, Vec3, mat3_inv, mat3_mul_vec3, spow};
use crate::scalar::ColourFloat;

#[inline]
fn cie_e<T: ColourFloat>() -> T { T::from_ratio(216, 24_389) }

#[inline]
fn cie_k<T: ColourFloat>() -> T { T::from_ratio(24_389, 27) }

// Björn Ottosson / colour-science Oklab matrices (D65-referenced).
fn oklab_m1<T: ColourFloat>() -> Mat3<T> {
    let r = |num: i128, den: i128| T::from_ratio(num, den);
    [
        [
            r(8_189_330_101, 10_000_000_000),
            r(3_618_667_424, 10_000_000_000),
            r(-1_288_597_137, 10_000_000_000),
        ],
        [
            r(329_845_436, 10_000_000_000),
            r(9_293_118_715, 10_000_000_000),
            r(361_456_387, 10_000_000_000),
        ],
        [
            r(482_003_018, 10_000_000_000),
            r(2_643_662_691, 10_000_000_000),
            r(6_338_517_070, 10_000_000_000),
        ],
    ]
}

fn oklab_m2<T: ColourFloat>() -> Mat3<T> {
    let r = |num: i128, den: i128| T::from_ratio(num, den);
    [
        [
            r(2_104_542_553, 10_000_000_000),
            r(7_936_177_850, 10_000_000_000),
            r(-40_720_468, 10_000_000_000),
        ],
        [
            r(19_779_984_951, 10_000_000_000),
            r(-24_285_922_050, 10_000_000_000),
            r(4_505_937_099, 10_000_000_000),
        ],
        [
            r(259_040_371, 10_000_000_000),
            r(7_827_717_662, 10_000_000_000),
            r(-8_086_757_660, 10_000_000_000),
        ],
    ]
}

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
/// let d65 = Illuminant::<f64>::D65;
/// let xyy = xyz_to_xyy(d65.xyz(), d65.xy());
/// assert!((xyy[0] - 0.3127).abs() < 1e-12);
/// assert!((xyy[1] - 0.3290).abs() < 1e-12);
/// assert!((xyy[2] - 1.0).abs() < 1e-12);
/// ```
pub fn xyz_to_xyy<T: ColourFloat>(xyz: Vec3<T>, whitepoint: Chromaticity<T>) -> Vec3<T> {
    let sum = xyz[0] + xyz[1] + xyz[2];
    if sum.abs() < T::EPSILON_ZERO {
        [whitepoint.x, whitepoint.y, T::ZERO]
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
/// CIE XYZ tristimulus values (returns `[0, 0, 0]` when `y <= 0`).
///
/// # Examples
///
/// ```
/// use fornax_colour::{Illuminant, xyy_to_xyz, xyz_to_xyy};
///
/// let d65 = Illuminant::<f64>::D65;
/// let xyz = d65.xyz();
/// let back = xyy_to_xyz(xyz_to_xyy(xyz, d65.xy()));
/// assert!((back[0] - xyz[0]).abs() < 1e-12);
/// assert!((back[2] - xyz[2]).abs() < 1e-12);
/// ```
pub fn xyy_to_xyz<T: ColourFloat>(xyy: Vec3<T>) -> Vec3<T> {
    let [x, y, cap_y] = xyy;
    if y.abs() < T::EPSILON_ZERO {
        [T::ZERO, T::ZERO, T::ZERO]
    } else {
        [x * cap_y / y, cap_y, (T::ONE - x - y) * cap_y / y]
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
/// let ucs = xyz_to_ucs([0.3_f64, 0.4, 0.5]);
/// let back = ucs_to_xyz(ucs);
/// assert!((back[0] - 0.3).abs() < 1e-12);
/// assert!((back[1] - 0.4).abs() < 1e-12);
/// assert!((back[2] - 0.5).abs() < 1e-12);
/// ```
#[inline]
pub fn xyz_to_ucs<T: ColourFloat>(xyz: Vec3<T>) -> Vec3<T> {
    [
        T::from_ratio(2, 3) * xyz[0],
        xyz[1],
        T::from_ratio(1, 2) * (-xyz[0] + T::from_i32(3) * xyz[1] + xyz[2]),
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
/// let back = ucs_to_xyz(xyz_to_ucs([0.2_f64, 0.5, 0.8]));
/// assert!((back[2] - 0.8).abs() < 1e-12);
/// ```
#[inline]
pub fn ucs_to_xyz<T: ColourFloat>(ucs: Vec3<T>) -> Vec3<T> {
    let k = T::from_ratio(3, 2);
    [
        k * ucs[0],
        ucs[1],
        k * ucs[0] - T::from_i32(3) * ucs[1] + T::from_i32(2) * ucs[2],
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
/// let wp = Illuminant::<f64>::D65.xyz();
/// let lab = xyz_to_lab(wp, wp);
/// assert!((lab[0] - 100.0).abs() < 1e-12);
/// assert!(lab[1].abs() < 1e-12);
/// assert!(lab[2].abs() < 1e-12);
/// ```
pub fn xyz_to_lab<T: ColourFloat>(xyz: Vec3<T>, whitepoint: Vec3<T>) -> Vec3<T> {
    let e = cie_e::<T>();
    let k = cie_k::<T>();
    let c16 = T::from_i32(16);
    let c116 = T::from_i32(116);
    let f = |t: T| -> T {
        if t > e {
            t.cbrt()
        } else {
            (k * t + c16) / c116
        }
    };
    let fx = f(xyz[0] / whitepoint[0]);
    let fy = f(xyz[1] / whitepoint[1]);
    let fz = f(xyz[2] / whitepoint[2]);
    [
        c116 * fy - c16,
        T::from_i32(500) * (fx - fy),
        T::from_i32(200) * (fy - fz),
    ]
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
/// let wp = Illuminant::<f64>::D65.xyz();
/// let xyz = [0.4124, 0.2126, 0.0193];
/// let back = lab_to_xyz(xyz_to_lab(xyz, wp), wp);
/// assert!((back[0] - xyz[0]).abs() < 1e-12);
/// assert!((back[1] - xyz[1]).abs() < 1e-12);
/// assert!((back[2] - xyz[2]).abs() < 1e-12);
/// ```
pub fn lab_to_xyz<T: ColourFloat>(lab: Vec3<T>, whitepoint: Vec3<T>) -> Vec3<T> {
    let e = cie_e::<T>();
    let k = cie_k::<T>();
    let c16 = T::from_i32(16);
    let c116 = T::from_i32(116);
    let [l, a, b] = lab;
    let fy = (l + c16) / c116;
    let fx = a / T::from_i32(500) + fy;
    let fz = fy - b / T::from_i32(200);

    let inv_f = |f: T| -> T {
        let f3 = f * f * f;
        if f3 > e { f3 } else { (c116 * f - c16) / k }
    };
    let yr = if l > k * e { fy * fy * fy } else { l / k };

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
/// let lch = lab_to_lchab([50.0_f64, 0.0, 10.0]);
/// assert!((lch[1] - 10.0).abs() < 1e-12);
/// assert!((lch[2] - 90.0).abs() < 1e-12);
/// ```
#[inline]
pub fn lab_to_lchab<T: ColourFloat>(lab: Vec3<T>) -> Vec3<T> {
    let [l, a, b] = lab;
    let c = a.hypot(b);
    let h = b.atan2(a).to_degrees().rem_euclid(T::from_i32(360));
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
/// let lab = lchab_to_lab([50.0_f64, 10.0, 90.0]);
/// assert!(lab[1].abs() < 1e-12);
/// assert!((lab[2] - 10.0).abs() < 1e-12);
/// ```
#[inline]
pub fn lchab_to_lab<T: ColourFloat>(lch: Vec3<T>) -> Vec3<T> {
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
/// let wp = Illuminant::<f64>::D65.xyz();
/// let luv = xyz_to_luv(wp, wp);
/// assert!((luv[0] - 100.0).abs() < 1e-12);
/// assert!(luv[1].abs() < 1e-12);
/// ```
pub fn xyz_to_luv<T: ColourFloat>(xyz: Vec3<T>, whitepoint: Vec3<T>) -> Vec3<T> {
    let yr = xyz[1] / whitepoint[1];
    let l = if yr > cie_e::<T>() {
        T::from_i32(116) * yr.cbrt() - T::from_i32(16)
    } else {
        cie_k::<T>() * yr
    };

    let (u_p, v_p) = uv_prime(xyz);
    let (un_p, vn_p) = uv_prime(whitepoint);
    let c13 = T::from_i32(13);
    [l, c13 * l * (u_p - un_p), c13 * l * (v_p - vn_p)]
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
/// let wp = Illuminant::<f64>::D65.xyz();
/// let xyz = [0.3, 0.4, 0.5];
/// let back = luv_to_xyz(xyz_to_luv(xyz, wp), wp);
/// assert!((back[0] - xyz[0]).abs() < 1e-12);
/// assert!((back[1] - xyz[1]).abs() < 1e-12);
/// assert!((back[2] - xyz[2]).abs() < 1e-12);
/// ```
pub fn luv_to_xyz<T: ColourFloat>(luv: Vec3<T>, whitepoint: Vec3<T>) -> Vec3<T> {
    let [l, u, v] = luv;
    if l.abs() < T::EPSILON_ZERO {
        return [T::ZERO, T::ZERO, T::ZERO];
    }
    let e = cie_e::<T>();
    let k = cie_k::<T>();
    let y = if l > k * e {
        ((l + T::from_i32(16)) / T::from_i32(116)).powi(3) * whitepoint[1]
    } else {
        (l / k) * whitepoint[1]
    };
    let (un_p, vn_p) = uv_prime(whitepoint);
    let c13 = T::from_i32(13);
    let u_p = u / (c13 * l) + un_p;
    let v_p = v / (c13 * l) + vn_p;
    if v_p.abs() < T::EPSILON_ZERO {
        return [T::ZERO, T::ZERO, T::ZERO];
    }
    let four_vp = T::from_i32(4) * v_p;
    let x = y * (T::from_i32(9) * u_p) / four_vp;
    let z = y * (T::from_i32(12) - T::from_i32(3) * u_p - T::from_i32(20) * v_p) / four_vp;
    [x, y, z]
}

#[inline]
fn uv_prime<T: ColourFloat>(xyz: Vec3<T>) -> (T, T) {
    let den = xyz[0] + T::from_i32(15) * xyz[1] + T::from_i32(3) * xyz[2];
    if den.abs() < T::EPSILON_ZERO {
        (T::ZERO, T::ZERO)
    } else {
        (T::from_i32(4) * xyz[0] / den, T::from_i32(9) * xyz[1] / den)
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
/// let lch = luv_to_lchuv([50.0_f64, 3.0, 4.0]);
/// assert!((lch[1] - 5.0).abs() < 1e-12);
/// ```
#[inline]
pub fn luv_to_lchuv<T: ColourFloat>(luv: Vec3<T>) -> Vec3<T> { lab_to_lchab(luv) }

/// Converts cylindrical CIE L*C*h(uv) (hue in degrees) to CIE L*u*v*.
///
/// # Examples
///
/// ```
/// use fornax_colour::{lchuv_to_luv, luv_to_lchuv};
///
/// let luv = [50.0_f64, 3.0, 4.0];
/// let back = lchuv_to_luv(luv_to_lchuv(luv));
/// assert!((back[1] - 3.0).abs() < 1e-12);
/// assert!((back[2] - 4.0).abs() < 1e-12);
/// ```
#[inline]
pub fn lchuv_to_luv<T: ColourFloat>(lch: Vec3<T>) -> Vec3<T> { lchab_to_lab(lch) }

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
/// let xyz = rgb_to_xyz([1.0_f64, 0.0, 0.0], RgbSpace::Srgb, true);
/// let oklab = xyz_to_oklab(xyz);
/// assert!((oklab[0] - 0.627955).abs() < 1e-4);
/// assert!((oklab[1] - 0.224863).abs() < 1e-4);
/// assert!((oklab[2] - 0.125846).abs() < 1e-4);
/// ```
pub fn xyz_to_oklab<T: ColourFloat>(xyz_d65: Vec3<T>) -> Vec3<T> {
    let lms = mat3_mul_vec3(&oklab_m1::<T>(), xyz_d65);
    let lms_cbrt = [lms[0].cbrt(), lms[1].cbrt(), lms[2].cbrt()];
    mat3_mul_vec3(&oklab_m2::<T>(), lms_cbrt)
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
/// let xyz = Illuminant::<f64>::D65.xyz();
/// let back = oklab_to_xyz(xyz_to_oklab(xyz));
/// assert!((back[0] - xyz[0]).abs() < 1e-6);
/// assert!((back[1] - xyz[1]).abs() < 1e-6);
/// assert!((back[2] - xyz[2]).abs() < 1e-6);
/// ```
pub fn oklab_to_xyz<T: ColourFloat>(oklab: Vec3<T>) -> Vec3<T> {
    let m2_inv = mat3_inv(&oklab_m2::<T>()).expect("OKLAB_M2 is invertible");
    let m1_inv = mat3_inv(&oklab_m1::<T>()).expect("OKLAB_M1 is invertible");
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
/// let oklch = oklab_to_oklch([0.7_f64, 0.0, 0.1]);
/// assert!((oklch[1] - 0.1).abs() < 1e-12);
/// assert!((oklch[2] - 90.0).abs() < 1e-12);
/// ```
#[inline]
pub fn oklab_to_oklch<T: ColourFloat>(oklab: Vec3<T>) -> Vec3<T> { lab_to_lchab(oklab) }

/// Converts cylindrical Oklch `[L, C, h]` (hue in degrees) to Oklab `[L, a,
/// b]`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{oklab_to_oklch, oklch_to_oklab};
///
/// let oklab = [0.6_f64, 0.12, -0.05];
/// let back = oklch_to_oklab(oklab_to_oklch(oklab));
/// assert!((back[1] - 0.12).abs() < 1e-12);
/// assert!((back[2] + 0.05).abs() < 1e-12);
/// ```
#[inline]
pub fn oklch_to_oklab<T: ColourFloat>(oklch: Vec3<T>) -> Vec3<T> { lchab_to_lab(oklch) }

/// Converts CIE XYZ to cone responses (`[L, M, S]`) using `cat`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ChromaticAdaptationTransform, lms_to_xyz, xyz_to_lms};
///
/// let xyz = [0.3_f64, 0.4, 0.5];
/// let lms = xyz_to_lms(xyz, ChromaticAdaptationTransform::Bradford);
/// let back = lms_to_xyz(lms, ChromaticAdaptationTransform::Bradford)?;
/// assert!((back[0] - xyz[0]).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
#[inline]
pub fn xyz_to_lms<T: ColourFloat>(xyz: Vec3<T>, cat: ChromaticAdaptationTransform) -> Vec3<T> {
    mat3_mul_vec3(&cat.matrix::<T>(), xyz)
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
/// let xyz = [0.2_f64, 0.5, 0.1];
/// let back = lms_to_xyz(
///     xyz_to_lms(xyz, ChromaticAdaptationTransform::Cat16),
///     ChromaticAdaptationTransform::Cat16,
/// )?;
/// assert!((back[1] - xyz[1]).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn lms_to_xyz<T: ColourFloat>(
    lms: Vec3<T>,
    cat: ChromaticAdaptationTransform,
) -> Result<Vec3<T>, ColourError> {
    let inv = mat3_inv(&cat.matrix::<T>())?;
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
/// let hsv = rgb_to_hsv([0.0_f64, 1.0, 0.0]);
/// assert!((hsv[0] - 1.0 / 3.0).abs() < 1e-12);
/// assert!((hsv[1] - 1.0).abs() < 1e-12);
/// assert!((hsv[2] - 1.0).abs() < 1e-12);
/// let back = hsv_to_rgb(hsv);
/// assert!((back[1] - 1.0).abs() < 1e-12);
/// ```
pub fn rgb_to_hsv<T: ColourFloat>(rgb: Vec3<T>) -> Vec3<T> {
    let [r, g, b] = rgb;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let v = max;
    let s = if max.abs() < T::EPSILON_ZERO {
        T::ZERO
    } else {
        delta / max
    };
    let c6 = T::from_i32(6);
    let h = if delta.abs() < T::EPSILON_ZERO {
        T::ZERO
    } else if (max - r).abs() < T::EPSILON_ZERO {
        ((g - b) / delta).rem_euclid(c6) / c6
    } else if (max - g).abs() < T::EPSILON_ZERO {
        ((b - r) / delta + T::from_i32(2)) / c6
    } else {
        ((r - g) / delta + T::from_i32(4)) / c6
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
/// let rgb = hsv_to_rgb([0.0_f64, 1.0, 1.0]);
/// assert!((rgb[0] - 1.0).abs() < 1e-12);
/// assert!(rgb[1].abs() < 1e-12);
/// ```
pub fn hsv_to_rgb<T: ColourFloat>(hsv: Vec3<T>) -> Vec3<T> {
    let [h, s, v] = hsv;
    if s.abs() < T::EPSILON_ZERO {
        return [v, v, v];
    }
    let h6 = h.rem_euclid(T::ONE) * T::from_i32(6);
    let sector = h6.to_i32_floor();
    let f = h6 - T::from_i32(sector);
    let p = v * (T::ONE - s);
    let q = v * (T::ONE - s * f);
    let t = v * (T::ONE - s * (T::ONE - f));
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
/// let hsl = rgb_to_hsl([0.2_f64, 0.4, 0.8]);
/// let back = hsl_to_rgb(hsl);
/// assert!((back[0] - 0.2).abs() < 1e-12);
/// assert!((back[1] - 0.4).abs() < 1e-12);
/// assert!((back[2] - 0.8).abs() < 1e-12);
/// ```
pub fn rgb_to_hsl<T: ColourFloat>(rgb: Vec3<T>) -> Vec3<T> {
    let [r, g, b] = rgb;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let l = T::from_ratio(1, 2) * (max + min);

    if delta.abs() < T::EPSILON_ZERO {
        return [T::ZERO, T::ZERO, l];
    }

    let c2 = T::from_i32(2);
    let c6 = T::from_i32(6);
    let s = delta / (T::ONE - (c2 * l - T::ONE).abs()).max(T::EPSILON_ZERO);
    let h = if (max - r).abs() < T::EPSILON_ZERO {
        ((g - b) / delta).rem_euclid(c6) / c6
    } else if (max - g).abs() < T::EPSILON_ZERO {
        ((b - r) / delta + c2) / c6
    } else {
        ((r - g) / delta + T::from_i32(4)) / c6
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
/// let rgb = hsl_to_rgb([2.0_f64 / 3.0, 1.0, 0.5]);
/// assert!(rgb[0].abs() < 1e-12);
/// assert!(rgb[1].abs() < 1e-12);
/// assert!((rgb[2] - 1.0).abs() < 1e-12);
/// ```
pub fn hsl_to_rgb<T: ColourFloat>(hsl: Vec3<T>) -> Vec3<T> {
    let [h, s, l] = hsl;
    if s.abs() < T::EPSILON_ZERO {
        return [l, l, l];
    }
    let half = T::from_ratio(1, 2);
    let q = if l < half {
        l * (T::ONE + s)
    } else {
        l + s - l * s
    };
    let p = T::from_i32(2) * l - q;
    let one_sixth = T::from_ratio(1, 6);
    let one_third = T::from_ratio(1, 3);
    let two_thirds = T::from_ratio(2, 3);
    let c6 = T::from_i32(6);
    let hue_to_rgb = |mut t: T| -> T {
        t = t.rem_euclid(T::ONE);
        if t < one_sixth {
            p + (q - p) * c6 * t
        } else if t < half {
            q
        } else if t < two_thirds {
            p + (q - p) * (two_thirds - t) * c6
        } else {
            p
        }
    };
    [
        hue_to_rgb(h + one_third),
        hue_to_rgb(h),
        hue_to_rgb(h - one_third),
    ]
}

/// Luma/chroma weighting coefficients for full-range Y'CbCr conversion.
///
/// # Examples
///
/// ```
/// use fornax_colour::YCbCrWeights;
///
/// let (kr, kg, kb) = YCbCrWeights::<f64>::Bt709.coefficients();
/// assert!((kr + kg + kb - 1.0).abs() < 1e-12);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum YCbCrWeights<T = f64> {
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
        kr: T,
        /// Blue luma weight.
        kb: T,
    },
}

impl<T: ColourFloat> YCbCrWeights<T> {
    /// Returns `(Kr, Kg, Kb)` luma weights summing to `1.0`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fornax_colour::YCbCrWeights;
    ///
    /// let (kr, kg, kb) = YCbCrWeights::<f64>::Bt601.coefficients();
    /// assert!((kr - 0.299).abs() < 1e-12);
    /// assert!((kg - 0.587).abs() < 1e-12);
    /// assert!((kb - 0.114).abs() < 1e-12);
    /// ```
    pub fn coefficients(self) -> (T, T, T) {
        match self {
            Self::Bt601 => (
                T::from_ratio(299, 1000),
                T::from_ratio(587, 1000),
                T::from_ratio(114, 1000),
            ),
            Self::Bt709 => (
                T::from_ratio(2126, 10_000),
                T::from_ratio(7152, 10_000),
                T::from_ratio(722, 10_000),
            ),
            Self::Bt2020 => (
                T::from_ratio(2627, 10_000),
                T::from_ratio(6780, 10_000),
                T::from_ratio(593, 10_000),
            ),
            Self::Custom { kr, kb } => (kr, T::ONE - kr - kb, kb),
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
/// let rgb = [0.25_f64, 0.5, 0.75];
/// let ycc = rgb_to_ycbcr(rgb, YCbCrWeights::Bt709);
/// let back = ycbcr_to_rgb(ycc, YCbCrWeights::Bt709);
/// assert!((back[0] - rgb[0]).abs() < 1e-12);
/// assert!((back[1] - rgb[1]).abs() < 1e-12);
/// assert!((back[2] - rgb[2]).abs() < 1e-12);
/// ```
pub fn rgb_to_ycbcr<T: ColourFloat>(rgb: Vec3<T>, weights: YCbCrWeights<T>) -> Vec3<T> {
    let (kr, kg, kb) = weights.coefficients();
    let [r, g, b] = rgb;
    let y = kr * r + kg * g + kb * b;
    let half = T::from_ratio(1, 2);
    let cb = half * (b - y) / (T::ONE - kb) + half;
    let cr = half * (r - y) / (T::ONE - kr) + half;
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
/// let rgb = ycbcr_to_rgb([0.5_f64, 0.5, 0.5], YCbCrWeights::Bt709);
/// assert!((rgb[0] - 0.5).abs() < 1e-12);
/// assert!((rgb[1] - 0.5).abs() < 1e-12);
/// assert!((rgb[2] - 0.5).abs() < 1e-12);
/// ```
pub fn ycbcr_to_rgb<T: ColourFloat>(ycbcr: Vec3<T>, weights: YCbCrWeights<T>) -> Vec3<T> {
    let (kr, kg, kb) = weights.coefficients();
    let [y, cb_raw, cr_raw] = ycbcr;
    let half = T::from_ratio(1, 2);
    let c2 = T::from_i32(2);
    let cb = cb_raw - half;
    let cr = cr_raw - half;
    let r = y + c2 * (T::ONE - kr) * cr;
    let b = y + c2 * (T::ONE - kb) * cb;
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
/// let de = delta_e_cie1976([50.0_f64, 0.0, 0.0], [53.0, 4.0, 0.0]);
/// assert!((de - 5.0).abs() < 1e-12);
/// ```
#[inline]
pub fn delta_e_cie1976<T: ColourFloat>(lab1: Vec3<T>, lab2: Vec3<T>) -> T {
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
/// let de = delta_e_cie2000([50.0_f64, 2.6772, -79.7751], [50.0, 0.0, -82.7485]);
/// assert!((de - 2.0425).abs() < 1e-4);
/// ```
pub fn delta_e_cie2000<T: ColourFloat>(lab1: Vec3<T>, lab2: Vec3<T>) -> T {
    let [l1, a1, b1] = lab1;
    let [l2, a2, b2] = lab2;
    let half = T::from_ratio(1, 2);
    let c2 = T::from_i32(2);
    let c180 = T::from_i32(180);
    let c360 = T::from_i32(360);

    let c1 = a1.hypot(b1);
    let c2_val = a2.hypot(b2);
    let c_bar = half * (c1 + c2_val);
    let c_bar7 = c_bar.powi(7);
    let twenty_five7 = T::from_i32(25).powi(7);
    let g = half * (T::ONE - (c_bar7 / (c_bar7 + twenty_five7)).sqrt());

    let a1_p = (T::ONE + g) * a1;
    let a2_p = (T::ONE + g) * a2;
    let c1_p = a1_p.hypot(b1);
    let c2_p = a2_p.hypot(b2);

    let hue_prime = |a_p: T, b: T| -> T {
        if a_p == T::ZERO && b == T::ZERO {
            T::ZERO
        } else {
            b.atan2(a_p).to_degrees().rem_euclid(c360)
        }
    };
    let h1_p = hue_prime(a1_p, b1);
    let h2_p = hue_prime(a2_p, b2);

    let dl_p = l2 - l1;
    let dc_p = c2_p - c1_p;

    let c_prod = c1_p * c2_p;
    let dh_p = if c_prod == T::ZERO {
        T::ZERO
    } else {
        let diff = h2_p - h1_p;
        if diff.abs() <= c180 {
            diff
        } else if diff > c180 {
            diff - c360
        } else {
            diff + c360
        }
    };
    let d_big_h_p = c2 * c_prod.sqrt() * (half * dh_p).to_radians().sin();

    let l_bar_p = half * (l1 + l2);
    let c_bar_p = half * (c1_p + c2_p);
    let h_bar_p = if c_prod == T::ZERO {
        h1_p + h2_p
    } else if (h1_p - h2_p).abs() <= c180 {
        half * (h1_p + h2_p)
    } else if h1_p + h2_p < c360 {
        half * (h1_p + h2_p + c360)
    } else {
        half * (h1_p + h2_p - c360)
    };

    let t = T::ONE - T::from_ratio(17, 100) * (h_bar_p - T::from_i32(30)).to_radians().cos()
        + T::from_ratio(24, 100) * (c2 * h_bar_p).to_radians().cos()
        + T::from_ratio(32, 100)
            * (T::from_i32(3) * h_bar_p + T::from_i32(6))
                .to_radians()
                .cos()
        - T::from_ratio(20, 100)
            * (T::from_i32(4) * h_bar_p - T::from_i32(63))
                .to_radians()
                .cos();

    let d_theta =
        T::from_i32(30) * (-((h_bar_p - T::from_i32(275)) / T::from_i32(25)).powi(2)).exp();
    let c_bar_p7 = c_bar_p.powi(7);
    let r_c = c2 * (c_bar_p7 / (c_bar_p7 + twenty_five7)).sqrt();
    let l_term = (l_bar_p - T::from_i32(50)).powi(2);
    let s_l = T::ONE + (T::from_ratio(15, 1000) * l_term) / (T::from_i32(20) + l_term).sqrt();
    let s_c = T::ONE + T::from_ratio(45, 1000) * c_bar_p;
    let s_h = T::ONE + T::from_ratio(15, 1000) * c_bar_p * t;
    let r_t = -(c2 * d_theta).to_radians().sin() * r_c;

    let term_l = dl_p / s_l;
    let term_c = dc_p / s_c;
    let term_h = d_big_h_p / s_h;
    (term_l * term_l + term_c * term_c + term_h * term_h + r_t * term_c * term_h).sqrt()
}

/// Computes `spow(x, 1/3)` helper re-exported internally if needed.
#[allow(dead_code)]
#[inline]
pub(crate) fn cbrt_signed<T: ColourFloat>(x: T) -> T { spow(x, T::from_ratio(1, 3)) }
