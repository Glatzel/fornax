use fearless_simd::{
    Bytes, Level, Select, Simd, SimdBase, SimdCvtTruncate, SimdFloat, SimdInt, SimdNarrow, dispatch,
};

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
fn clamp_01_f32<S: Simd>(simd: S, v: S::f32s) -> S::f32s {
    let zero = S::f32s::splat(simd, 0.0);
    let one = S::f32s::splat(simd, 1.0);
    v.simd_ge(zero).select(v, zero).min(one)
}

#[inline(always)]
fn clamp_01_f64<S: Simd>(simd: S, v: S::f64s) -> S::f64s {
    let zero = S::f64s::splat(simd, 0.0);
    let one = S::f64s::splat(simd, 1.0);
    v.simd_ge(zero).select(v, zero).min(one)
}

pub(crate) fn encode_srgb_f32(samples: &mut [f32]) {
    dispatch!(Level::new(), simd => encode_srgb_simd(simd, samples));
}

#[inline(always)]
fn encode_srgb_simd<S: Simd>(simd: S, samples: &mut [f32]) {
    let thresh = S::f32s::splat(simd, 0.003_130_8);
    let slope = S::f32s::splat(simd, 12.92);
    let alpha = S::f32s::splat(simd, 1.055);
    let offset = S::f32s::splat(simd, -0.055);
    let inv_gamma = S::f32s::splat(simd, 1.0 / 2.4);

    let lanes = S::f32s::LEN;
    let mut chunks = samples.chunks_exact_mut(lanes);
    for chunk in &mut chunks {
        let c = clamp_01_f32(simd, S::f32s::from_slice(simd, chunk));
        let lin = c * slope;
        let pow = alpha.mul_add(fast_powf_f32(simd, c, inv_gamma), offset);
        c.simd_le(thresh).select(lin, pow).store_slice(chunk);
    }
    for s in chunks.into_remainder() {
        let c = s.clamp(0.0, 1.0);
        *s = if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
    }
}

pub(crate) fn encode_rec709_f32(samples: &mut [f32]) {
    dispatch!(Level::new(), simd => encode_rec709_simd(simd, samples));
}

#[inline(always)]
fn encode_rec709_simd<S: Simd>(simd: S, samples: &mut [f32]) {
    let thresh = S::f32s::splat(simd, 0.018);
    let slope = S::f32s::splat(simd, 4.5);
    let alpha = S::f32s::splat(simd, 1.099);
    let offset = S::f32s::splat(simd, -0.099);
    let gamma = S::f32s::splat(simd, 0.45);

    let lanes = S::f32s::LEN;
    let mut chunks = samples.chunks_exact_mut(lanes);
    for chunk in &mut chunks {
        let c = clamp_01_f32(simd, S::f32s::from_slice(simd, chunk));
        let lin = c * slope;
        let pow = alpha.mul_add(fast_powf_f32(simd, c, gamma), offset);
        c.simd_lt(thresh).select(lin, pow).store_slice(chunk);
    }
    for s in chunks.into_remainder() {
        let c = s.clamp(0.0, 1.0);
        *s = if c < 0.018 {
            c * 4.5
        } else {
            1.099 * c.powf(0.45) - 0.099
        };
    }
}

pub(crate) fn encode_gamma_f32(samples: &mut [f32], gamma: f32) {
    if gamma <= 0.0 || !gamma.is_finite() {
        return;
    }
    dispatch!(Level::new(), simd => encode_gamma_simd(simd, samples, gamma));
}

#[inline(always)]
fn encode_gamma_simd<S: Simd>(simd: S, samples: &mut [f32], gamma: f32) {
    let inv = S::f32s::splat(simd, (1.0 / f64::from(gamma)) as f32);
    let lanes = S::f32s::LEN;
    let mut chunks = samples.chunks_exact_mut(lanes);
    for chunk in &mut chunks {
        let c = clamp_01_f32(simd, S::f32s::from_slice(simd, chunk));
        fast_powf_f32(simd, c, inv).store_slice(chunk);
    }
    let inv_s = (1.0 / f64::from(gamma)) as f32;
    for s in chunks.into_remainder() {
        *s = s.clamp(0.0, 1.0).powf(inv_s);
    }
}

pub(crate) fn quantize_f32_to_u8(src: &[f32], dst: &mut [u8]) {
    debug_assert_eq!(src.len(), dst.len());
    dispatch!(Level::new(), simd => quantize_f32_to_u8_simd(simd, src, dst));
}

#[inline(always)]
fn quantize_f32_to_u8_simd<S: Simd>(simd: S, src: &[f32], dst: &mut [u8]) {
    let scale = S::f32s::splat(simd, 255.0);
    let half = S::f32s::splat(simd, 0.5);
    let lanes = S::f32s::LEN;
    let mut s_chunks = src.chunks_exact(lanes * 4);
    let mut d_chunks = dst.chunks_exact_mut(lanes * 4);

    for (sc, dc) in (&mut s_chunks).zip(&mut d_chunks) {
        let c0 = clamp_01_f32(simd, S::f32s::from_slice(simd, &sc[..lanes]));
        let c1 = clamp_01_f32(simd, S::f32s::from_slice(simd, &sc[lanes..lanes * 2]));
        let c2 = clamp_01_f32(simd, S::f32s::from_slice(simd, &sc[lanes * 2..lanes * 3]));
        let c3 = clamp_01_f32(simd, S::f32s::from_slice(simd, &sc[lanes * 3..]));

        let q0 = S::u32s::truncate_from(c0.mul_add(scale, half).floor());
        let q1 = S::u32s::truncate_from(c1.mul_add(scale, half).floor());
        let q2 = S::u32s::truncate_from(c2.mul_add(scale, half).floor());
        let q3 = S::u32s::truncate_from(c3.mul_add(scale, half).floor());

        let u16_lo = q0.relaxed_narrow(q1);
        let u16_hi = q2.relaxed_narrow(q3);
        let u8_v = u16_lo.relaxed_narrow(u16_hi);
        u8_v.store_slice(dc);
    }

    for (d, &s) in d_chunks
        .into_remainder()
        .iter_mut()
        .zip(s_chunks.remainder())
    {
        *d = (s.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

pub(crate) fn quantize_f32_to_u16(src: &[f32], dst: &mut [u16]) {
    debug_assert_eq!(src.len(), dst.len());
    dispatch!(Level::new(), simd => quantize_f32_to_u16_simd(simd, src, dst));
}

#[inline(always)]
fn quantize_f32_to_u16_simd<S: Simd>(simd: S, src: &[f32], dst: &mut [u16]) {
    let scale = S::f32s::splat(simd, 65535.0);
    let half = S::f32s::splat(simd, 0.5);
    let lanes = S::f32s::LEN;
    let mut s_chunks = src.chunks_exact(lanes * 2);
    let mut d_chunks = dst.chunks_exact_mut(lanes * 2);

    for (sc, dc) in (&mut s_chunks).zip(&mut d_chunks) {
        let c0 = clamp_01_f32(simd, S::f32s::from_slice(simd, &sc[..lanes]));
        let c1 = clamp_01_f32(simd, S::f32s::from_slice(simd, &sc[lanes..]));

        let q0 = S::u32s::truncate_from(c0.mul_add(scale, half).floor());
        let q1 = S::u32s::truncate_from(c1.mul_add(scale, half).floor());
        q0.relaxed_narrow(q1).store_slice(dc);
    }

    for (d, &s) in d_chunks
        .into_remainder()
        .iter_mut()
        .zip(s_chunks.remainder())
    {
        *d = (s.clamp(0.0, 1.0) * 65535.0).round() as u16;
    }
}

pub(crate) fn quantize_f64_to_u8(src: &[f64], dst: &mut [u8]) {
    debug_assert_eq!(src.len(), dst.len());
    dispatch!(Level::new(), simd => quantize_f64_to_u8_simd(simd, src, dst));
}

#[inline(always)]
fn quantize_f64_to_u8_simd<S: Simd>(simd: S, src: &[f64], dst: &mut [u8]) {
    let scale = S::f64s::splat(simd, 255.0);
    let half = S::f64s::splat(simd, 0.5);
    let lanes = S::f64s::LEN;
    let mut s_chunks = src.chunks_exact(lanes * 8);
    let mut d_chunks = dst.chunks_exact_mut(lanes * 8);

    for (sc, dc) in (&mut s_chunks).zip(&mut d_chunks) {
        let mut q32 = [S::u32s::splat(simd, 0); 4];
        for (i, pair) in sc.chunks_exact(lanes * 2).enumerate() {
            let c0 = clamp_01_f64(simd, S::f64s::from_slice(simd, &pair[..lanes]));
            let c1 = clamp_01_f64(simd, S::f64s::from_slice(simd, &pair[lanes..]));
            let u0 = S::u64s::truncate_from(c0.mul_add(scale, half).floor());
            let u1 = S::u64s::truncate_from(c1.mul_add(scale, half).floor());
            q32[i] = u0.relaxed_narrow(u1);
        }
        let u16_lo = q32[0].relaxed_narrow(q32[1]);
        let u16_hi = q32[2].relaxed_narrow(q32[3]);
        u16_lo.relaxed_narrow(u16_hi).store_slice(dc);
    }

    for (d, &s) in d_chunks
        .into_remainder()
        .iter_mut()
        .zip(s_chunks.remainder())
    {
        *d = (s.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

pub(crate) fn quantize_f64_to_u16(src: &[f64], dst: &mut [u16]) {
    debug_assert_eq!(src.len(), dst.len());
    dispatch!(Level::new(), simd => quantize_f64_to_u16_simd(simd, src, dst));
}

#[inline(always)]
fn quantize_f64_to_u16_simd<S: Simd>(simd: S, src: &[f64], dst: &mut [u16]) {
    let scale = S::f64s::splat(simd, 65535.0);
    let half = S::f64s::splat(simd, 0.5);
    let lanes = S::f64s::LEN;
    let mut s_chunks = src.chunks_exact(lanes * 4);
    let mut d_chunks = dst.chunks_exact_mut(lanes * 4);

    for (sc, dc) in (&mut s_chunks).zip(&mut d_chunks) {
        let c0 = clamp_01_f64(simd, S::f64s::from_slice(simd, &sc[..lanes]));
        let c1 = clamp_01_f64(simd, S::f64s::from_slice(simd, &sc[lanes..lanes * 2]));
        let c2 = clamp_01_f64(simd, S::f64s::from_slice(simd, &sc[lanes * 2..lanes * 3]));
        let c3 = clamp_01_f64(simd, S::f64s::from_slice(simd, &sc[lanes * 3..]));

        let u0 = S::u64s::truncate_from(c0.mul_add(scale, half).floor());
        let u1 = S::u64s::truncate_from(c1.mul_add(scale, half).floor());
        let u2 = S::u64s::truncate_from(c2.mul_add(scale, half).floor());
        let u3 = S::u64s::truncate_from(c3.mul_add(scale, half).floor());

        let q0 = u0.relaxed_narrow(u1);
        let q1 = u2.relaxed_narrow(u3);
        q0.relaxed_narrow(q1).store_slice(dc);
    }

    for (d, &s) in d_chunks
        .into_remainder()
        .iter_mut()
        .zip(s_chunks.remainder())
    {
        *d = (s.clamp(0.0, 1.0) * 65535.0).round() as u16;
    }
}

#[cfg(test)]
mod tests {
    use crate::transfer::{TransferFunction, quantize_slice_u8, quantize_slice_u16};

    #[test]
    fn simd_quantize_matches_scalar_on_edges_and_lengths() {
        let edges = [
            -1.0_f32,
            -0.0,
            0.0,
            0.5 / 255.0,
            0.5 / 65535.0,
            0.003_130_8,
            0.018,
            0.5,
            1.0,
            1.5,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        for &len in &[
            0_usize, 1, 2, 3, 7, 8, 9, 15, 16, 17, 31, 32, 33, 64, 65, 257,
        ] {
            let src32: Vec<f32> = (0..len).map(|i| edges[i % edges.len()]).collect();
            let mut u8_out = vec![0_u8; len];
            let mut u16_out = vec![0_u16; len];
            quantize_slice_u8(&src32, &mut u8_out);
            quantize_slice_u16(&src32, &mut u16_out);
            for (i, &s) in src32.iter().enumerate() {
                let exp8 = if s.is_nan() {
                    0
                } else {
                    (s.clamp(0.0, 1.0) * 255.0).round() as u8
                };
                let exp16 = if s.is_nan() {
                    0
                } else {
                    (s.clamp(0.0, 1.0) * 65535.0).round() as u16
                };
                assert_eq!(u8_out[i], exp8, "u8 f32 len={len} i={i} s={s}");
                assert_eq!(u16_out[i], exp16, "u16 f32 len={len} i={i} s={s}");
            }

            let src64: Vec<f64> = src32.iter().map(|&v| f64::from(v)).collect();
            quantize_slice_u8(&src64, &mut u8_out);
            quantize_slice_u16(&src64, &mut u16_out);
            for (i, &s) in src64.iter().enumerate() {
                let exp8 = if s.is_nan() {
                    0
                } else {
                    (s.clamp(0.0, 1.0) * 255.0).round() as u8
                };
                let exp16 = if s.is_nan() {
                    0
                } else {
                    (s.clamp(0.0, 1.0) * 65535.0).round() as u16
                };
                assert_eq!(u8_out[i], exp8, "u8 f64 len={len} i={i} s={s}");
                assert_eq!(u16_out[i], exp16, "u16 f64 len={len} i={i} s={s}");
            }
        }
    }

    #[test]
    fn simd_transfer_encode_matches_scalar_across_lengths() {
        for tf in [
            TransferFunction::Srgb,
            TransferFunction::Rec709,
            TransferFunction::Gamma(2.2),
        ] {
            for &len in &[0_usize, 1, 7, 8, 9, 15, 16, 17, 65, 257] {
                let mut buf: Vec<f32> = (0..len).map(|i| (i as f32) / 256.0 - 0.05).collect();
                let exp: Vec<f32> = buf.iter().map(|&v| tf.encode_sample(v)).collect();
                tf.encode_slice(&mut buf);
                for (i, (&a, &e)) in buf.iter().zip(&exp).enumerate() {
                    assert!((a - e).abs() < 2e-6, "{tf} len={len} i={i}: {a} vs {e}");
                }
            }
        }
    }
}
