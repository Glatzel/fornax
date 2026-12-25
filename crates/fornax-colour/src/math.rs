//! Linear algebra and numerical helpers for 3-channel colourimetry.

use crate::error::ColourError;
use crate::illuminant::Chromaticity;
use crate::scalar::ColourFloat;

/// A 3-channel colour vector (`[R, G, B]`, `[X, Y, Z]`, `[L*, a*, b*]`, etc.).
pub type Vec3<T = f64> = [T; 3];

/// A row-major 3x3 colour transformation matrix.
pub type Mat3<T = f64> = [[T; 3]; 3];

/// The `f64` 3x3 identity matrix.
pub const IDENTITY_MAT3: Mat3<f64> = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Returns the 3x3 identity matrix in scalar precision `T`.
///
/// # Examples
///
/// ```
/// use fornax_colour::identity_mat3;
///
/// let id: [[f32; 3]; 3] = identity_mat3::<f32>();
/// assert_eq!(id[0][0], 1.0_f32);
/// ```
#[inline]
pub const fn identity_mat3<T: ColourFloat>() -> Mat3<T> {
    [
        [T::ONE, T::ZERO, T::ZERO],
        [T::ZERO, T::ONE, T::ZERO],
        [T::ZERO, T::ZERO, T::ONE],
    ]
}

/// Multiplies two row-major 3x3 matrices (`left * right`).
///
/// # Arguments
///
/// * `left` - Left-hand 3x3 matrix operand.
/// * `right` - Right-hand 3x3 matrix operand.
///
/// # Returns
///
/// The matrix product `left * right`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{IDENTITY_MAT3, mat3_mul};
///
/// let a = [[2.0, 0.0, 0.0], [0.0, 3.0, 0.0], [0.0, 0.0, 4.0]];
/// assert_eq!(mat3_mul(&a, &IDENTITY_MAT3), a);
/// ```
#[inline]
pub fn mat3_mul<T: ColourFloat>(left: &Mat3<T>, right: &Mat3<T>) -> Mat3<T> {
    let mut out = [[T::ZERO; 3]; 3];
    for (row, out_row) in out.iter_mut().enumerate() {
        for (col, slot) in out_row.iter_mut().enumerate() {
            *slot = left[row][0] * right[0][col]
                + left[row][1] * right[1][col]
                + left[row][2] * right[2][col];
        }
    }
    out
}

/// Multiplies a row-major 3x3 matrix by a 3-element column vector (`mat *
/// vec`).
///
/// # Arguments
///
/// * `mat` - Row-major 3x3 transformation matrix.
/// * `vec` - 3-element input vector.
///
/// # Returns
///
/// The transformed 3-element vector.
///
/// # Examples
///
/// ```
/// use fornax_colour::mat3_mul_vec3;
///
/// let scale = [[2.0, 0.0, 0.0], [0.0, 0.5, 0.0], [0.0, 0.0, 3.0]];
/// assert_eq!(mat3_mul_vec3(&scale, [1.0, 4.0, 2.0]), [2.0, 2.0, 6.0]);
/// ```
#[inline]
pub fn mat3_mul_vec3<T: ColourFloat>(mat: &Mat3<T>, vec: Vec3<T>) -> Vec3<T> {
    [
        mat[0][0] * vec[0] + mat[0][1] * vec[1] + mat[0][2] * vec[2],
        mat[1][0] * vec[0] + mat[1][1] * vec[1] + mat[1][2] * vec[2],
        mat[2][0] * vec[0] + mat[2][1] * vec[1] + mat[2][2] * vec[2],
    ]
}

/// Constructs a diagonal 3x3 matrix from `diag`.
///
/// # Arguments
///
/// * `diag` - Diagonal entries `[d0, d1, d2]`.
///
/// # Returns
///
/// A 3x3 diagonal matrix with `diag` on its main diagonal.
///
/// # Examples
///
/// ```
/// use fornax_colour::mat3_diag;
///
/// assert_eq!(
///     mat3_diag([1.0, 2.0, 3.0]),
///     [[1.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 3.0]]
/// );
/// ```
#[inline]
pub const fn mat3_diag<T: ColourFloat>(diag: Vec3<T>) -> Mat3<T> {
    [
        [diag[0], T::ZERO, T::ZERO],
        [T::ZERO, diag[1], T::ZERO],
        [T::ZERO, T::ZERO, diag[2]],
    ]
}

/// Computes the inverse of a 3x3 matrix.
///
/// # Arguments
///
/// * `mat` - Row-major 3x3 matrix to invert.
///
/// # Returns
///
/// The exact inverse matrix `mat^-1`.
///
/// # Errors
///
/// Returns [`ColourError::SingularMatrix`] if `mat` has non-finite entries or
/// `|det(mat)| < T::EPSILON_DET`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{IDENTITY_MAT3, mat3_inv};
///
/// let inv = mat3_inv(&IDENTITY_MAT3)?;
/// assert_eq!(inv, IDENTITY_MAT3);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn mat3_inv<T: ColourFloat>(mat: &Mat3<T>) -> Result<Mat3<T>, ColourError> {
    let c00 = mat[1][1] * mat[2][2] - mat[1][2] * mat[2][1];
    let c01 = mat[1][2] * mat[2][0] - mat[1][0] * mat[2][2];
    let c02 = mat[1][0] * mat[2][1] - mat[1][1] * mat[2][0];
    let det = mat[0][0] * c00 + mat[0][1] * c01 + mat[0][2] * c02;

    if !det.is_finite() || det.abs() < T::EPSILON_DET {
        return Err(ColourError::SingularMatrix(
            format!("determinant {:.3e} is singular or non-finite", det.to_f64()).into(),
        ));
    }

    let inv_det = T::ONE / det;
    Ok([
        [
            c00 * inv_det,
            (mat[0][2] * mat[2][1] - mat[0][1] * mat[2][2]) * inv_det,
            (mat[0][1] * mat[1][2] - mat[0][2] * mat[1][1]) * inv_det,
        ],
        [
            c01 * inv_det,
            (mat[0][0] * mat[2][2] - mat[0][2] * mat[2][0]) * inv_det,
            (mat[0][2] * mat[1][0] - mat[0][0] * mat[1][2]) * inv_det,
        ],
        [
            c02 * inv_det,
            (mat[0][1] * mat[2][0] - mat[0][0] * mat[2][1]) * inv_det,
            (mat[0][0] * mat[1][1] - mat[0][1] * mat[1][0]) * inv_det,
        ],
    ])
}

/// Checks whether `mat` is element-wise within `tolerance` of the identity
/// matrix.
///
/// # Arguments
///
/// * `mat` - Matrix to test.
/// * `tolerance` - Maximum allowed absolute deviation per element.
///
/// # Returns
///
/// `true` when every entry differs from the identity matrix by at most
/// `tolerance`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{IDENTITY_MAT3, mat3_is_approx_identity};
///
/// assert!(mat3_is_approx_identity(&IDENTITY_MAT3, 1e-12));
/// ```
pub fn mat3_is_approx_identity<T: ColourFloat>(mat: &Mat3<T>, tolerance: T) -> bool {
    for (r, row) in mat.iter().enumerate() {
        for (c, &val) in row.iter().enumerate() {
            let expected = if r == c { T::ONE } else { T::ZERO };
            if (val - expected).abs() > tolerance {
                return false;
            }
        }
    }
    true
}

/// Evaluates the sign-preserving power function `sign(x) * |x|^p`.
///
/// # Arguments
///
/// * `x` - Base value (may be negative).
/// * `p` - Real exponent.
///
/// # Returns
///
/// `0.0` when `x == 0.0`, otherwise `x.signum() * x.abs().powf(p)`.
///
/// # Examples
///
/// ```
/// use fornax_colour::spow;
///
/// assert!((spow(-4.0_f64, 0.5) + 2.0).abs() < 1e-12);
/// assert!((spow(4.0_f64, 0.5) - 2.0).abs() < 1e-12);
/// ```
#[inline]
pub fn spow<T: ColourFloat>(x: T, p: T) -> T {
    if x == T::ZERO {
        T::ZERO
    } else {
        x.signum() * x.abs().powf(p)
    }
}

/// Derives the SMPTE RP 177-1993 Normalised Primary Matrix (NPM) mapping
/// linear RGB to CIE XYZ from RGB primaries and reference whitepoint.
///
/// # Arguments
///
/// * `primaries` - Red, green, and blue primary CIE 1931 `(x, y)`
///   chromaticities.
/// * `whitepoint` - Reference whitepoint CIE 1931 `(x, y)` chromaticity.
///
/// # Returns
///
/// The 3x3 row-major matrix mapping linear RGB `[R, G, B]` to CIE XYZ `[X, Y,
/// Z]` such that `[1, 1, 1]` maps to `whitepoint.to_xyz()`.
///
/// # Errors
///
/// Returns [`ColourError::SingularMatrix`] if the primaries are collinear or
/// degenerate.
///
/// # References
///
/// * SMPTE RP 177-1993, *Derivation of Basic Television Color Equations*.
/// * `colour.models.rgb.derive_RGB_to_XYZ_matrix` in `colour-science/colour`.
///
/// # Examples
///
/// ```
/// use fornax_colour::{Chromaticity, Illuminant, mat3_mul_vec3, normalised_primary_matrix};
///
/// let srgb_primaries = [
///     Chromaticity::new(0.64_f64, 0.33)?,
///     Chromaticity::new(0.30, 0.60)?,
///     Chromaticity::new(0.15, 0.06)?,
/// ];
/// let npm = normalised_primary_matrix(srgb_primaries, Illuminant::D65.xy())?;
/// let white_xyz = mat3_mul_vec3(&npm, [1.0, 1.0, 1.0]);
/// assert!((white_xyz[1] - 1.0).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn normalised_primary_matrix<T: ColourFloat>(
    primaries: [Chromaticity<T>; 3],
    whitepoint: Chromaticity<T>,
) -> Result<Mat3<T>, ColourError> {
    let [r, g, b] = primaries;
    let p_mat: Mat3<T> = [
        [r.x, g.x, b.x],
        [r.y, g.y, b.y],
        [T::ONE - r.x - r.y, T::ONE - g.x - g.y, T::ONE - b.x - b.y],
    ];
    let p_inv = mat3_inv(&p_mat)?;
    let w_xyz = whitepoint.to_xyz();
    let coeffs = mat3_mul_vec3(&p_inv, w_xyz);
    Ok(mat3_mul(&p_mat, &mat3_diag(coeffs)))
}
