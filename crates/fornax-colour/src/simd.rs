use fearless_simd::{Bytes, Level, Select, Simd, SimdBase, SimdFloat, SimdInt, dispatch};

use crate::graph::CompiledStage;
use crate::math::{Mat3, Vec3, mat3_inv, mat3_mul_vec3};
use crate::transfer::TransferFunction;

pub(crate) const BLOCK_PIXELS: usize = 256;

#[inline(always)]
fn fast_log2_f32<S: Simd>(simd: S, x: S::f32s) -> S::f32s {
    let xb = x.to_bits();
    let adj = xb + S::u32s::splat(simd, 0x004a_fb0d);
    let exp_i = (adj >> 23).bitcast::<S::i32s>() - S::i32s::splat(simd, 127);
    let exp_f: S::f32s = exp_i.to_float();
    let m_bits = (adj & S::u32s::splat(simd, 0x007f_ffff)) + S::u32s::splat(simd, 0x3f35_04f3);
    let m = S::f32s::from_bits(m_bits);
    let one = S::f32s::splat(simd, 1.0);
    let u = (m - one) / (m + one);
    let u2 = u * u;
    let mut poly = S::f32s::splat(simd, 1.0 / 9.0);
    poly = poly.mul_add(u2, S::f32s::splat(simd, 1.0 / 7.0));
    poly = poly.mul_add(u2, S::f32s::splat(simd, 1.0 / 5.0));
    poly = poly.mul_add(u2, S::f32s::splat(simd, 1.0 / 3.0));
    poly = poly.mul_add(u2, one);
    let log2_m = u * poly * S::f32s::splat(simd, 2.0 / core::f32::consts::LN_2);
    exp_f + log2_m
}

#[inline(always)]
fn fast_exp2_f32<S: Simd>(simd: S, x: S::f32s) -> S::f32s {
    let xc = x.clamp(S::f32s::splat(simd, -126.0), S::f32s::splat(simd, 127.0));
    let k = xc.round_ties_even();
    let f = xc - k;
    let t = f * S::f32s::splat(simd, core::f32::consts::LN_2);
    let one = S::f32s::splat(simd, 1.0);
    let mut poly = S::f32s::splat(simd, 1.0 / 5040.0);
    poly = poly.mul_add(t, S::f32s::splat(simd, 1.0 / 720.0));
    poly = poly.mul_add(t, S::f32s::splat(simd, 1.0 / 120.0));
    poly = poly.mul_add(t, S::f32s::splat(simd, 1.0 / 24.0));
    poly = poly.mul_add(t, S::f32s::splat(simd, 1.0 / 6.0));
    poly = poly.mul_add(t, S::f32s::splat(simd, 0.5));
    poly = poly.mul_add(t, one);
    poly = poly.mul_add(t, one);
    let scale_i = (k.to_int::<S::i32s>() + S::i32s::splat(simd, 127)) << 23;
    let scale = S::f32s::from_bits(scale_i.bitcast::<S::u32s>());
    poly * scale
}

#[inline(always)]
fn fast_powf_f32<S: Simd>(simd: S, abs_x: S::f32s, exp: S::f32s) -> S::f32s {
    let zero = S::f32s::splat(simd, 0.0);
    let is_zero = abs_x.simd_le(zero);
    let safe = is_zero.select(S::f32s::splat(simd, 1.0), abs_x);
    let res = fast_exp2_f32(simd, exp * fast_log2_f32(simd, safe));
    is_zero.select(zero, res)
}

#[inline(always)]
fn fast_spow_f32<S: Simd>(simd: S, x: S::f32s, exp: S::f32s) -> S::f32s {
    let zero = S::f32s::splat(simd, 0.0);
    let sign_bit = x.to_bits() & S::u32s::splat(simd, 0x8000_0000);
    let p = fast_powf_f32(simd, x.abs(), exp);
    let is_zero = x.simd_eq(zero);
    is_zero.select(zero, S::f32s::from_bits(p.to_bits() | sign_bit))
}

#[inline(always)]
fn fast_cbrt_f32<S: Simd>(simd: S, x: S::f32s) -> S::f32s {
    let zero = S::f32s::splat(simd, 0.0);
    let sign = x.to_bits() & S::u32s::splat(simd, 0x8000_0000);
    let a = x.abs();
    let b = a.to_bits();
    let mut q = (b >> 2) + (b >> 4);
    q = q + (q >> 4);
    q = q + (q >> 8);
    q = q + (q >> 16);
    let mut y = S::f32s::from_bits(q + S::u32s::splat(simd, 0x2a51_7d47));
    let two_a = a + a;
    let y3 = y * y * y;
    y = y * (y3 + two_a) / (y3 + y3 + a);
    let y3_2 = y * y * y;
    y = y * (y3_2 + two_a) / (y3_2 + y3_2 + a);
    let is_zero = a.simd_eq(zero);
    is_zero.select(zero, S::f32s::from_bits(y.to_bits() | sign))
}

#[inline(always)]
fn fast_ln_f32<S: Simd>(simd: S, x: S::f32s) -> S::f32s {
    fast_log2_f32(simd, x) * S::f32s::splat(simd, core::f32::consts::LN_2)
}

#[inline(always)]
fn fast_exp_f32<S: Simd>(simd: S, x: S::f32s) -> S::f32s {
    fast_exp2_f32(simd, x * S::f32s::splat(simd, core::f32::consts::LOG2_E))
}

#[inline(always)]
fn apply_matrix_soa_f32<S: Simd>(
    simd: S,
    m: &Mat3<f32>,
    r: &mut [f32],
    g: &mut [f32],
    b: &mut [f32],
) {
    let m00 = S::f32s::splat(simd, m[0][0]);
    let m01 = S::f32s::splat(simd, m[0][1]);
    let m02 = S::f32s::splat(simd, m[0][2]);
    let m10 = S::f32s::splat(simd, m[1][0]);
    let m11 = S::f32s::splat(simd, m[1][1]);
    let m12 = S::f32s::splat(simd, m[1][2]);
    let m20 = S::f32s::splat(simd, m[2][0]);
    let m21 = S::f32s::splat(simd, m[2][1]);
    let m22 = S::f32s::splat(simd, m[2][2]);

    let lanes = S::f32s::LEN;
    let mut rc = r.chunks_exact_mut(lanes);
    let mut gc = g.chunks_exact_mut(lanes);
    let mut bc = b.chunks_exact_mut(lanes);
    for ((r_s, g_s), b_s) in (&mut rc).zip(&mut gc).zip(&mut bc) {
        let rv = S::f32s::from_slice(simd, r_s);
        let gv = S::f32s::from_slice(simd, g_s);
        let bv = S::f32s::from_slice(simd, b_s);
        m00.mul_add(rv, m01.mul_add(gv, m02 * bv)).store_slice(r_s);
        m10.mul_add(rv, m11.mul_add(gv, m12 * bv)).store_slice(g_s);
        m20.mul_add(rv, m21.mul_add(gv, m22 * bv)).store_slice(b_s);
    }
    for ((r_s, g_s), b_s) in rc
        .into_remainder()
        .iter_mut()
        .zip(gc.into_remainder())
        .zip(bc.into_remainder())
    {
        let out = mat3_mul_vec3(m, [*r_s, *g_s, *b_s]);
        *r_s = out[0];
        *g_s = out[1];
        *b_s = out[2];
    }
}

#[inline(always)]
fn apply_matrix_soa_f64<S: Simd>(
    simd: S,
    m: &Mat3<f64>,
    r: &mut [f64],
    g: &mut [f64],
    b: &mut [f64],
) {
    let m00 = S::f64s::splat(simd, m[0][0]);
    let m01 = S::f64s::splat(simd, m[0][1]);
    let m02 = S::f64s::splat(simd, m[0][2]);
    let m10 = S::f64s::splat(simd, m[1][0]);
    let m11 = S::f64s::splat(simd, m[1][1]);
    let m12 = S::f64s::splat(simd, m[1][2]);
    let m20 = S::f64s::splat(simd, m[2][0]);
    let m21 = S::f64s::splat(simd, m[2][1]);
    let m22 = S::f64s::splat(simd, m[2][2]);

    let lanes = S::f64s::LEN;
    let mut rc = r.chunks_exact_mut(lanes);
    let mut gc = g.chunks_exact_mut(lanes);
    let mut bc = b.chunks_exact_mut(lanes);
    for ((r_s, g_s), b_s) in (&mut rc).zip(&mut gc).zip(&mut bc) {
        let rv = S::f64s::from_slice(simd, r_s);
        let gv = S::f64s::from_slice(simd, g_s);
        let bv = S::f64s::from_slice(simd, b_s);
        m00.mul_add(rv, m01.mul_add(gv, m02 * bv)).store_slice(r_s);
        m10.mul_add(rv, m11.mul_add(gv, m12 * bv)).store_slice(g_s);
        m20.mul_add(rv, m21.mul_add(gv, m22 * bv)).store_slice(b_s);
    }
    for ((r_s, g_s), b_s) in rc
        .into_remainder()
        .iter_mut()
        .zip(gc.into_remainder())
        .zip(bc.into_remainder())
    {
        let out = mat3_mul_vec3(m, [*r_s, *g_s, *b_s]);
        *r_s = out[0];
        *g_s = out[1];
        *b_s = out[2];
    }
}

#[inline(always)]
fn deinterleave_f32(src: &[f32], r: &mut [f32], g: &mut [f32], b: &mut [f32]) {
    for (i, px) in src.as_chunks::<3>().0.iter().enumerate() {
        r[i] = px[0];
        g[i] = px[1];
        b[i] = px[2];
    }
}

#[inline(always)]
fn interleave_f32(r: &[f32], g: &[f32], b: &[f32], dst: &mut [f32]) {
    for (i, px) in dst.as_chunks_mut::<3>().0.iter_mut().enumerate() {
        px[0] = r[i];
        px[1] = g[i];
        px[2] = b[i];
    }
}

#[inline(always)]
fn deinterleave_f64(src: &[f64], r: &mut [f64], g: &mut [f64], b: &mut [f64]) {
    for (i, px) in src.as_chunks::<3>().0.iter().enumerate() {
        r[i] = px[0];
        g[i] = px[1];
        b[i] = px[2];
    }
}

#[inline(always)]
fn interleave_f64(r: &[f64], g: &[f64], b: &[f64], dst: &mut [f64]) {
    for (i, px) in dst.as_chunks_mut::<3>().0.iter_mut().enumerate() {
        px[0] = r[i];
        px[1] = g[i];
        px[2] = b[i];
    }
}

#[inline(always)]
fn apply_transfer_encode_vec_f32<S: Simd>(
    simd: S,
    tf: TransferFunction<f32>,
    v: S::f32s,
) -> S::f32s {
    let zero = S::f32s::splat(simd, 0.0);
    let one = S::f32s::splat(simd, 1.0);
    match tf {
        TransferFunction::Linear => v,
        TransferFunction::Srgb => {
            let sign_bit = v.to_bits() & S::u32s::splat(simd, 0x8000_0000);
            let abs = v.abs();
            let lin = S::f32s::splat(simd, 12.92) * abs;
            let pow = S::f32s::splat(simd, 1.055).mul_add(
                fast_powf_f32(simd, abs, S::f32s::splat(simd, 1.0 / 2.4)),
                S::f32s::splat(simd, -0.055),
            );
            let enc = abs
                .simd_le(S::f32s::splat(simd, 0.003_130_8))
                .select(lin, pow);
            let signed = S::f32s::from_bits(enc.to_bits() | sign_bit);
            v.simd_eq(zero).select(zero, signed)
        }
        TransferFunction::Gamma(gamma) => {
            if gamma <= 0.0 || !gamma.is_finite() {
                v
            } else {
                fast_spow_f32(simd, v, S::f32s::splat(simd, 1.0 / gamma))
            }
        }
        TransferFunction::AdobeRgb => fast_spow_f32(simd, v, S::f32s::splat(simd, 256.0 / 563.0)),
        TransferFunction::ProPhotoRgb => {
            let sign_bit = v.to_bits() & S::u32s::splat(simd, 0x8000_0000);
            let abs = v.abs();
            let lin = S::f32s::splat(simd, 16.0) * abs;
            let pow = fast_powf_f32(simd, abs, S::f32s::splat(simd, 10.0 / 18.0));
            let enc = abs
                .simd_lt(S::f32s::splat(simd, 1.0 / 512.0))
                .select(lin, pow);
            let signed = S::f32s::from_bits(enc.to_bits() | sign_bit);
            v.simd_eq(zero).select(zero, signed)
        }
        TransferFunction::Bt709 => encode_bt_vec_f32(simd, v, 1.099, 0.018),
        TransferFunction::Bt2020 => encode_bt_vec_f32(simd, v, 1.099_296_8, 0.018_053_968),
        TransferFunction::DciP3 => fast_spow_f32(simd, v, S::f32s::splat(simd, 10.0 / 26.0)),
        TransferFunction::Pq => {
            let m1 = S::f32s::splat(simd, 2610.0 / 16_384.0);
            let m2 = S::f32s::splat(simd, (2523.0 * 128.0) / 4096.0);
            let c1 = S::f32s::splat(simd, 3424.0 / 4096.0);
            let c2 = S::f32s::splat(simd, (2413.0 * 32.0) / 4096.0);
            let c3 = S::f32s::splat(simd, (2392.0 * 32.0) / 4096.0);
            let y = v.max(zero);
            let y_m1 = fast_powf_f32(simd, y, m1);
            let ratio = c2.mul_add(y_m1, c1) / c3.mul_add(y_m1, one);
            fast_powf_f32(simd, ratio, m2)
        }
        TransferFunction::Hlg => {
            let a_s = 0.178_832_77_f32;
            let b_s = 1.0 - 4.0 * a_s;
            let c_s = 0.5 - a_s * (4.0 * a_s).ln();
            let e = v.max(zero);
            let low = (S::f32s::splat(simd, 3.0) * e).sqrt();
            let high = S::f32s::splat(simd, a_s).mul_add(
                fast_ln_f32(
                    simd,
                    S::f32s::splat(simd, 12.0).mul_add(e, S::f32s::splat(simd, -b_s)),
                ),
                S::f32s::splat(simd, c_s),
            );
            e.simd_le(S::f32s::splat(simd, 1.0 / 12.0))
                .select(low, high)
        }
        TransferFunction::AcesCct => {
            let a_s = 10.540_237_f32;
            let b_s = 0.072_905_53_f32;
            let lin = S::f32s::splat(simd, a_s).mul_add(v, S::f32s::splat(simd, b_s));
            let logv = (fast_log2_f32(simd, v.max(S::f32s::splat(simd, 1e-10)))
                + S::f32s::splat(simd, 9.72))
                / S::f32s::splat(simd, 17.52);
            v.simd_le(S::f32s::splat(simd, 0.007_812_5))
                .select(lin, logv)
        }
    }
}

#[inline(always)]
fn encode_bt_vec_f32<S: Simd>(simd: S, v: S::f32s, alpha: f32, beta: f32) -> S::f32s {
    let zero = S::f32s::splat(simd, 0.0);
    let sign_bit = v.to_bits() & S::u32s::splat(simd, 0x8000_0000);
    let abs = v.abs();
    let lin = S::f32s::splat(simd, 4.5) * abs;
    let pow = S::f32s::splat(simd, alpha).mul_add(
        fast_powf_f32(simd, abs, S::f32s::splat(simd, 0.45)),
        S::f32s::splat(simd, -(alpha - 1.0)),
    );
    let enc = abs.simd_lt(S::f32s::splat(simd, beta)).select(lin, pow);
    let signed = S::f32s::from_bits(enc.to_bits() | sign_bit);
    v.simd_eq(zero).select(zero, signed)
}

#[inline(always)]
fn apply_transfer_decode_vec_f32<S: Simd>(
    simd: S,
    tf: TransferFunction<f32>,
    v: S::f32s,
) -> S::f32s {
    let zero = S::f32s::splat(simd, 0.0);
    let one = S::f32s::splat(simd, 1.0);
    match tf {
        TransferFunction::Linear => v,
        TransferFunction::Srgb => {
            let sign_bit = v.to_bits() & S::u32s::splat(simd, 0x8000_0000);
            let abs = v.abs();
            let lin = abs / S::f32s::splat(simd, 12.92);
            let base = (abs + S::f32s::splat(simd, 0.055)) / S::f32s::splat(simd, 1.055);
            let pow = fast_powf_f32(simd, base, S::f32s::splat(simd, 2.4));
            let dec = abs.simd_le(S::f32s::splat(simd, 0.040_45)).select(lin, pow);
            let signed = S::f32s::from_bits(dec.to_bits() | sign_bit);
            v.simd_eq(zero).select(zero, signed)
        }
        TransferFunction::Gamma(gamma) => {
            if gamma <= 0.0 || !gamma.is_finite() {
                v
            } else {
                fast_spow_f32(simd, v, S::f32s::splat(simd, gamma))
            }
        }
        TransferFunction::AdobeRgb => fast_spow_f32(simd, v, S::f32s::splat(simd, 563.0 / 256.0)),
        TransferFunction::ProPhotoRgb => {
            let sign_bit = v.to_bits() & S::u32s::splat(simd, 0x8000_0000);
            let abs = v.abs();
            let lin = abs / S::f32s::splat(simd, 16.0);
            let pow = fast_powf_f32(simd, abs, S::f32s::splat(simd, 1.8));
            let dec = abs
                .simd_lt(S::f32s::splat(simd, 16.0 / 512.0))
                .select(lin, pow);
            let signed = S::f32s::from_bits(dec.to_bits() | sign_bit);
            v.simd_eq(zero).select(zero, signed)
        }
        TransferFunction::Bt709 => decode_bt_vec_f32(simd, v, 1.099, 0.018),
        TransferFunction::Bt2020 => decode_bt_vec_f32(simd, v, 1.099_296_8, 0.018_053_968),
        TransferFunction::DciP3 => fast_spow_f32(simd, v, S::f32s::splat(simd, 2.6)),
        TransferFunction::Pq => {
            let m1_inv = S::f32s::splat(simd, 16_384.0 / 2610.0);
            let m2_inv = S::f32s::splat(simd, 4096.0 / (2523.0 * 128.0));
            let c1 = S::f32s::splat(simd, 3424.0 / 4096.0);
            let c2 = S::f32s::splat(simd, (2413.0 * 32.0) / 4096.0);
            let c3 = S::f32s::splat(simd, (2392.0 * 32.0) / 4096.0);
            let vv = v.max(zero);
            let v_inv = fast_powf_f32(simd, vv, m2_inv);
            let num = (v_inv - c1).max(zero);
            let den = (c2 - c3 * v_inv).max(S::f32s::splat(simd, 1.0e-7));
            fast_powf_f32(simd, num / den, m1_inv)
        }
        TransferFunction::Hlg => {
            let a_s = 0.178_832_77_f32;
            let b_s = 1.0 - 4.0 * a_s;
            let c_s = 0.5 - a_s * (4.0 * a_s).ln();
            let ep = v.max(zero);
            let low = (ep * ep) / S::f32s::splat(simd, 3.0);
            let high = (fast_exp_f32(
                simd,
                (ep - S::f32s::splat(simd, c_s)) / S::f32s::splat(simd, a_s),
            ) + S::f32s::splat(simd, b_s))
                / S::f32s::splat(simd, 12.0);
            let _ = one;
            ep.simd_le(S::f32s::splat(simd, 0.5)).select(low, high)
        }
        TransferFunction::AcesCct => {
            let a_s = 10.540_237_f32;
            let b_s = 0.072_905_53_f32;
            let lin = (v - S::f32s::splat(simd, b_s)) / S::f32s::splat(simd, a_s);
            let exp_arg = v.mul_add(S::f32s::splat(simd, 17.52), S::f32s::splat(simd, -9.72));
            let pow = fast_exp2_f32(simd, exp_arg);
            v.simd_le(S::f32s::splat(simd, 0.155_251_14))
                .select(lin, pow)
        }
    }
}

#[inline(always)]
fn decode_bt_vec_f32<S: Simd>(simd: S, v: S::f32s, alpha: f32, beta: f32) -> S::f32s {
    let zero = S::f32s::splat(simd, 0.0);
    let sign_bit = v.to_bits() & S::u32s::splat(simd, 0x8000_0000);
    let abs = v.abs();
    let lin = abs / S::f32s::splat(simd, 4.5);
    let base = (abs + S::f32s::splat(simd, alpha - 1.0)) / S::f32s::splat(simd, alpha);
    let pow = fast_powf_f32(simd, base, S::f32s::splat(simd, 100.0 / 45.0));
    let dec = abs
        .simd_lt(S::f32s::splat(simd, 4.5 * beta))
        .select(lin, pow);
    let signed = S::f32s::from_bits(dec.to_bits() | sign_bit);
    v.simd_eq(zero).select(zero, signed)
}

#[inline(always)]
fn apply_transfer_soa_f32<S: Simd>(
    simd: S,
    tf: TransferFunction<f32>,
    encode: bool,
    r: &mut [f32],
    g: &mut [f32],
    b: &mut [f32],
) {
    if tf.is_linear() {
        return;
    }
    let lanes = S::f32s::LEN;
    for plane in [r, g, b] {
        let mut chunks = plane.chunks_exact_mut(lanes);
        for chunk in &mut chunks {
            let v = S::f32s::from_slice(simd, chunk);
            let out = if encode {
                apply_transfer_encode_vec_f32(simd, tf, v)
            } else {
                apply_transfer_decode_vec_f32(simd, tf, v)
            };
            out.store_slice(chunk);
        }
        for s in chunks.into_remainder() {
            *s = if encode { tf.encode(*s) } else { tf.decode(*s) };
        }
    }
}

#[inline(always)]
fn lab_f_vec<S: Simd>(
    simd: S,
    t: S::f32s,
    e: S::f32s,
    k_div_116: S::f32s,
    c16_div_116: S::f32s,
) -> S::f32s {
    t.simd_gt(e)
        .select(fast_cbrt_f32(simd, t), k_div_116.mul_add(t, c16_div_116))
}

#[inline(always)]
fn lab_inv_f_vec<S: Simd>(
    f: S::f32s,
    e: S::f32s,
    k: S::f32s,
    c16: S::f32s,
    c116: S::f32s,
) -> S::f32s {
    let f3 = f * f * f;
    f3.simd_gt(e).select(f3, (c116 * f - c16) / k)
}

#[inline(always)]
fn apply_xyz_to_lab_soa_f32<S: Simd>(
    simd: S,
    wp: Vec3<f32>,
    r: &mut [f32],
    g: &mut [f32],
    b: &mut [f32],
) {
    let e = S::f32s::splat(simd, 216.0 / 24_389.0);
    let k_div_116 = S::f32s::splat(simd, (24_389.0 / 27.0) / 116.0);
    let c16_div_116 = S::f32s::splat(simd, 16.0 / 116.0);
    let inv_wx = S::f32s::splat(simd, 1.0 / wp[0]);
    let inv_wy = S::f32s::splat(simd, 1.0 / wp[1]);
    let inv_wz = S::f32s::splat(simd, 1.0 / wp[2]);
    let c116 = S::f32s::splat(simd, 116.0);
    let c16 = S::f32s::splat(simd, 16.0);
    let c500 = S::f32s::splat(simd, 500.0);
    let c200 = S::f32s::splat(simd, 200.0);

    let lanes = S::f32s::LEN;
    let mut rc = r.chunks_exact_mut(lanes);
    let mut gc = g.chunks_exact_mut(lanes);
    let mut bc = b.chunks_exact_mut(lanes);
    for ((rs, gs), bs) in (&mut rc).zip(&mut gc).zip(&mut bc) {
        let fx = lab_f_vec(
            simd,
            S::f32s::from_slice(simd, rs) * inv_wx,
            e,
            k_div_116,
            c16_div_116,
        );
        let fy = lab_f_vec(
            simd,
            S::f32s::from_slice(simd, gs) * inv_wy,
            e,
            k_div_116,
            c16_div_116,
        );
        let fz = lab_f_vec(
            simd,
            S::f32s::from_slice(simd, bs) * inv_wz,
            e,
            k_div_116,
            c16_div_116,
        );
        c116.mul_add(fy, -c16).store_slice(rs);
        (c500 * (fx - fy)).store_slice(gs);
        (c200 * (fy - fz)).store_slice(bs);
    }
    for ((rs, gs), bs) in rc
        .into_remainder()
        .iter_mut()
        .zip(gc.into_remainder())
        .zip(bc.into_remainder())
    {
        let out = crate::models::xyz_to_lab([*rs, *gs, *bs], wp);
        *rs = out[0];
        *gs = out[1];
        *bs = out[2];
    }
}

#[inline(always)]
fn apply_lab_to_xyz_soa_f32<S: Simd>(
    simd: S,
    wp: Vec3<f32>,
    r: &mut [f32],
    g: &mut [f32],
    b: &mut [f32],
) {
    let e = S::f32s::splat(simd, 216.0 / 24_389.0);
    let k = S::f32s::splat(simd, 24_389.0 / 27.0);
    let ke = S::f32s::splat(simd, (24_389.0 / 27.0) * (216.0 / 24_389.0));
    let c16 = S::f32s::splat(simd, 16.0);
    let inv_116 = S::f32s::splat(simd, 1.0 / 116.0);
    let inv_500 = S::f32s::splat(simd, 1.0 / 500.0);
    let inv_200 = S::f32s::splat(simd, 1.0 / 200.0);
    let c116 = S::f32s::splat(simd, 116.0);
    let wx = S::f32s::splat(simd, wp[0]);
    let wy = S::f32s::splat(simd, wp[1]);
    let wz = S::f32s::splat(simd, wp[2]);

    let lanes = S::f32s::LEN;
    let mut rc = r.chunks_exact_mut(lanes);
    let mut gc = g.chunks_exact_mut(lanes);
    let mut bc = b.chunks_exact_mut(lanes);
    for ((rs, gs), bs) in (&mut rc).zip(&mut gc).zip(&mut bc) {
        let lv = S::f32s::from_slice(simd, rs);
        let av = S::f32s::from_slice(simd, gs);
        let bv = S::f32s::from_slice(simd, bs);
        let fy = (lv + c16) * inv_116;
        let fx = av.mul_add(inv_500, fy);
        let fz = fy - bv * inv_200;
        let yr = lv.simd_gt(ke).select(fy * fy * fy, lv / k);
        (lab_inv_f_vec::<S>(fx, e, k, c16, c116) * wx).store_slice(rs);
        (yr * wy).store_slice(gs);
        (lab_inv_f_vec::<S>(fz, e, k, c16, c116) * wz).store_slice(bs);
    }
    for ((rs, gs), bs) in rc
        .into_remainder()
        .iter_mut()
        .zip(gc.into_remainder())
        .zip(bc.into_remainder())
    {
        let out = crate::models::lab_to_xyz([*rs, *gs, *bs], wp);
        *rs = out[0];
        *gs = out[1];
        *bs = out[2];
    }
}

const OKLAB_M1_F32: Mat3<f32> = [
    [0.818_933, 0.361_866_74, -0.128_859_71],
    [0.032_984_544, 0.929_311_9, 0.036_145_64],
    [0.048_200_3, 0.264_366_27, 0.633_851_7],
];

const OKLAB_M2_F32: Mat3<f32> = [
    [0.210_454_26, 0.793_617_8, -0.004_072_047],
    [1.977_998_5, -2.428_592_2, 0.450_593_7],
    [0.025_904_037, 0.782_771_8, -0.808_675_77],
];

#[inline(always)]
fn apply_xyz_to_oklab_soa_f32<S: Simd>(simd: S, r: &mut [f32], g: &mut [f32], b: &mut [f32]) {
    apply_matrix_soa_f32(simd, &OKLAB_M1_F32, r, g, b);
    let lanes = S::f32s::LEN;
    for plane in [&mut *r, &mut *g, &mut *b] {
        let mut chunks = plane.chunks_exact_mut(lanes);
        for chunk in &mut chunks {
            fast_cbrt_f32(simd, S::f32s::from_slice(simd, chunk)).store_slice(chunk);
        }
        for s in chunks.into_remainder() {
            *s = s.cbrt();
        }
    }
    apply_matrix_soa_f32(simd, &OKLAB_M2_F32, r, g, b);
}

#[inline(always)]
fn apply_oklab_to_xyz_soa_f32<S: Simd>(simd: S, r: &mut [f32], g: &mut [f32], b: &mut [f32]) {
    let m2_inv = mat3_inv(&OKLAB_M2_F32).expect("OKLAB_M2 is invertible");
    let m1_inv = mat3_inv(&OKLAB_M1_F32).expect("OKLAB_M1 is invertible");
    apply_matrix_soa_f32(simd, &m2_inv, r, g, b);
    let lanes = S::f32s::LEN;
    for plane in [&mut *r, &mut *g, &mut *b] {
        let mut chunks = plane.chunks_exact_mut(lanes);
        for chunk in &mut chunks {
            let v = S::f32s::from_slice(simd, chunk);
            (v * v * v).store_slice(chunk);
        }
        for s in chunks.into_remainder() {
            *s = *s * *s * *s;
        }
    }
    apply_matrix_soa_f32(simd, &m1_inv, r, g, b);
}

pub(crate) fn apply_matrix_slice_f32(m: &Mat3<f32>, samples: &mut [f32]) {
    dispatch!(Level::new(), simd => {
        let mut r = [0.0_f32; BLOCK_PIXELS];
        let mut g = [0.0_f32; BLOCK_PIXELS];
        let mut b = [0.0_f32; BLOCK_PIXELS];
        for block in samples.chunks_mut(BLOCK_PIXELS * 3) {
            let n = block.len() / 3;
            deinterleave_f32(block, &mut r[..n], &mut g[..n], &mut b[..n]);
            apply_matrix_soa_f32(simd, m, &mut r[..n], &mut g[..n], &mut b[..n]);
            interleave_f32(&r[..n], &g[..n], &b[..n], block);
        }
    });
}

pub(crate) fn apply_matrix_slice_f64(m: &Mat3<f64>, samples: &mut [f64]) {
    dispatch!(Level::new(), simd => {
        let mut r = [0.0_f64; BLOCK_PIXELS];
        let mut g = [0.0_f64; BLOCK_PIXELS];
        let mut b = [0.0_f64; BLOCK_PIXELS];
        for block in samples.chunks_mut(BLOCK_PIXELS * 3) {
            let n = block.len() / 3;
            deinterleave_f64(block, &mut r[..n], &mut g[..n], &mut b[..n]);
            apply_matrix_soa_f64(simd, m, &mut r[..n], &mut g[..n], &mut b[..n]);
            interleave_f64(&r[..n], &g[..n], &b[..n], block);
        }
    });
}

#[inline(always)]
fn apply_transfer_slice_f32<S: Simd>(
    simd: S,
    tf: TransferFunction<f32>,
    encode: bool,
    slice: &mut [f32],
) {
    if tf.is_linear() {
        return;
    }
    let lanes = S::f32s::LEN;
    let mut chunks = slice.chunks_exact_mut(lanes);
    for chunk in &mut chunks {
        let v = S::f32s::from_slice(simd, chunk);
        let out = if encode {
            apply_transfer_encode_vec_f32(simd, tf, v)
        } else {
            apply_transfer_decode_vec_f32(simd, tf, v)
        };
        out.store_slice(chunk);
    }
    for s in chunks.into_remainder() {
        *s = if encode { tf.encode(*s) } else { tf.decode(*s) };
    }
}

pub(crate) fn execute_stages_chunk_f32(stages: &[CompiledStage<f32>], chunk: &mut [f32]) {
    if let [CompiledStage::TransferEncode(tf)] = stages {
        let tf = *tf;
        dispatch!(Level::new(), simd => apply_transfer_slice_f32(simd, tf, true, chunk));
        return;
    }
    if let [CompiledStage::TransferDecode(tf)] = stages {
        let tf = *tf;
        dispatch!(Level::new(), simd => apply_transfer_slice_f32(simd, tf, false, chunk));
        return;
    }
    dispatch!(Level::new(), simd => {
        let mut r = [0.0_f32; BLOCK_PIXELS];
        let mut g = [0.0_f32; BLOCK_PIXELS];
        let mut b = [0.0_f32; BLOCK_PIXELS];
        for block in chunk.chunks_mut(BLOCK_PIXELS * 3) {
            let n = block.len() / 3;
            deinterleave_f32(block, &mut r[..n], &mut g[..n], &mut b[..n]);
            for stage in stages {
                match stage {
                    CompiledStage::Matrix(m) => {
                        apply_matrix_soa_f32(simd, m, &mut r[..n], &mut g[..n], &mut b[..n]);
                    }
                    CompiledStage::TransferEncode(tf) => {
                        apply_transfer_soa_f32(simd, *tf, true, &mut r[..n], &mut g[..n], &mut b[..n]);
                    }
                    CompiledStage::TransferDecode(tf) => {
                        apply_transfer_soa_f32(simd, *tf, false, &mut r[..n], &mut g[..n], &mut b[..n]);
                    }
                    CompiledStage::XyzToLab(wp) => {
                        apply_xyz_to_lab_soa_f32(simd, *wp, &mut r[..n], &mut g[..n], &mut b[..n]);
                    }
                    CompiledStage::LabToXyz(wp) => {
                        apply_lab_to_xyz_soa_f32(simd, *wp, &mut r[..n], &mut g[..n], &mut b[..n]);
                    }
                    CompiledStage::XyzToOklab => {
                        apply_xyz_to_oklab_soa_f32(simd, &mut r[..n], &mut g[..n], &mut b[..n]);
                    }
                    CompiledStage::OklabToXyz => {
                        apply_oklab_to_xyz_soa_f32(simd, &mut r[..n], &mut g[..n], &mut b[..n]);
                    }
                    CompiledStage::Fn(f) => {
                        for i in 0..n {
                            let out = f([r[i], g[i], b[i]]);
                            r[i] = out[0];
                            g[i] = out[1];
                            b[i] = out[2];
                        }
                    }
                }
            }
            interleave_f32(&r[..n], &g[..n], &b[..n], block);
        }
    });
}

pub(crate) fn execute_stages_chunk_f64(stages: &[CompiledStage<f64>], chunk: &mut [f64]) {
    dispatch!(Level::new(), simd => {
        let mut r = [0.0_f64; BLOCK_PIXELS];
        let mut g = [0.0_f64; BLOCK_PIXELS];
        let mut b = [0.0_f64; BLOCK_PIXELS];
        for block in chunk.chunks_mut(BLOCK_PIXELS * 3) {
            let n = block.len() / 3;
            deinterleave_f64(block, &mut r[..n], &mut g[..n], &mut b[..n]);
            for stage in stages {
                match stage {
                    CompiledStage::Matrix(m) => {
                        apply_matrix_soa_f64(simd, m, &mut r[..n], &mut g[..n], &mut b[..n]);
                    }
                    CompiledStage::TransferEncode(tf) => {
                        for i in 0..n {
                            r[i] = tf.encode(r[i]);
                            g[i] = tf.encode(g[i]);
                            b[i] = tf.encode(b[i]);
                        }
                    }
                    CompiledStage::TransferDecode(tf) => {
                        for i in 0..n {
                            r[i] = tf.decode(r[i]);
                            g[i] = tf.decode(g[i]);
                            b[i] = tf.decode(b[i]);
                        }
                    }
                    CompiledStage::XyzToLab(wp) => {
                        for i in 0..n {
                            let out = crate::models::xyz_to_lab([r[i], g[i], b[i]], *wp);
                            r[i] = out[0];
                            g[i] = out[1];
                            b[i] = out[2];
                        }
                    }
                    CompiledStage::LabToXyz(wp) => {
                        for i in 0..n {
                            let out = crate::models::lab_to_xyz([r[i], g[i], b[i]], *wp);
                            r[i] = out[0];
                            g[i] = out[1];
                            b[i] = out[2];
                        }
                    }
                    CompiledStage::XyzToOklab => {
                        for i in 0..n {
                            let out = crate::models::xyz_to_oklab([r[i], g[i], b[i]]);
                            r[i] = out[0];
                            g[i] = out[1];
                            b[i] = out[2];
                        }
                    }
                    CompiledStage::OklabToXyz => {
                        for i in 0..n {
                            let out = crate::models::oklab_to_xyz([r[i], g[i], b[i]]);
                            r[i] = out[0];
                            g[i] = out[1];
                            b[i] = out[2];
                        }
                    }
                    CompiledStage::Fn(f) => {
                        for i in 0..n {
                            let out = f([r[i], g[i], b[i]]);
                            r[i] = out[0];
                            g[i] = out[1];
                            b[i] = out[2];
                        }
                    }
                }
            }
            interleave_f64(&r[..n], &g[..n], &b[..n], block);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ColourNode, Illuminant, plan, plan_as};

    #[test]
    fn fast_math_f32_matches_std_within_tolerance() {
        dispatch!(Level::new(), simd => {
            let mut xs = Vec::new();
            for i in -30..=30 {
                xs.push((i as f32) * 0.05);
            }
            for e in -12..=12 {
                xs.push(2.0_f32.powi(e));
                xs.push(1.37_f32 * 2.0_f32.powi(e));
            }

            for chunk in xs.as_chunks::<4>().0 {
                // test via scalar-length slices in native lanes using splat/store
                for &x in chunk {
                    if x > 0.0 {
                        let l2 = fast_log2_f32(simd, s_splat(simd, x))[0];
                        assert!((l2 - x.log2()).abs() < 2e-6, "log2({x}): {l2} vs {}", x.log2());
                    }
                    let e2 = fast_exp2_f32(simd, s_splat(simd, x))[0];
                    let exp_ref = x.clamp(-126.0, 127.0).exp2();
                    let rel = (e2 - exp_ref).abs() / exp_ref.abs().max(1e-30);
                    assert!(rel < 2e-6, "exp2({x}): {e2} vs {exp_ref}");

                    let c = fast_cbrt_f32(simd, s_splat(simd, x))[0];
                    let c_ref = x.cbrt();
                    assert!((c - c_ref).abs() <= 1e-6 * c_ref.abs().max(1.0), "cbrt({x}): {c} vs {c_ref}");
                }
            }
        });
    }

    #[inline(always)]
    fn s_splat<S: Simd>(simd: S, x: f32) -> S::f32s { S::f32s::splat(simd, x) }

    #[test]
    fn all_transfer_functions_simd_match_scalar() {
        let tfs = [
            TransferFunction::<f32>::Linear,
            TransferFunction::Srgb,
            TransferFunction::Gamma(2.2),
            TransferFunction::AdobeRgb,
            TransferFunction::ProPhotoRgb,
            TransferFunction::Bt709,
            TransferFunction::Bt2020,
            TransferFunction::DciP3,
            TransferFunction::Pq,
            TransferFunction::Hlg,
            TransferFunction::AcesCct,
        ];
        let vals: Vec<f32> = (-20..=80).map(|i| (i as f32) * 0.025).collect();
        for tf in tfs {
            for &len in &[0_usize, 1, 3, 7, 8, 9, 15, 16, 17, 63, 64, 65, 257] {
                let mut r: Vec<f32> = (0..len).map(|i| vals[i % vals.len()]).collect();
                let mut g = r.clone();
                let mut b = r.clone();
                let expected_enc: Vec<f32> = r.iter().map(|&v| tf.encode(v)).collect();
                dispatch!(Level::new(), simd => {
                    apply_transfer_soa_f32(simd, tf, true, &mut r, &mut g, &mut b);
                });
                for (i, (&actual, &exp)) in r.iter().zip(&expected_enc).enumerate() {
                    if exp.is_finite() {
                        let tol = if matches!(tf, TransferFunction::Pq | TransferFunction::Hlg) {
                            1e-5
                        } else {
                            3e-6
                        };
                        assert!(
                            (actual - exp).abs() < tol * exp.abs().max(1.0),
                            "{tf} encode len={len} i={i}: {actual} vs {exp}"
                        );
                    }
                }

                let mut dr = r.clone();
                let mut dg = g.clone();
                let mut db = b.clone();
                let expected_dec: Vec<f32> = dr.iter().map(|&v| tf.decode(v)).collect();
                dispatch!(Level::new(), simd => {
                    apply_transfer_soa_f32(simd, tf, false, &mut dr, &mut dg, &mut db);
                });
                for (i, (&actual, &exp)) in dr.iter().zip(&expected_dec).enumerate() {
                    if exp.is_finite() {
                        assert!(
                            (actual - exp).abs() < 1e-5 * exp.abs().max(1.0),
                            "{tf} decode len={len} i={i}: {actual} vs {exp}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn convert_slice_matches_scalar_convert_across_lengths_and_routes() {
        let routes_f32 = [
            (ColourNode::<f32>::prophoto_rgb(), ColourNode::<f32>::srgb()),
            (ColourNode::srgb(), ColourNode::oklab()),
            (ColourNode::oklab(), ColourNode::srgb()),
            (
                ColourNode::CieXyz(Illuminant::D65),
                ColourNode::CieLab(Illuminant::D65),
            ),
            (
                ColourNode::CieLab(Illuminant::D65),
                ColourNode::CieXyz(Illuminant::D65),
            ),
            (ColourNode::acescg(), ColourNode::display_p3()),
        ];
        let routes_f64 = [
            (ColourNode::<f64>::prophoto_rgb(), ColourNode::<f64>::srgb()),
            (ColourNode::srgb(), ColourNode::oklab()),
            (ColourNode::oklab(), ColourNode::srgb()),
            (
                ColourNode::CieXyz(Illuminant::D65),
                ColourNode::CieLab(Illuminant::D65),
            ),
            (
                ColourNode::CieLab(Illuminant::D65),
                ColourNode::CieXyz(Illuminant::D65),
            ),
            (ColourNode::acescg(), ColourNode::display_p3()),
        ];

        for ((src32, dst32), (src64, dst64)) in routes_f32.into_iter().zip(routes_f64) {
            let p32 = plan_as::<f32>(&src32, &dst32).unwrap();
            let p64 = plan(&src64, &dst64).unwrap();
            for &px_len in &[0_usize, 1, 2, 7, 8, 9, 17, 255, 256, 257, 1024] {
                let input32: Vec<f32> = (0..px_len * 3)
                    .map(|i| 0.05 + ((i * 37) % 900) as f32 / 1000.0)
                    .collect();
                let mut simd32 = input32.clone();
                p32.convert_slice(&mut simd32).unwrap();
                for (i, px) in input32.as_chunks::<3>().0.iter().enumerate() {
                    let ref32 = p32.convert(*px);
                    for c in 0..3 {
                        assert!(
                            (simd32[i * 3 + c] - ref32[c]).abs() < 1e-4,
                            "f32 {src32}->{dst32} len={px_len} px={i} ch={c}: {} vs {}",
                            simd32[i * 3 + c],
                            ref32[c]
                        );
                    }
                }

                let mut simd_f64_on_f32 = input32.clone();
                p64.convert_slice_f32(&mut simd_f64_on_f32).unwrap();
                for (i, px) in input32.as_chunks::<3>().0.iter().enumerate() {
                    let ref32 = p64.convert_f32(*px);
                    for c in 0..3 {
                        assert!(
                            (simd_f64_on_f32[i * 3 + c] - ref32[c]).abs() < 2e-4,
                            "f64_on_f32 {src64}->{dst64} len={px_len} px={i} ch={c}: {} vs {}",
                            simd_f64_on_f32[i * 3 + c],
                            ref32[c]
                        );
                    }
                }

                let input64: Vec<f64> = input32.iter().map(|&v| f64::from(v)).collect();
                let mut simd64 = input64.clone();
                p64.convert_slice(&mut simd64).unwrap();
                for (i, px) in input64.as_chunks::<3>().0.iter().enumerate() {
                    let ref64 = p64.convert(*px);
                    for c in 0..3 {
                        assert!(
                            (simd64[i * 3 + c] - ref64[c]).abs() < 1e-12,
                            "f64 {src64}->{dst64} len={px_len} px={i} ch={c}"
                        );
                    }
                }
            }
        }
    }
}
