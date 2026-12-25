//! Linear algebra and numerical helpers for 3-channel colourimetry.

use crate::error::ColourError;
use crate::illuminant::Chromaticity;

/// A 3-channel colour vector (`[R, G, B]`, `[X, Y, Z]`, `[L*, a*, b*]`, etc.).
pub type Vec3 = [f64; 3];

/// A row-major 3x3 colour transformation matrix.
pub type Mat3 = [[f64; 3]; 3];

/// The 3x3 identity matrix.
pub const IDENTITY_MAT3: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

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
pub fn mat3_mul(left: &Mat3, right: &Mat3) -> Mat3 {
    let mut out = [[0.0_f64; 3]; 3];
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
pub fn mat3_mul_vec3(mat: &Mat3, vec: Vec3) -> Vec3 {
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
pub const fn mat3_diag(diag: Vec3) -> Mat3 {
    [
        [diag[0], 0.0, 0.0],
        [0.0, diag[1], 0.0],
        [0.0, 0.0, diag[2]],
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
/// `|det(mat)| < 1e-12`.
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
pub fn mat3_inv(mat: &Mat3) -> Result<Mat3, ColourError> {
    let c00 = mat[1][1] * mat[2][2] - mat[1][2] * mat[2][1];
    let c01 = mat[1][2] * mat[2][0] - mat[1][0] * mat[2][2];
    let c02 = mat[1][0] * mat[2][1] - mat[1][1] * mat[2][0];
    let det = mat[0][0] * c00 + mat[0][1] * c01 + mat[0][2] * c02;

    if !det.is_finite() || det.abs() < 1e-12 {
        return Err(ColourError::SingularMatrix(
            format!("determinant {det:.3e} is singular or non-finite").into(),
        ));
    }

    let inv_det = 1.0 / det;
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

/// Checks whether `mat` is element-wise within `tolerance` of
/// [`IDENTITY_MAT3`].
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
pub fn mat3_is_approx_identity(mat: &Mat3, tolerance: f64) -> bool {
    for (r, row) in mat.iter().enumerate() {
        for (c, &val) in row.iter().enumerate() {
            let expected = if r == c { 1.0 } else { 0.0 };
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
/// assert!((spow(-4.0, 0.5) + 2.0).abs() < 1e-12);
/// assert!((spow(4.0, 0.5) - 2.0).abs() < 1e-12);
/// ```
#[inline]
pub fn spow(x: f64, p: f64) -> f64 {
    if x == 0.0 {
        0.0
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
///     Chromaticity::new(0.64, 0.33)?,
///     Chromaticity::new(0.30, 0.60)?,
///     Chromaticity::new(0.15, 0.06)?,
/// ];
/// let npm = normalised_primary_matrix(srgb_primaries, Illuminant::D65.xy())?;
/// let white_xyz = mat3_mul_vec3(&npm, [1.0, 1.0, 1.0]);
/// assert!((white_xyz[1] - 1.0).abs() < 1e-12);
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
pub fn normalised_primary_matrix(
    primaries: [Chromaticity; 3],
    whitepoint: Chromaticity,
) -> Result<Mat3, ColourError> {
    let [r, g, b] = primaries;
    let p_mat: Mat3 = [
        [r.x, g.x, b.x],
        [r.y, g.y, b.y],
        [1.0 - r.x - r.y, 1.0 - g.x - g.y, 1.0 - b.x - b.y],
    ];
    let p_inv = mat3_inv(&p_mat)?;
    let w_xyz = whitepoint.to_xyz();
    let coeffs = mat3_mul_vec3(&p_inv, w_xyz);
    Ok(mat3_mul(&p_mat, &mat3_diag(coeffs)))
}
