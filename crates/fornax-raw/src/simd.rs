//! Portable SIMD kernels for `fornax-raw` using `fearless_simd`.
//!
//! Every generic `<S: Simd>` helper is marked `#[inline(always)]` so it
//! inherits the active `#[target_feature]` inside `dispatch!`.

use std::any::TypeId;

use fearless_simd::{
    Bytes, Level, Select, Simd, SimdBase, SimdCvtTruncate, SimdFloat, SimdInt, SimdNarrow,
    SimdWiden, dispatch,
};

/// Casts `&[A]` to `&[B]` if `A` and `B` are the same concrete type.
#[inline(always)]
pub(crate) fn try_cast_slice<A: 'static, B: 'static>(s: &[A]) -> Option<&[B]> {
    if TypeId::of::<A>() == TypeId::of::<B>() {
        // SAFETY: `TypeId::of::<A>() == TypeId::of::<B>()` guarantees `A` and
        // `B` have identical type, size, alignment, and validity invariants.
        Some(unsafe { std::slice::from_raw_parts(s.as_ptr().cast::<B>(), s.len()) })
    } else {
        None
    }
}

/// Casts `&mut [A]` to `&mut [B]` if `A` and `B` are the same concrete type.
#[inline(always)]
pub(crate) fn try_cast_slice_mut<A: 'static, B: 'static>(s: &mut [A]) -> Option<&mut [B]> {
    if TypeId::of::<A>() == TypeId::of::<B>() {
        // SAFETY: `TypeId::of::<A>() == TypeId::of::<B>()` guarantees `A` and
        // `B` have identical type, size, alignment, and validity invariants.
        Some(unsafe { std::slice::from_raw_parts_mut(s.as_mut_ptr().cast::<B>(), s.len()) })
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Preprocessor: in-place row normalization
// ---------------------------------------------------------------------------

#[inline(always)]
fn build_periodic2_f32<S: Simd>(simd: S, b: [f32; 2], inv: [f32; 2]) -> (S::f32s, S::f32s) {
    let n = S::f32s::LEN;
    let mut b_buf = [0.0_f32; 16];
    let mut k_buf = [0.0_f32; 16];
    for i in 0..n {
        b_buf[i] = b[i & 1];
        k_buf[i] = inv[i & 1];
    }
    (
        S::f32s::from_slice(simd, &b_buf[..n]),
        S::f32s::from_slice(simd, &k_buf[..n]),
    )
}

#[inline(always)]
fn build_periodic2_f64<S: Simd>(simd: S, b: [f64; 2], inv: [f64; 2]) -> (S::f64s, S::f64s) {
    let n = S::f64s::LEN;
    let mut b_buf = [0.0_f64; 8];
    let mut k_buf = [0.0_f64; 8];
    for i in 0..n {
        b_buf[i] = b[i & 1];
        k_buf[i] = inv[i & 1];
    }
    (
        S::f64s::from_slice(simd, &b_buf[..n]),
        S::f64s::from_slice(simd, &k_buf[..n]),
    )
}

#[inline(always)]
fn normalize_row_periodic2_f32_impl<S: Simd>(simd: S, row: &mut [f32], b: [f32; 2], inv: [f32; 2]) {
    let n = S::f32s::LEN;
    let (vb, vk) = build_periodic2_f32(simd, b, inv);
    let mut chunks = row.chunks_exact_mut(n);
    for chunk in &mut chunks {
        let p = S::f32s::from_slice(simd, chunk);
        ((p - vb) * vk).store_slice(chunk);
    }
    let rem = chunks.into_remainder();
    for (i, p) in rem.iter_mut().enumerate() {
        *p = (*p - b[i & 1]) * inv[i & 1];
    }
}

#[inline(always)]
fn normalize_row_periodic2_f64_impl<S: Simd>(simd: S, row: &mut [f64], b: [f64; 2], inv: [f64; 2]) {
    let n = S::f64s::LEN;
    let (vb, vk) = build_periodic2_f64(simd, b, inv);
    let mut chunks = row.chunks_exact_mut(n);
    for chunk in &mut chunks {
        let p = S::f64s::from_slice(simd, chunk);
        ((p - vb) * vk).store_slice(chunk);
    }
    let rem = chunks.into_remainder();
    for (i, p) in rem.iter_mut().enumerate() {
        *p = (*p - b[i & 1]) * inv[i & 1];
    }
}

pub(crate) fn normalize_row_periodic2_f32(row: &mut [f32], b: [f32; 2], inv: [f32; 2]) {
    dispatch!(Level::new(), simd => normalize_row_periodic2_f32_impl(simd, row, b, inv));
}

pub(crate) fn normalize_row_periodic2_f64(row: &mut [f64], b: [f64; 2], inv: [f64; 2]) {
    dispatch!(Level::new(), simd => normalize_row_periodic2_f64_impl(simd, row, b, inv));
}

#[inline(always)]
fn normalize_row_tables_f32_impl<S: Simd>(simd: S, row: &mut [f32], blk: &[f32], inv: &[f32]) {
    let n = S::f32s::LEN;
    let len = row.len().min(blk.len()).min(inv.len());
    let mut i = 0;
    while i + n <= len {
        let p = S::f32s::from_slice(simd, &row[i..i + n]);
        let b = S::f32s::from_slice(simd, &blk[i..i + n]);
        let k = S::f32s::from_slice(simd, &inv[i..i + n]);
        ((p - b) * k).store_slice(&mut row[i..i + n]);
        i += n;
    }
    while i < len {
        row[i] = (row[i] - blk[i]) * inv[i];
        i += 1;
    }
}

#[inline(always)]
fn normalize_row_tables_f64_impl<S: Simd>(simd: S, row: &mut [f64], blk: &[f64], inv: &[f64]) {
    let n = S::f64s::LEN;
    let len = row.len().min(blk.len()).min(inv.len());
    let mut i = 0;
    while i + n <= len {
        let p = S::f64s::from_slice(simd, &row[i..i + n]);
        let b = S::f64s::from_slice(simd, &blk[i..i + n]);
        let k = S::f64s::from_slice(simd, &inv[i..i + n]);
        ((p - b) * k).store_slice(&mut row[i..i + n]);
        i += n;
    }
    while i < len {
        row[i] = (row[i] - blk[i]) * inv[i];
        i += 1;
    }
}

pub(crate) fn normalize_row_tables_f32(row: &mut [f32], blk: &[f32], inv: &[f32]) {
    dispatch!(Level::new(), simd => normalize_row_tables_f32_impl(simd, row, blk, inv));
}

pub(crate) fn normalize_row_tables_f64(row: &mut [f64], blk: &[f64], inv: &[f64]) {
    dispatch!(Level::new(), simd => normalize_row_tables_f64_impl(simd, row, blk, inv));
}

#[inline(always)]
fn normalize_row_per_row_f32_impl<S: Simd>(
    simd: S,
    row: &mut [f32],
    base: &[f32],
    dv_y: f32,
    white: f32,
) {
    let n = S::f32s::LEN;
    let len = row.len().min(base.len());
    let v_dv = S::f32s::splat(simd, dv_y);
    let v_white = S::f32s::splat(simd, white);
    let v_zero = S::f32s::splat(simd, 0.0);
    let mut i = 0;
    while i + n <= len {
        let p = S::f32s::from_slice(simd, &row[i..i + n]);
        let b0 = S::f32s::from_slice(simd, &base[i..i + n]);
        let b = b0 + v_dv;
        let range = v_white - b;
        let v = (p - b) / range;
        range
            .simd_gt(v_zero)
            .select(v, v_zero)
            .store_slice(&mut row[i..i + n]);
        i += n;
    }
    while i < len {
        let b = base[i] + dv_y;
        let range = white - b;
        let v = (row[i] - b) / range;
        row[i] = if range > 0.0 { v } else { 0.0 };
        i += 1;
    }
}

#[inline(always)]
fn normalize_row_per_row_f64_impl<S: Simd>(
    simd: S,
    row: &mut [f64],
    base: &[f64],
    dv_y: f64,
    white: f64,
) {
    let n = S::f64s::LEN;
    let len = row.len().min(base.len());
    let v_dv = S::f64s::splat(simd, dv_y);
    let v_white = S::f64s::splat(simd, white);
    let v_zero = S::f64s::splat(simd, 0.0);
    let mut i = 0;
    while i + n <= len {
        let p = S::f64s::from_slice(simd, &row[i..i + n]);
        let b0 = S::f64s::from_slice(simd, &base[i..i + n]);
        let b = b0 + v_dv;
        let range = v_white - b;
        let v = (p - b) / range;
        range
            .simd_gt(v_zero)
            .select(v, v_zero)
            .store_slice(&mut row[i..i + n]);
        i += n;
    }
    while i < len {
        let b = base[i] + dv_y;
        let range = white - b;
        let v = (row[i] - b) / range;
        row[i] = if range > 0.0 { v } else { 0.0 };
        i += 1;
    }
}

pub(crate) fn normalize_row_per_row_f32(row: &mut [f32], base: &[f32], dv_y: f32, white: f32) {
    dispatch!(Level::new(), simd => normalize_row_per_row_f32_impl(simd, row, base, dv_y, white));
}

pub(crate) fn normalize_row_per_row_f64(row: &mut [f64], base: &[f64], dv_y: f64, white: f64) {
    dispatch!(Level::new(), simd => normalize_row_per_row_f64_impl(simd, row, base, dv_y, white));
}

// ---------------------------------------------------------------------------
// Crop & Cast: pure sample type conversion
// ---------------------------------------------------------------------------

#[inline(always)]
fn cast_u16_to_f32_impl<S: Simd>(simd: S, src: &[u16], dst: &mut [f32]) {
    let n = S::f32s::LEN;
    let step = n * 2; // S::u16s::LEN == 2 * S::f32s::LEN
    let len = src.len().min(dst.len());
    let mut i = 0;
    while i + step <= len {
        let v = S::u16s::from_slice(simd, &src[i..i + step]);
        let (lo_u32, hi_u32) = v.widen();
        let lo_f: S::f32s = lo_u32.bitcast::<S::i32s>().to_float();
        let hi_f: S::f32s = hi_u32.bitcast::<S::i32s>().to_float();
        lo_f.store_slice(&mut dst[i..i + n]);
        hi_f.store_slice(&mut dst[i + n..i + step]);
        i += step;
    }
    while i < len {
        dst[i] = f32::from(src[i]);
        i += 1;
    }
}

#[inline(always)]
fn cast_u16_to_f64_impl<S: Simd>(simd: S, src: &[u16], dst: &mut [f64]) {
    let n32 = S::f32s::LEN;
    let n64 = S::f64s::LEN;
    let step = n32 * 2;
    let len = src.len().min(dst.len());
    let mut i = 0;
    while i + step <= len {
        let v = S::u16s::from_slice(simd, &src[i..i + step]);
        let (lo_u32, hi_u32) = v.widen();
        let lo_f32: S::f32s = lo_u32.bitcast::<S::i32s>().to_float();
        let hi_f32: S::f32s = hi_u32.bitcast::<S::i32s>().to_float();
        let (d0, d1) = lo_f32.widen();
        let (d2, d3) = hi_f32.widen();
        d0.store_slice(&mut dst[i..i + n64]);
        d1.store_slice(&mut dst[i + n64..i + 2 * n64]);
        d2.store_slice(&mut dst[i + 2 * n64..i + 3 * n64]);
        d3.store_slice(&mut dst[i + 3 * n64..i + step]);
        i += step;
    }
    while i < len {
        dst[i] = f64::from(src[i]);
        i += 1;
    }
}

#[inline(always)]
fn cast_u8_to_f32_impl<S: Simd>(simd: S, src: &[u8], dst: &mut [f32]) {
    let n32 = S::f32s::LEN;
    let step = n32 * 4; // S::u8s::LEN == 4 * S::f32s::LEN
    let len = src.len().min(dst.len());
    let mut i = 0;
    while i + step <= len {
        let v = S::u8s::from_slice(simd, &src[i..i + step]);
        let (lo16, hi16) = v.widen();
        let (u0, u1) = lo16.widen();
        let (u2, u3) = hi16.widen();
        let f0: S::f32s = u0.bitcast::<S::i32s>().to_float();
        let f1: S::f32s = u1.bitcast::<S::i32s>().to_float();
        let f2: S::f32s = u2.bitcast::<S::i32s>().to_float();
        let f3: S::f32s = u3.bitcast::<S::i32s>().to_float();
        f0.store_slice(&mut dst[i..i + n32]);
        f1.store_slice(&mut dst[i + n32..i + 2 * n32]);
        f2.store_slice(&mut dst[i + 2 * n32..i + 3 * n32]);
        f3.store_slice(&mut dst[i + 3 * n32..i + step]);
        i += step;
    }
    while i < len {
        dst[i] = f32::from(src[i]);
        i += 1;
    }
}

#[inline(always)]
fn cast_u8_to_f64_impl<S: Simd>(simd: S, src: &[u8], dst: &mut [f64]) {
    let n64 = S::f64s::LEN;
    let step = n64 * 8; // S::u8s::LEN == 8 * S::f64s::LEN
    let len = src.len().min(dst.len());
    let mut i = 0;
    while i + step <= len {
        let v = S::u8s::from_slice(simd, &src[i..i + step]);
        let (lo16, hi16) = v.widen();
        let (u0, u1) = lo16.widen();
        let (u2, u3) = hi16.widen();
        let f0: S::f32s = u0.bitcast::<S::i32s>().to_float();
        let f1: S::f32s = u1.bitcast::<S::i32s>().to_float();
        let f2: S::f32s = u2.bitcast::<S::i32s>().to_float();
        let f3: S::f32s = u3.bitcast::<S::i32s>().to_float();
        let (d0, d1) = f0.widen();
        let (d2, d3) = f1.widen();
        let (d4, d5) = f2.widen();
        let (d6, d7) = f3.widen();
        d0.store_slice(&mut dst[i..i + n64]);
        d1.store_slice(&mut dst[i + n64..i + 2 * n64]);
        d2.store_slice(&mut dst[i + 2 * n64..i + 3 * n64]);
        d3.store_slice(&mut dst[i + 3 * n64..i + 4 * n64]);
        d4.store_slice(&mut dst[i + 4 * n64..i + 5 * n64]);
        d5.store_slice(&mut dst[i + 5 * n64..i + 6 * n64]);
        d6.store_slice(&mut dst[i + 6 * n64..i + 7 * n64]);
        d7.store_slice(&mut dst[i + 7 * n64..i + step]);
        i += step;
    }
    while i < len {
        dst[i] = f64::from(src[i]);
        i += 1;
    }
}

#[inline(always)]
fn cast_u32_to_f32_impl<S: Simd>(simd: S, src: &[u32], dst: &mut [f32]) {
    let n = S::f32s::LEN;
    let len = src.len().min(dst.len());
    let mut i = 0;
    while i + n <= len {
        let v = S::u32s::from_slice(simd, &src[i..i + n]);
        let f: S::f32s = v.to_float();
        f.store_slice(&mut dst[i..i + n]);
        i += n;
    }
    while i < len {
        dst[i] = src[i] as f32;
        i += 1;
    }
}

#[inline(always)]
fn cast_f32_to_f64_impl<S: Simd>(simd: S, src: &[f32], dst: &mut [f64]) {
    let n32 = S::f32s::LEN;
    let n64 = S::f64s::LEN;
    let len = src.len().min(dst.len());
    let mut i = 0;
    while i + n32 <= len {
        let v = S::f32s::from_slice(simd, &src[i..i + n32]);
        let (d0, d1) = v.widen();
        d0.store_slice(&mut dst[i..i + n64]);
        d1.store_slice(&mut dst[i + n64..i + n32]);
        i += n32;
    }
    while i < len {
        dst[i] = f64::from(src[i]);
        i += 1;
    }
}

pub(crate) fn cast_row<S: 'static, T: 'static>(src: &[S], dst: &mut [T]) -> bool {
    if let Some(dst_f32) = try_cast_slice_mut::<T, f32>(dst) {
        if let Some(src_u16) = try_cast_slice::<S, u16>(src) {
            dispatch!(Level::new(), simd => cast_u16_to_f32_impl(simd, src_u16, dst_f32));
            return true;
        }
        if let Some(src_u8) = try_cast_slice::<S, u8>(src) {
            dispatch!(Level::new(), simd => cast_u8_to_f32_impl(simd, src_u8, dst_f32));
            return true;
        }
        if let Some(src_u32) = try_cast_slice::<S, u32>(src) {
            dispatch!(Level::new(), simd => cast_u32_to_f32_impl(simd, src_u32, dst_f32));
            return true;
        }
        if let Some(src_f32) = try_cast_slice::<S, f32>(src) {
            dst_f32.copy_from_slice(src_f32);
            return true;
        }
    } else if let Some(dst_f64) = try_cast_slice_mut::<T, f64>(dst) {
        if let Some(src_u16) = try_cast_slice::<S, u16>(src) {
            dispatch!(Level::new(), simd => cast_u16_to_f64_impl(simd, src_u16, dst_f64));
            return true;
        }
        if let Some(src_u8) = try_cast_slice::<S, u8>(src) {
            dispatch!(Level::new(), simd => cast_u8_to_f64_impl(simd, src_u8, dst_f64));
            return true;
        }
        if let Some(src_f32) = try_cast_slice::<S, f32>(src) {
            dispatch!(Level::new(), simd => cast_f32_to_f64_impl(simd, src_f32, dst_f64));
            return true;
        }
        if let Some(src_f64) = try_cast_slice::<S, f64>(src) {
            dst_f64.copy_from_slice(src_f64);
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Fused Crop + Cast + Normalize kernels (bit-exact with two-step)
// ---------------------------------------------------------------------------

#[inline(always)]
fn cast_norm_u16_f32_periodic2_impl<S: Simd>(
    simd: S,
    src: &[u16],
    dst: &mut [f32],
    b: [f32; 2],
    inv: [f32; 2],
) {
    let n = S::f32s::LEN;
    let step = n * 2;
    let len = src.len().min(dst.len());
    let (vb, vk) = build_periodic2_f32(simd, b, inv);
    let mut i = 0;
    while i + step <= len {
        let v = S::u16s::from_slice(simd, &src[i..i + step]);
        let (lo_u32, hi_u32) = v.widen();
        let lo_f: S::f32s = lo_u32.bitcast::<S::i32s>().to_float();
        let hi_f: S::f32s = hi_u32.bitcast::<S::i32s>().to_float();
        ((lo_f - vb) * vk).store_slice(&mut dst[i..i + n]);
        ((hi_f - vb) * vk).store_slice(&mut dst[i + n..i + step]);
        i += step;
    }
    while i < len {
        dst[i] = (f32::from(src[i]) - b[i & 1]) * inv[i & 1];
        i += 1;
    }
}

#[inline(always)]
fn cast_norm_u16_f64_periodic2_impl<S: Simd>(
    simd: S,
    src: &[u16],
    dst: &mut [f64],
    b: [f64; 2],
    inv: [f64; 2],
) {
    let n32 = S::f32s::LEN;
    let n64 = S::f64s::LEN;
    let step = n32 * 2;
    let len = src.len().min(dst.len());
    let (vb, vk) = build_periodic2_f64(simd, b, inv);
    let mut i = 0;
    while i + step <= len {
        let v = S::u16s::from_slice(simd, &src[i..i + step]);
        let (lo_u32, hi_u32) = v.widen();
        let lo_f32: S::f32s = lo_u32.bitcast::<S::i32s>().to_float();
        let hi_f32: S::f32s = hi_u32.bitcast::<S::i32s>().to_float();
        let (d0, d1) = lo_f32.widen();
        let (d2, d3) = hi_f32.widen();
        ((d0 - vb) * vk).store_slice(&mut dst[i..i + n64]);
        ((d1 - vb) * vk).store_slice(&mut dst[i + n64..i + 2 * n64]);
        ((d2 - vb) * vk).store_slice(&mut dst[i + 2 * n64..i + 3 * n64]);
        ((d3 - vb) * vk).store_slice(&mut dst[i + 3 * n64..i + step]);
        i += step;
    }
    while i < len {
        dst[i] = (f64::from(src[i]) - b[i & 1]) * inv[i & 1];
        i += 1;
    }
}

#[inline(always)]
fn cast_norm_u8_f32_periodic2_impl<S: Simd>(
    simd: S,
    src: &[u8],
    dst: &mut [f32],
    b: [f32; 2],
    inv: [f32; 2],
) {
    let n = S::f32s::LEN;
    let step = n * 4;
    let len = src.len().min(dst.len());
    let (vb, vk) = build_periodic2_f32(simd, b, inv);
    let mut i = 0;
    while i + step <= len {
        let v = S::u8s::from_slice(simd, &src[i..i + step]);
        let (lo16, hi16) = v.widen();
        let (u0, u1) = lo16.widen();
        let (u2, u3) = hi16.widen();
        let f0: S::f32s = u0.bitcast::<S::i32s>().to_float();
        let f1: S::f32s = u1.bitcast::<S::i32s>().to_float();
        let f2: S::f32s = u2.bitcast::<S::i32s>().to_float();
        let f3: S::f32s = u3.bitcast::<S::i32s>().to_float();
        ((f0 - vb) * vk).store_slice(&mut dst[i..i + n]);
        ((f1 - vb) * vk).store_slice(&mut dst[i + n..i + 2 * n]);
        ((f2 - vb) * vk).store_slice(&mut dst[i + 2 * n..i + 3 * n]);
        ((f3 - vb) * vk).store_slice(&mut dst[i + 3 * n..i + step]);
        i += step;
    }
    while i < len {
        dst[i] = (f32::from(src[i]) - b[i & 1]) * inv[i & 1];
        i += 1;
    }
}

#[inline(always)]
fn cast_norm_u16_f32_tables_impl<S: Simd>(
    simd: S,
    src: &[u16],
    dst: &mut [f32],
    blk: &[f32],
    inv: &[f32],
) {
    let n = S::f32s::LEN;
    let step = n * 2;
    let len = src.len().min(dst.len()).min(blk.len()).min(inv.len());
    let mut i = 0;
    while i + step <= len {
        let v = S::u16s::from_slice(simd, &src[i..i + step]);
        let (lo_u32, hi_u32) = v.widen();
        let lo_f: S::f32s = lo_u32.bitcast::<S::i32s>().to_float();
        let hi_f: S::f32s = hi_u32.bitcast::<S::i32s>().to_float();
        let b0 = S::f32s::from_slice(simd, &blk[i..i + n]);
        let k0 = S::f32s::from_slice(simd, &inv[i..i + n]);
        let b1 = S::f32s::from_slice(simd, &blk[i + n..i + step]);
        let k1 = S::f32s::from_slice(simd, &inv[i + n..i + step]);
        ((lo_f - b0) * k0).store_slice(&mut dst[i..i + n]);
        ((hi_f - b1) * k1).store_slice(&mut dst[i + n..i + step]);
        i += step;
    }
    while i < len {
        dst[i] = (f32::from(src[i]) - blk[i]) * inv[i];
        i += 1;
    }
}

#[inline(always)]
fn cast_norm_u16_f32_per_row_impl<S: Simd>(
    simd: S,
    src: &[u16],
    dst: &mut [f32],
    base: &[f32],
    dv_y: f32,
    white: f32,
) {
    let n = S::f32s::LEN;
    let step = n * 2;
    let len = src.len().min(dst.len()).min(base.len());
    let v_dv = S::f32s::splat(simd, dv_y);
    let v_white = S::f32s::splat(simd, white);
    let v_zero = S::f32s::splat(simd, 0.0);
    let mut i = 0;
    while i + step <= len {
        let v = S::u16s::from_slice(simd, &src[i..i + step]);
        let (lo_u32, hi_u32) = v.widen();
        let lo_f: S::f32s = lo_u32.bitcast::<S::i32s>().to_float();
        let hi_f: S::f32s = hi_u32.bitcast::<S::i32s>().to_float();

        let b0 = S::f32s::from_slice(simd, &base[i..i + n]) + v_dv;
        let r0 = v_white - b0;
        let out0 = r0.simd_gt(v_zero).select((lo_f - b0) / r0, v_zero);
        out0.store_slice(&mut dst[i..i + n]);

        let b1 = S::f32s::from_slice(simd, &base[i + n..i + step]) + v_dv;
        let r1 = v_white - b1;
        let out1 = r1.simd_gt(v_zero).select((hi_f - b1) / r1, v_zero);
        out1.store_slice(&mut dst[i + n..i + step]);

        i += step;
    }
    while i < len {
        let b = base[i] + dv_y;
        let range = white - b;
        let v = (f32::from(src[i]) - b) / range;
        dst[i] = if range > 0.0 { v } else { 0.0 };
        i += 1;
    }
}

#[inline(always)]
fn cast_norm_f32_f64_periodic2_impl<S: Simd>(
    simd: S,
    src: &[f32],
    dst: &mut [f64],
    b: [f64; 2],
    inv: [f64; 2],
) {
    let n32 = S::f32s::LEN;
    let n64 = S::f64s::LEN;
    let len = src.len().min(dst.len());
    let (vb, vk) = build_periodic2_f64(simd, b, inv);
    let mut i = 0;
    while i + n32 <= len {
        let v = S::f32s::from_slice(simd, &src[i..i + n32]);
        let (d0, d1) = v.widen();
        ((d0 - vb) * vk).store_slice(&mut dst[i..i + n64]);
        ((d1 - vb) * vk).store_slice(&mut dst[i + n64..i + n32]);
        i += n32;
    }
    while i < len {
        dst[i] = (f64::from(src[i]) - b[i & 1]) * inv[i & 1];
        i += 1;
    }
}

#[inline(always)]
fn cast_norm_f32_f64_per_row_impl<S: Simd>(
    simd: S,
    src: &[f32],
    dst: &mut [f64],
    base: &[f64],
    dv_y: f64,
    white: f64,
) {
    let n32 = S::f32s::LEN;
    let n64 = S::f64s::LEN;
    let len = src.len().min(dst.len()).min(base.len());
    let v_dv = S::f64s::splat(simd, dv_y);
    let v_white = S::f64s::splat(simd, white);
    let v_zero = S::f64s::splat(simd, 0.0);
    let mut i = 0;
    while i + n32 <= len {
        let v = S::f32s::from_slice(simd, &src[i..i + n32]);
        let (d0, d1) = v.widen();

        let b0 = S::f64s::from_slice(simd, &base[i..i + n64]) + v_dv;
        let r0 = v_white - b0;
        r0.simd_gt(v_zero)
            .select((d0 - b0) / r0, v_zero)
            .store_slice(&mut dst[i..i + n64]);

        let b1 = S::f64s::from_slice(simd, &base[i + n64..i + n32]) + v_dv;
        let r1 = v_white - b1;
        r1.simd_gt(v_zero)
            .select((d1 - b1) / r1, v_zero)
            .store_slice(&mut dst[i + n64..i + n32]);

        i += n32;
    }
    while i < len {
        let b = base[i] + dv_y;
        let range = white - b;
        let v = (f64::from(src[i]) - b) / range;
        dst[i] = if range > 0.0 { v } else { 0.0 };
        i += 1;
    }
}

pub(crate) fn cast_and_normalize_periodic2<S: 'static, T: Copy + 'static>(
    src: &[S],
    dst: &mut [T],
    b: [T; 2],
    inv: [T; 2],
) -> bool {
    if let Some(dst_f32) = try_cast_slice_mut::<T, f32>(dst) {
        let b_f32 = try_cast_slice::<T, f32>(&b).unwrap();
        let k_f32 = try_cast_slice::<T, f32>(&inv).unwrap();
        let b2 = [b_f32[0], b_f32[1]];
        let k2 = [k_f32[0], k_f32[1]];
        if let Some(src_u16) = try_cast_slice::<S, u16>(src) {
            dispatch!(Level::new(), simd => cast_norm_u16_f32_periodic2_impl(simd, src_u16, dst_f32, b2, k2));
            return true;
        }
        if let Some(src_u8) = try_cast_slice::<S, u8>(src) {
            dispatch!(Level::new(), simd => cast_norm_u8_f32_periodic2_impl(simd, src_u8, dst_f32, b2, k2));
            return true;
        }
        if let Some(src_f32) = try_cast_slice::<S, f32>(src) {
            dst_f32.copy_from_slice(src_f32);
            normalize_row_periodic2_f32(dst_f32, b2, k2);
            return true;
        }
    } else if let Some(dst_f64) = try_cast_slice_mut::<T, f64>(dst) {
        let b_f64 = try_cast_slice::<T, f64>(&b).unwrap();
        let k_f64 = try_cast_slice::<T, f64>(&inv).unwrap();
        let b2 = [b_f64[0], b_f64[1]];
        let k2 = [k_f64[0], k_f64[1]];
        if let Some(src_u16) = try_cast_slice::<S, u16>(src) {
            dispatch!(Level::new(), simd => cast_norm_u16_f64_periodic2_impl(simd, src_u16, dst_f64, b2, k2));
            return true;
        }
        if let Some(src_f32) = try_cast_slice::<S, f32>(src) {
            dispatch!(Level::new(), simd => cast_norm_f32_f64_periodic2_impl(simd, src_f32, dst_f64, b2, k2));
            return true;
        }
        if let Some(src_f64) = try_cast_slice::<S, f64>(src) {
            dst_f64.copy_from_slice(src_f64);
            normalize_row_periodic2_f64(dst_f64, b2, k2);
            return true;
        }
    }
    false
}

pub(crate) fn cast_and_normalize_tables<S: 'static, T: 'static>(
    src: &[S],
    dst: &mut [T],
    blk: &[T],
    inv: &[T],
) -> bool {
    if let Some(dst_f32) = try_cast_slice_mut::<T, f32>(dst) {
        let blk_f32 = try_cast_slice::<T, f32>(blk).unwrap();
        let inv_f32 = try_cast_slice::<T, f32>(inv).unwrap();
        if let Some(src_u16) = try_cast_slice::<S, u16>(src) {
            dispatch!(Level::new(), simd => cast_norm_u16_f32_tables_impl(simd, src_u16, dst_f32, blk_f32, inv_f32));
            return true;
        }
        if let Some(src_f32) = try_cast_slice::<S, f32>(src) {
            dst_f32.copy_from_slice(src_f32);
            normalize_row_tables_f32(dst_f32, blk_f32, inv_f32);
            return true;
        }
    } else if let Some(dst_f64) = try_cast_slice_mut::<T, f64>(dst) {
        let blk_f64 = try_cast_slice::<T, f64>(blk).unwrap();
        let inv_f64 = try_cast_slice::<T, f64>(inv).unwrap();
        if let Some(src_f64) = try_cast_slice::<S, f64>(src) {
            dst_f64.copy_from_slice(src_f64);
            normalize_row_tables_f64(dst_f64, blk_f64, inv_f64);
            return true;
        }
    }
    false
}

pub(crate) fn cast_and_normalize_per_row<S: 'static, T: 'static>(
    src: &[S],
    dst: &mut [T],
    base: &[T],
    dv_y: T,
    white: T,
) -> bool {
    if let Some(dst_f32) = try_cast_slice_mut::<T, f32>(dst) {
        let base_f32 = try_cast_slice::<T, f32>(base).unwrap();
        let dv = *try_cast_slice::<T, f32>(std::slice::from_ref(&dv_y))
            .unwrap()
            .first()
            .unwrap();
        let wh = *try_cast_slice::<T, f32>(std::slice::from_ref(&white))
            .unwrap()
            .first()
            .unwrap();
        if let Some(src_u16) = try_cast_slice::<S, u16>(src) {
            dispatch!(Level::new(), simd => cast_norm_u16_f32_per_row_impl(simd, src_u16, dst_f32, base_f32, dv, wh));
            return true;
        }
        if let Some(src_f32) = try_cast_slice::<S, f32>(src) {
            dst_f32.copy_from_slice(src_f32);
            normalize_row_per_row_f32(dst_f32, base_f32, dv, wh);
            return true;
        }
    } else if let Some(dst_f64) = try_cast_slice_mut::<T, f64>(dst) {
        let base_f64 = try_cast_slice::<T, f64>(base).unwrap();
        let dv = *try_cast_slice::<T, f64>(std::slice::from_ref(&dv_y))
            .unwrap()
            .first()
            .unwrap();
        let wh = *try_cast_slice::<T, f64>(std::slice::from_ref(&white))
            .unwrap()
            .first()
            .unwrap();
        if let Some(src_f32) = try_cast_slice::<S, f32>(src) {
            dispatch!(Level::new(), simd => cast_norm_f32_f64_per_row_impl(simd, src_f32, dst_f64, base_f64, dv, wh));
            return true;
        }
        if let Some(src_f64) = try_cast_slice::<S, f64>(src) {
            dst_f64.copy_from_slice(src_f64);
            normalize_row_per_row_f64(dst_f64, base_f64, dv, wh);
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Postprocessor: interleaved RGB Gains and 3x3 Matrix
// ---------------------------------------------------------------------------

#[inline(always)]
fn apply_gains_rgb_f32_impl<S: Simd>(simd: S, row: &mut [f32], gains: [f32; 3]) {
    let n = S::f32s::LEN;
    let step = n * 3;
    let mut g0 = [0.0_f32; 16];
    let mut g1 = [0.0_f32; 16];
    let mut g2 = [0.0_f32; 16];
    for i in 0..n {
        g0[i] = gains[i % 3];
        g1[i] = gains[(n + i) % 3];
        g2[i] = gains[(2 * n + i) % 3];
    }
    let vg0 = S::f32s::from_slice(simd, &g0[..n]);
    let vg1 = S::f32s::from_slice(simd, &g1[..n]);
    let vg2 = S::f32s::from_slice(simd, &g2[..n]);

    let mut chunks = row.chunks_exact_mut(step);
    for chunk in &mut chunks {
        let v0 = S::f32s::from_slice(simd, &chunk[0..n]) * vg0;
        let v1 = S::f32s::from_slice(simd, &chunk[n..2 * n]) * vg1;
        let v2 = S::f32s::from_slice(simd, &chunk[2 * n..3 * n]) * vg2;
        v0.store_slice(&mut chunk[0..n]);
        v1.store_slice(&mut chunk[n..2 * n]);
        v2.store_slice(&mut chunk[2 * n..3 * n]);
    }
    for px in chunks.into_remainder().as_chunks_mut::<3>().0 {
        px[0] *= gains[0];
        px[1] *= gains[1];
        px[2] *= gains[2];
    }
}

#[inline(always)]
fn apply_gains_rgb_f64_impl<S: Simd>(simd: S, row: &mut [f64], gains: [f64; 3]) {
    let n = S::f64s::LEN;
    let step = n * 3;
    let mut g0 = [0.0_f64; 8];
    let mut g1 = [0.0_f64; 8];
    let mut g2 = [0.0_f64; 8];
    for i in 0..n {
        g0[i] = gains[i % 3];
        g1[i] = gains[(n + i) % 3];
        g2[i] = gains[(2 * n + i) % 3];
    }
    let vg0 = S::f64s::from_slice(simd, &g0[..n]);
    let vg1 = S::f64s::from_slice(simd, &g1[..n]);
    let vg2 = S::f64s::from_slice(simd, &g2[..n]);

    let mut chunks = row.chunks_exact_mut(step);
    for chunk in &mut chunks {
        let v0 = S::f64s::from_slice(simd, &chunk[0..n]) * vg0;
        let v1 = S::f64s::from_slice(simd, &chunk[n..2 * n]) * vg1;
        let v2 = S::f64s::from_slice(simd, &chunk[2 * n..3 * n]) * vg2;
        v0.store_slice(&mut chunk[0..n]);
        v1.store_slice(&mut chunk[n..2 * n]);
        v2.store_slice(&mut chunk[2 * n..3 * n]);
    }
    for px in chunks.into_remainder().as_chunks_mut::<3>().0 {
        px[0] *= gains[0];
        px[1] *= gains[1];
        px[2] *= gains[2];
    }
}

pub(crate) fn apply_gains_rgb_f32(row: &mut [f32], gains: [f32; 3]) {
    dispatch!(Level::new(), simd => apply_gains_rgb_f32_impl(simd, row, gains));
}

pub(crate) fn apply_gains_rgb_f64(row: &mut [f64], gains: [f64; 3]) {
    dispatch!(Level::new(), simd => apply_gains_rgb_f64_impl(simd, row, gains));
}

#[inline(always)]
fn apply_matrix_rgb_f32_impl<S: Simd>(simd: S, row: &mut [f32], m: [[f32; 3]; 3]) {
    const BLOCK: usize = 128;
    let n = S::f32s::LEN;
    let (pixels, _) = row.as_chunks_mut::<3>();
    if pixels.len() < 8 {
        for px in pixels {
            let [r, g, b] = *px;
            px[0] = m[0][0] * r + m[0][1] * g + m[0][2] * b;
            px[1] = m[1][0] * r + m[1][1] * g + m[1][2] * b;
            px[2] = m[2][0] * r + m[2][1] * g + m[2][2] * b;
        }
        return;
    }

    let m00 = S::f32s::splat(simd, m[0][0]);
    let m01 = S::f32s::splat(simd, m[0][1]);
    let m02 = S::f32s::splat(simd, m[0][2]);
    let m10 = S::f32s::splat(simd, m[1][0]);
    let m11 = S::f32s::splat(simd, m[1][1]);
    let m12 = S::f32s::splat(simd, m[1][2]);
    let m20 = S::f32s::splat(simd, m[2][0]);
    let m21 = S::f32s::splat(simd, m[2][1]);
    let m22 = S::f32s::splat(simd, m[2][2]);

    let mut r_buf = [0.0_f32; BLOCK];
    let mut g_buf = [0.0_f32; BLOCK];
    let mut b_buf = [0.0_f32; BLOCK];

    let (blocks, rem) = pixels.as_chunks_mut::<BLOCK>();
    for chunk in blocks {
        for (i, px) in chunk.iter().enumerate() {
            r_buf[i] = px[0];
            g_buf[i] = px[1];
            b_buf[i] = px[2];
        }
        let mut i = 0;
        while i + n <= BLOCK {
            let r = S::f32s::from_slice(simd, &r_buf[i..i + n]);
            let g = S::f32s::from_slice(simd, &g_buf[i..i + n]);
            let b = S::f32s::from_slice(simd, &b_buf[i..i + n]);
            let r_out = m00.mul_add(r, m01.mul_add(g, m02 * b));
            let g_out = m10.mul_add(r, m11.mul_add(g, m12 * b));
            let b_out = m20.mul_add(r, m21.mul_add(g, m22 * b));
            r_out.store_slice(&mut r_buf[i..i + n]);
            g_out.store_slice(&mut g_buf[i..i + n]);
            b_out.store_slice(&mut b_buf[i..i + n]);
            i += n;
        }
        for (i, px) in chunk.iter_mut().enumerate() {
            *px = [r_buf[i], g_buf[i], b_buf[i]];
        }
    }

    let vec_len = (rem.len() / n) * n;
    if vec_len > 0 {
        for (i, px) in rem[..vec_len].iter().enumerate() {
            r_buf[i] = px[0];
            g_buf[i] = px[1];
            b_buf[i] = px[2];
        }
        let mut i = 0;
        while i < vec_len {
            let r = S::f32s::from_slice(simd, &r_buf[i..i + n]);
            let g = S::f32s::from_slice(simd, &g_buf[i..i + n]);
            let b = S::f32s::from_slice(simd, &b_buf[i..i + n]);
            let r_out = m00.mul_add(r, m01.mul_add(g, m02 * b));
            let g_out = m10.mul_add(r, m11.mul_add(g, m12 * b));
            let b_out = m20.mul_add(r, m21.mul_add(g, m22 * b));
            r_out.store_slice(&mut r_buf[i..i + n]);
            g_out.store_slice(&mut g_buf[i..i + n]);
            b_out.store_slice(&mut b_buf[i..i + n]);
            i += n;
        }
        for (i, px) in rem[..vec_len].iter_mut().enumerate() {
            *px = [r_buf[i], g_buf[i], b_buf[i]];
        }
    }
    for px in &mut rem[vec_len..] {
        let [r, g, b] = *px;
        px[0] = m[0][0] * r + m[0][1] * g + m[0][2] * b;
        px[1] = m[1][0] * r + m[1][1] * g + m[1][2] * b;
        px[2] = m[2][0] * r + m[2][1] * g + m[2][2] * b;
    }
}

#[inline(always)]
fn apply_matrix_rgb_f64_impl<S: Simd>(simd: S, row: &mut [f64], m: [[f64; 3]; 3]) {
    const BLOCK: usize = 64;
    let n = S::f64s::LEN;
    let (pixels, _) = row.as_chunks_mut::<3>();
    if pixels.len() < 4 {
        for px in pixels {
            let [r, g, b] = *px;
            px[0] = m[0][0] * r + m[0][1] * g + m[0][2] * b;
            px[1] = m[1][0] * r + m[1][1] * g + m[1][2] * b;
            px[2] = m[2][0] * r + m[2][1] * g + m[2][2] * b;
        }
        return;
    }

    let m00 = S::f64s::splat(simd, m[0][0]);
    let m01 = S::f64s::splat(simd, m[0][1]);
    let m02 = S::f64s::splat(simd, m[0][2]);
    let m10 = S::f64s::splat(simd, m[1][0]);
    let m11 = S::f64s::splat(simd, m[1][1]);
    let m12 = S::f64s::splat(simd, m[1][2]);
    let m20 = S::f64s::splat(simd, m[2][0]);
    let m21 = S::f64s::splat(simd, m[2][1]);
    let m22 = S::f64s::splat(simd, m[2][2]);

    let mut r_buf = [0.0_f64; BLOCK];
    let mut g_buf = [0.0_f64; BLOCK];
    let mut b_buf = [0.0_f64; BLOCK];

    let (blocks, rem) = pixels.as_chunks_mut::<BLOCK>();
    for chunk in blocks {
        for (i, px) in chunk.iter().enumerate() {
            r_buf[i] = px[0];
            g_buf[i] = px[1];
            b_buf[i] = px[2];
        }
        let mut i = 0;
        while i + n <= BLOCK {
            let r = S::f64s::from_slice(simd, &r_buf[i..i + n]);
            let g = S::f64s::from_slice(simd, &g_buf[i..i + n]);
            let b = S::f64s::from_slice(simd, &b_buf[i..i + n]);
            let r_out = m00.mul_add(r, m01.mul_add(g, m02 * b));
            let g_out = m10.mul_add(r, m11.mul_add(g, m12 * b));
            let b_out = m20.mul_add(r, m21.mul_add(g, m22 * b));
            r_out.store_slice(&mut r_buf[i..i + n]);
            g_out.store_slice(&mut g_buf[i..i + n]);
            b_out.store_slice(&mut b_buf[i..i + n]);
            i += n;
        }
        for (i, px) in chunk.iter_mut().enumerate() {
            *px = [r_buf[i], g_buf[i], b_buf[i]];
        }
    }

    let vec_len = (rem.len() / n) * n;
    if vec_len > 0 {
        for (i, px) in rem[..vec_len].iter().enumerate() {
            r_buf[i] = px[0];
            g_buf[i] = px[1];
            b_buf[i] = px[2];
        }
        let mut i = 0;
        while i < vec_len {
            let r = S::f64s::from_slice(simd, &r_buf[i..i + n]);
            let g = S::f64s::from_slice(simd, &g_buf[i..i + n]);
            let b = S::f64s::from_slice(simd, &b_buf[i..i + n]);
            let r_out = m00.mul_add(r, m01.mul_add(g, m02 * b));
            let g_out = m10.mul_add(r, m11.mul_add(g, m12 * b));
            let b_out = m20.mul_add(r, m21.mul_add(g, m22 * b));
            r_out.store_slice(&mut r_buf[i..i + n]);
            g_out.store_slice(&mut g_buf[i..i + n]);
            b_out.store_slice(&mut b_buf[i..i + n]);
            i += n;
        }
        for (i, px) in rem[..vec_len].iter_mut().enumerate() {
            *px = [r_buf[i], g_buf[i], b_buf[i]];
        }
    }
    for px in &mut rem[vec_len..] {
        let [r, g, b] = *px;
        px[0] = m[0][0] * r + m[0][1] * g + m[0][2] * b;
        px[1] = m[1][0] * r + m[1][1] * g + m[1][2] * b;
        px[2] = m[2][0] * r + m[2][1] * g + m[2][2] * b;
    }
}

pub(crate) fn apply_matrix_rgb_f32(row: &mut [f32], m: [[f32; 3]; 3]) {
    dispatch!(Level::new(), simd => apply_matrix_rgb_f32_impl(simd, row, m));
}

pub(crate) fn apply_matrix_rgb_f64(row: &mut [f64], m: [[f64; 3]; 3]) {
    dispatch!(Level::new(), simd => apply_matrix_rgb_f64_impl(simd, row, m));
}

// ---------------------------------------------------------------------------
// Round 6: Vendor decoders & DNG opcodes
// ---------------------------------------------------------------------------

#[inline(always)]
fn sub_u16_saturating_impl<S: Simd>(simd: S, pixels: &mut [u16], black: u16) {
    let n = S::u16s::LEN;
    let v_black = S::u16s::splat(simd, black);
    let mut chunks = pixels.chunks_exact_mut(n);
    for chunk in &mut chunks {
        let p = S::u16s::from_slice(simd, chunk);
        (p.max(v_black) - v_black).store_slice(chunk);
    }
    for p in chunks.into_remainder() {
        *p = p.saturating_sub(black);
    }
}

pub(crate) fn sub_u16_saturating(pixels: &mut [u16], black: u16) {
    dispatch!(Level::new(), simd => sub_u16_saturating_impl(simd, pixels, black));
}

#[inline(always)]
fn add_i32_offset_clamp_u16_impl<S: Simd>(
    simd: S,
    pixels: &mut [u16],
    row_offsets: &[i32],
    base_offset: i32,
) {
    let n32 = S::i32s::LEN;
    let step = S::u16s::LEN; // 2 * n32
    let len = pixels.len().min(row_offsets.len());
    let v_base = S::i32s::splat(simd, base_offset);
    let v_zero = S::i32s::splat(simd, 0);
    let v_max = S::i32s::splat(simd, 65_535);

    let mut i = 0;
    while i + step <= len {
        let (lo_u32, hi_u32) = S::u16s::from_slice(simd, &pixels[i..i + step]).widen();
        let o0 = S::i32s::from_slice(simd, &row_offsets[i..i + n32]);
        let o1 = S::i32s::from_slice(simd, &row_offsets[i + n32..i + step]);
        let lo = (lo_u32.bitcast::<S::i32s>() + v_base + o0)
            .max(v_zero)
            .min(v_max)
            .bitcast::<S::u32s>();
        let hi = (hi_u32.bitcast::<S::i32s>() + v_base + o1)
            .max(v_zero)
            .min(v_max)
            .bitcast::<S::u32s>();
        lo.relaxed_narrow(hi).store_slice(&mut pixels[i..i + step]);
        i += step;
    }
    while i < len {
        pixels[i] = (i32::from(pixels[i]) + base_offset + row_offsets[i]).clamp(0, 65_535) as u16;
        i += 1;
    }
}

pub(crate) fn add_i32_offset_clamp_u16(pixels: &mut [u16], row_offsets: &[i32], base_offset: i32) {
    dispatch!(Level::new(), simd => add_i32_offset_clamp_u16_impl(simd, pixels, row_offsets, base_offset));
}

#[inline(always)]
fn scale_u16_clamp_f32_impl<S: Simd>(simd: S, pixels: &mut [u16], gain: f32) {
    let step = S::u16s::LEN; // 2 * S::f32s::LEN
    let v_gain = S::f32s::splat(simd, gain);
    let v_zero = S::f32s::splat(simd, 0.0);
    let v_max = S::f32s::splat(simd, 65_535.0);

    let mut chunks = pixels.chunks_exact_mut(step);
    for chunk in &mut chunks {
        let (lo_u32, hi_u32) = S::u16s::from_slice(simd, chunk).widen();
        let f0: S::f32s = lo_u32.bitcast::<S::i32s>().to_float::<S::f32s>() * v_gain;
        let f1: S::f32s = hi_u32.bitcast::<S::i32s>().to_float::<S::f32s>() * v_gain;
        let c0 = f0.simd_ge(v_zero).select(f0, v_zero).min(v_max);
        let c1 = f1.simd_ge(v_zero).select(f1, v_zero).min(v_max);
        let u0 = S::u32s::truncate_from(c0);
        let u1 = S::u32s::truncate_from(c1);
        u0.relaxed_narrow(u1).store_slice(chunk);
    }
    for p in chunks.into_remainder() {
        *p = (f32::from(*p) * gain).clamp(0.0, 65_535.0) as u16;
    }
}

pub(crate) fn scale_u16_clamp_f32(pixels: &mut [u16], gain: f32) {
    dispatch!(Level::new(), simd => scale_u16_clamp_f32_impl(simd, pixels, gain));
}

#[inline(always)]
fn unpack_u16_le_shr4_impl<S: Simd>(simd: S, src: &[u8], dst: &mut [u16]) {
    #[cfg(target_endian = "little")]
    {
        let u16_lanes = S::u16s::LEN;
        let byte_step = u16_lanes * 2;
        let n = dst.len().min(src.len() / 2);
        let mut i = 0;
        while i + u16_lanes <= n {
            let v: S::u16s = S::u8s::from_slice(simd, &src[i * 2..i * 2 + byte_step]).bitcast();
            (v >> 4).store_slice(&mut dst[i..i + u16_lanes]);
            i += u16_lanes;
        }
        while i < n {
            dst[i] = u16::from_le_bytes([src[i * 2], src[i * 2 + 1]]) >> 4;
            i += 1;
        }
    }
    #[cfg(not(target_endian = "little"))]
    {
        let _ = simd;
        for (d, pair) in dst.iter_mut().zip(src.as_chunks::<2>().0) {
            *d = u16::from_le_bytes(*pair) >> 4;
        }
    }
}

pub(crate) fn unpack_u16_le_shr4(src: &[u8], dst: &mut [u16]) {
    dispatch!(Level::new(), simd => unpack_u16_le_shr4_impl(simd, src, dst));
}

#[inline(always)]
fn apply_vignette_row_f32_impl<S: Simd>(
    simd: S,
    row: &mut [f32],
    row_distance: f64,
    center_x: f64,
    inv_max_d2: f64,
    coefficients: &[f64; 5],
) {
    let n = S::f64s::LEN;
    let mut off_buf = [0.0_f64; 8];
    for (k, slot) in off_buf[..n].iter_mut().enumerate() {
        *slot = k as f64;
    }
    let v_lane_off = S::f64s::from_slice(simd, &off_buf[..n]);
    let v_row_dist = S::f64s::splat(simd, row_distance);
    let v_inv_max_d2 = S::f64s::splat(simd, inv_max_d2);
    let v_one = S::f64s::splat(simd, 1.0);
    let c0 = S::f64s::splat(simd, coefficients[0]);
    let c1 = S::f64s::splat(simd, coefficients[1]);
    let c2 = S::f64s::splat(simd, coefficients[2]);
    let c3 = S::f64s::splat(simd, coefficients[3]);
    let c4 = S::f64s::splat(simd, coefficients[4]);

    let mut col = 0;
    let width = row.len();
    while col + n <= width {
        let dx = S::f64s::splat(simd, col as f64 - center_x) + v_lane_off;
        let r2 = (dx * dx + v_row_dist) * v_inv_max_d2;
        let gain = v_one + r2 * (c0 + r2 * (c1 + r2 * (c2 + r2 * (c3 + r2 * c4))));
        let mut g_buf = [0.0_f64; 8];
        gain.store_slice(&mut g_buf[..n]);
        for k in 0..n {
            row[col + k] *= g_buf[k] as f32;
        }
        col += n;
    }
    while col < width {
        let r2 = ((col as f64 - center_x).powi(2) + row_distance) * inv_max_d2;
        let gain = 1.0
            + r2 * (coefficients[0]
                + r2 * (coefficients[1]
                    + r2 * (coefficients[2] + r2 * (coefficients[3] + r2 * coefficients[4]))));
        row[col] *= gain as f32;
        col += 1;
    }
}

pub(crate) fn apply_vignette_row_f32(
    row: &mut [f32],
    row_distance: f64,
    center_x: f64,
    inv_max_d2: f64,
    coefficients: &[f64; 5],
) {
    dispatch!(Level::new(), simd => apply_vignette_row_f32_impl(simd, row, row_distance, center_x, inv_max_d2, coefficients));
}

#[inline(always)]
fn apply_gain_map_row_runs_impl<S: Simd>(
    simd: S,
    row: &mut [f32],
    hw: &[f32],
    runs: &[(usize, usize, usize)],
    row_gain: &[f32],
    row_dg: &[f32],
) {
    let lanes = S::f32s::LEN;
    for &(start, end, h0) in runs {
        let g0 = row_gain[h0];
        let dg = row_dg[h0];
        let vg0 = S::f32s::splat(simd, g0);
        let vdg = S::f32s::splat(simd, dg);
        let mut s_chunks = row[start..end].chunks_exact_mut(lanes);
        let mut w_chunks = hw[start..end].chunks_exact(lanes);
        for (sc, wc) in (&mut s_chunks).zip(&mut w_chunks) {
            let s = S::f32s::from_slice(simd, sc);
            let w = S::f32s::from_slice(simd, wc);
            (s * vdg.mul_add(w, vg0)).store_slice(sc);
        }
        for (s, &w) in s_chunks
            .into_remainder()
            .iter_mut()
            .zip(w_chunks.remainder())
        {
            *s *= g0 + dg * w;
        }
    }
}

pub(crate) fn apply_gain_map_row_runs(
    row: &mut [f32],
    hw: &[f32],
    runs: &[(usize, usize, usize)],
    row_gain: &[f32],
    row_dg: &[f32],
) {
    dispatch!(Level::new(), simd => apply_gain_map_row_runs_impl(simd, row, hw, runs, row_gain, row_dg));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_row_simd_matches_scalar_bit_exact() {
        for len in 0..=67 {
            let src_f32: Vec<f32> = (0..len).map(|i| (i as f32) * 1.25 - 10.0).collect();
            let b2_f32 = [12.5_f32, 13.25];
            let k2_f32 = [1.0 / 16000.0_f32, 1.0 / 15999.0_f32];
            let mut got = src_f32.clone();
            normalize_row_periodic2_f32(&mut got, b2_f32, k2_f32);
            for (i, (&g, &s)) in got.iter().zip(&src_f32).enumerate() {
                let exp = (s - b2_f32[i & 1]) * k2_f32[i & 1];
                assert_eq!(g.to_bits(), exp.to_bits(), "periodic2 f32 len={len} i={i}");
            }

            let blk_f32: Vec<f32> = (0..len).map(|i| (i % 5) as f32 + 5.0).collect();
            let inv_f32: Vec<f32> = (0..len).map(|i| 1.0 / (1000.0 - (i % 5) as f32)).collect();
            let mut got_tbl = src_f32.clone();
            normalize_row_tables_f32(&mut got_tbl, &blk_f32, &inv_f32);
            for (i, &g) in got_tbl.iter().enumerate() {
                let exp = (src_f32[i] - blk_f32[i]) * inv_f32[i];
                assert_eq!(g.to_bits(), exp.to_bits(), "tables f32 len={len} i={i}");
            }

            let mut got_pr = src_f32.clone();
            let white_f32 = 10.0_f32;
            let dv_f32 = 2.0_f32;
            normalize_row_per_row_f32(&mut got_pr, &blk_f32, dv_f32, white_f32);
            for (i, &g) in got_pr.iter().enumerate() {
                let b = blk_f32[i] + dv_f32;
                let r = white_f32 - b;
                let exp = if r > 0.0 { (src_f32[i] - b) / r } else { 0.0 };
                assert_eq!(g.to_bits(), exp.to_bits(), "per_row f32 len={len} i={i}");
            }

            let src_f64: Vec<f64> = (0..len).map(|i| (i as f64) * 1.25 - 10.0).collect();
            let b2_f64 = [12.5_f64, 13.25];
            let k2_f64 = [1.0 / 16000.0_f64, 1.0 / 15999.0_f64];
            let mut got64 = src_f64.clone();
            normalize_row_periodic2_f64(&mut got64, b2_f64, k2_f64);
            for (i, (&g, &s)) in got64.iter().zip(&src_f64).enumerate() {
                let exp = (s - b2_f64[i & 1]) * k2_f64[i & 1];
                assert_eq!(g.to_bits(), exp.to_bits(), "periodic2 f64 len={len} i={i}");
            }
        }
    }

    #[test]
    fn cast_row_matches_scalar_all_supported_pairs() {
        for len in 0..=67 {
            let u16_src: Vec<u16> = (0..len).map(|i| (i * 971) as u16).collect();
            let mut f32_dst = vec![0.0_f32; len];
            assert!(cast_row(&u16_src, &mut f32_dst));
            for (i, &v) in u16_src.iter().enumerate() {
                assert_eq!(f32_dst[i].to_bits(), f32::from(v).to_bits());
            }

            let mut f64_dst = vec![0.0_f64; len];
            assert!(cast_row(&u16_src, &mut f64_dst));
            for (i, &v) in u16_src.iter().enumerate() {
                assert_eq!(f64_dst[i].to_bits(), f64::from(v).to_bits());
            }

            let u8_src: Vec<u8> = (0..len).map(|i| (i * 13) as u8).collect();
            assert!(cast_row(&u8_src, &mut f32_dst));
            for (i, &v) in u8_src.iter().enumerate() {
                assert_eq!(f32_dst[i].to_bits(), f32::from(v).to_bits());
            }
            assert!(cast_row(&u8_src, &mut f64_dst));
            for (i, &v) in u8_src.iter().enumerate() {
                assert_eq!(f64_dst[i].to_bits(), f64::from(v).to_bits());
            }

            let u32_src: Vec<u32> = (0..len)
                .map(|i| (i as u32) * 100_003 + 0x8000_0000)
                .collect();
            assert!(cast_row(&u32_src, &mut f32_dst));
            for (i, &v) in u32_src.iter().enumerate() {
                assert_eq!(f32_dst[i].to_bits(), (v as f32).to_bits());
            }
        }
    }

    #[test]
    fn postproc_gains_and_matrix_match_scalar() {
        let gains_f32 = [2.1_f32, 1.0, 1.65];
        let mat_f32 = [[1.8_f32, -0.6, -0.2], [-0.2, 1.4, -0.2], [0.05, -0.45, 1.4]];
        let gains_f64 = [2.1_f64, 1.0, 1.65];
        let mat_f64 = [[1.8_f64, -0.6, -0.2], [-0.2, 1.4, -0.2], [0.05, -0.45, 1.4]];

        for pixels in 0..=67 {
            let base_f32: Vec<f32> = (0..pixels * 3).map(|i| (i as f32) * 0.013 - 0.3).collect();
            let mut got_g = base_f32.clone();
            apply_gains_rgb_f32(&mut got_g, gains_f32);
            for (px_g, px_s) in got_g
                .as_chunks::<3>()
                .0
                .iter()
                .zip(base_f32.as_chunks::<3>().0)
            {
                for c in 0..3 {
                    assert!((px_g[c] - px_s[c] * gains_f32[c]).abs() < 1.0e-6);
                }
            }

            let mut got_m = base_f32.clone();
            apply_matrix_rgb_f32(&mut got_m, mat_f32);
            for (px_m, px_s) in got_m
                .as_chunks::<3>()
                .0
                .iter()
                .zip(base_f32.as_chunks::<3>().0)
            {
                for c in 0..3 {
                    let exp =
                        mat_f32[c][0] * px_s[0] + mat_f32[c][1] * px_s[1] + mat_f32[c][2] * px_s[2];
                    assert!((px_m[c] - exp).abs() < 1.0e-5, "f32 matrix px={pixels}");
                }
            }

            let base_f64: Vec<f64> = (0..pixels * 3).map(|i| (i as f64) * 0.013 - 0.3).collect();
            let mut got_g64 = base_f64.clone();
            apply_gains_rgb_f64(&mut got_g64, gains_f64);
            for (px_g, px_s) in got_g64
                .as_chunks::<3>()
                .0
                .iter()
                .zip(base_f64.as_chunks::<3>().0)
            {
                for c in 0..3 {
                    assert!((px_g[c] - px_s[c] * gains_f64[c]).abs() < 1.0e-12);
                }
            }

            let mut got_m64 = base_f64.clone();
            apply_matrix_rgb_f64(&mut got_m64, mat_f64);
            for (px_m, px_s) in got_m64
                .as_chunks::<3>()
                .0
                .iter()
                .zip(base_f64.as_chunks::<3>().0)
            {
                for c in 0..3 {
                    let exp =
                        mat_f64[c][0] * px_s[0] + mat_f64[c][1] * px_s[1] + mat_f64[c][2] * px_s[2];
                    assert!((px_m[c] - exp).abs() < 1.0e-12, "f64 matrix px={pixels}");
                }
            }
        }
    }
}
