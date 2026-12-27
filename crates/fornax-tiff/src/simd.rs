use fearless_simd::{Level, Simd, SimdBase, dispatch};

pub(crate) trait TiffSimdSample: image::Primitive + Send + Sync {
    fn deinterleave_2(src: &[Self], p0: &mut [Self], p1: &mut [Self]);
    fn deinterleave_3(src: &[Self], p0: &mut [Self], p1: &mut [Self], p2: &mut [Self]);
    fn deinterleave_4(
        src: &[Self],
        p0: &mut [Self],
        p1: &mut [Self],
        p2: &mut [Self],
        p3: &mut [Self],
    );
    fn interleave_2(p0: &[Self], p1: &[Self], dst: &mut [Self]);
    fn interleave_3(p0: &[Self], p1: &[Self], p2: &[Self], dst: &mut [Self]);
    fn interleave_4(p0: &[Self], p1: &[Self], p2: &[Self], p3: &[Self], dst: &mut [Self]);
}

macro_rules! define_typed_kernels {
    ($ty:ty, $vec:ident, $deint2:ident, $int2:ident, $deint4:ident, $int4:ident) => {
        #[inline(always)]
        fn $deint2<S: Simd>(simd: S, src: &[$ty], p0: &mut [$ty], p1: &mut [$ty]) {
            let n = S::$vec::LEN;
            let count = p0.len().min(p1.len()).min(src.len() / 2);
            let mut i = 0;
            while i + n <= count {
                let s = &src[i * 2..i * 2 + n * 2];
                let v0 = S::$vec::from_slice(simd, &s[..n]);
                let v1 = S::$vec::from_slice(simd, &s[n..]);
                let (a, b) = v0.deinterleave(v1);
                a.store_slice(&mut p0[i..i + n]);
                b.store_slice(&mut p1[i..i + n]);
                i += n;
            }
            while i < count {
                p0[i] = src[i * 2];
                p1[i] = src[i * 2 + 1];
                i += 1;
            }
        }

        #[inline(always)]
        fn $int2<S: Simd>(simd: S, p0: &[$ty], p1: &[$ty], dst: &mut [$ty]) {
            let n = S::$vec::LEN;
            let count = p0.len().min(p1.len()).min(dst.len() / 2);
            let mut i = 0;
            while i + n <= count {
                let v0 = S::$vec::from_slice(simd, &p0[i..i + n]);
                let v1 = S::$vec::from_slice(simd, &p1[i..i + n]);
                let (lo, hi) = v0.interleave(v1);
                lo.store_slice(&mut dst[i * 2..i * 2 + n]);
                hi.store_slice(&mut dst[i * 2 + n..i * 2 + n * 2]);
                i += n;
            }
            while i < count {
                dst[i * 2] = p0[i];
                dst[i * 2 + 1] = p1[i];
                i += 1;
            }
        }

        #[inline(always)]
        fn $deint4<S: Simd>(
            simd: S,
            src: &[$ty],
            p0: &mut [$ty],
            p1: &mut [$ty],
            p2: &mut [$ty],
            p3: &mut [$ty],
        ) {
            let n = S::$vec::LEN;
            let count = p0
                .len()
                .min(p1.len())
                .min(p2.len())
                .min(p3.len())
                .min(src.len() / 4);
            let mut i = 0;
            while i + n <= count {
                let s = &src[i * 4..i * 4 + n * 4];
                let v0 = S::$vec::from_slice(simd, &s[..n]);
                let v1 = S::$vec::from_slice(simd, &s[n..n * 2]);
                let v2 = S::$vec::from_slice(simd, &s[n * 2..n * 3]);
                let v3 = S::$vec::from_slice(simd, &s[n * 3..]);
                let (e0, o0) = v0.deinterleave(v1);
                let (e1, o1) = v2.deinterleave(v3);
                let (c0, c2) = e0.deinterleave(e1);
                let (c1, c3) = o0.deinterleave(o1);
                c0.store_slice(&mut p0[i..i + n]);
                c1.store_slice(&mut p1[i..i + n]);
                c2.store_slice(&mut p2[i..i + n]);
                c3.store_slice(&mut p3[i..i + n]);
                i += n;
            }
            while i < count {
                let base = i * 4;
                p0[i] = src[base];
                p1[i] = src[base + 1];
                p2[i] = src[base + 2];
                p3[i] = src[base + 3];
                i += 1;
            }
        }

        #[inline(always)]
        fn $int4<S: Simd>(
            simd: S,
            p0: &[$ty],
            p1: &[$ty],
            p2: &[$ty],
            p3: &[$ty],
            dst: &mut [$ty],
        ) {
            let n = S::$vec::LEN;
            let count = p0
                .len()
                .min(p1.len())
                .min(p2.len())
                .min(p3.len())
                .min(dst.len() / 4);
            let mut i = 0;
            while i + n <= count {
                let v0 = S::$vec::from_slice(simd, &p0[i..i + n]);
                let v1 = S::$vec::from_slice(simd, &p1[i..i + n]);
                let v2 = S::$vec::from_slice(simd, &p2[i..i + n]);
                let v3 = S::$vec::from_slice(simd, &p3[i..i + n]);
                let (ac_lo, ac_hi) = v0.interleave(v2);
                let (bd_lo, bd_hi) = v1.interleave(v3);
                let (o0, o1) = ac_lo.interleave(bd_lo);
                let (o2, o3) = ac_hi.interleave(bd_hi);
                let d = &mut dst[i * 4..i * 4 + n * 4];
                o0.store_slice(&mut d[..n]);
                o1.store_slice(&mut d[n..n * 2]);
                o2.store_slice(&mut d[n * 2..n * 3]);
                o3.store_slice(&mut d[n * 3..]);
                i += n;
            }
            while i < count {
                let base = i * 4;
                dst[base] = p0[i];
                dst[base + 1] = p1[i];
                dst[base + 2] = p2[i];
                dst[base + 3] = p3[i];
                i += 1;
            }
        }
    };
}

define_typed_kernels!(
    u8,
    u8s,
    deinterleave_2_u8_simd,
    interleave_2_u8_simd,
    deinterleave_4_u8_simd,
    interleave_4_u8_simd
);
define_typed_kernels!(
    u16,
    u16s,
    deinterleave_2_u16_simd,
    interleave_2_u16_simd,
    deinterleave_4_u16_simd,
    interleave_4_u16_simd
);
define_typed_kernels!(
    u32,
    u32s,
    deinterleave_2_u32_simd,
    interleave_2_u32_simd,
    deinterleave_4_u32_simd,
    interleave_4_u32_simd
);
define_typed_kernels!(
    f32,
    f32s,
    deinterleave_2_f32_simd,
    interleave_2_f32_simd,
    deinterleave_4_f32_simd,
    interleave_4_f32_simd
);
define_typed_kernels!(
    f64,
    f64s,
    deinterleave_2_f64_simd,
    interleave_2_f64_simd,
    deinterleave_4_f64_simd,
    interleave_4_f64_simd
);

#[inline(always)]
fn deinterleave_3_blocked<T: Copy>(src: &[T], p0: &mut [T], p1: &mut [T], p2: &mut [T]) {
    let n = p0.len().min(p1.len()).min(p2.len()).min(src.len() / 3);
    let (s_chunks, s_rem) = src[..n * 3].as_chunks::<24>();
    let (c0, r0) = p0[..n].as_chunks_mut::<8>();
    let (c1, r1) = p1[..n].as_chunks_mut::<8>();
    let (c2, r2) = p2[..n].as_chunks_mut::<8>();
    for (((sc, d0), d1), d2) in s_chunks.iter().zip(c0).zip(c1).zip(c2) {
        for k in 0..8 {
            d0[k] = sc[k * 3];
            d1[k] = sc[k * 3 + 1];
            d2[k] = sc[k * 3 + 2];
        }
    }
    for (((sc, d0), d1), d2) in s_rem.as_chunks::<3>().0.iter().zip(r0).zip(r1).zip(r2) {
        *d0 = sc[0];
        *d1 = sc[1];
        *d2 = sc[2];
    }
}

#[inline(always)]
fn interleave_3_blocked<T: Copy>(p0: &[T], p1: &[T], p2: &[T], dst: &mut [T]) {
    let n = p0.len().min(p1.len()).min(p2.len()).min(dst.len() / 3);
    let (c0, r0) = p0[..n].as_chunks::<8>();
    let (c1, r1) = p1[..n].as_chunks::<8>();
    let (c2, r2) = p2[..n].as_chunks::<8>();
    let (d_chunks, d_rem) = dst[..n * 3].as_chunks_mut::<24>();
    for (((s0, s1), s2), dc) in c0.iter().zip(c1).zip(c2).zip(d_chunks) {
        for k in 0..8 {
            dc[k * 3] = s0[k];
            dc[k * 3 + 1] = s1[k];
            dc[k * 3 + 2] = s2[k];
        }
    }
    for (((&s0, &s1), &s2), dc) in r0.iter().zip(r1).zip(r2).zip(d_rem.as_chunks_mut::<3>().0) {
        dc[0] = s0;
        dc[1] = s1;
        dc[2] = s2;
    }
}

macro_rules! impl_tiff_simd_sample {
    ($ty:ty, $deint2:ident, $int2:ident, $deint4:ident, $int4:ident) => {
        impl TiffSimdSample for $ty {
            fn deinterleave_2(src: &[Self], p0: &mut [Self], p1: &mut [Self]) {
                dispatch!(Level::new(), simd => $deint2(simd, src, p0, p1));
            }

            fn deinterleave_3(src: &[Self], p0: &mut [Self], p1: &mut [Self], p2: &mut [Self]) {
                deinterleave_3_blocked(src, p0, p1, p2);
            }

            fn deinterleave_4(
                src: &[Self],
                p0: &mut [Self],
                p1: &mut [Self],
                p2: &mut [Self],
                p3: &mut [Self],
            ) {
                dispatch!(Level::new(), simd => $deint4(simd, src, p0, p1, p2, p3));
            }

            fn interleave_2(p0: &[Self], p1: &[Self], dst: &mut [Self]) {
                dispatch!(Level::new(), simd => $int2(simd, p0, p1, dst));
            }

            fn interleave_3(p0: &[Self], p1: &[Self], p2: &[Self], dst: &mut [Self]) {
                interleave_3_blocked(p0, p1, p2, dst);
            }

            fn interleave_4(
                p0: &[Self],
                p1: &[Self],
                p2: &[Self],
                p3: &[Self],
                dst: &mut [Self],
            ) {
                dispatch!(Level::new(), simd => $int4(simd, p0, p1, p2, p3, dst));
            }
        }
    };
}

impl_tiff_simd_sample!(
    u8,
    deinterleave_2_u8_simd,
    interleave_2_u8_simd,
    deinterleave_4_u8_simd,
    interleave_4_u8_simd
);
impl_tiff_simd_sample!(
    u16,
    deinterleave_2_u16_simd,
    interleave_2_u16_simd,
    deinterleave_4_u16_simd,
    interleave_4_u16_simd
);
impl_tiff_simd_sample!(
    u32,
    deinterleave_2_u32_simd,
    interleave_2_u32_simd,
    deinterleave_4_u32_simd,
    interleave_4_u32_simd
);
impl_tiff_simd_sample!(
    f32,
    deinterleave_2_f32_simd,
    interleave_2_f32_simd,
    deinterleave_4_f32_simd,
    interleave_4_f32_simd
);
impl_tiff_simd_sample!(
    f64,
    deinterleave_2_f64_simd,
    interleave_2_f64_simd,
    deinterleave_4_f64_simd,
    interleave_4_f64_simd
);

#[inline(always)]
fn invert_u8_simd<S: Simd>(simd: S, data: &mut [u8], max_val: u8) {
    let n = S::u8s::LEN;
    let v_max = S::u8s::splat(simd, max_val);
    let mut chunks = data.chunks_exact_mut(n);
    for chunk in &mut chunks {
        let v = S::u8s::from_slice(simd, chunk);
        (v_max - v.min(v_max)).store_slice(chunk);
    }
    for v in chunks.into_remainder() {
        *v = max_val.saturating_sub(*v);
    }
}

#[inline(always)]
fn invert_u16_simd<S: Simd>(simd: S, data: &mut [u16], max_val: u16) {
    let n = S::u16s::LEN;
    let v_max = S::u16s::splat(simd, max_val);
    let mut chunks = data.chunks_exact_mut(n);
    for chunk in &mut chunks {
        let v = S::u16s::from_slice(simd, chunk);
        (v_max - v.min(v_max)).store_slice(chunk);
    }
    for v in chunks.into_remainder() {
        *v = max_val.saturating_sub(*v);
    }
}

#[inline(always)]
fn invert_u32_simd<S: Simd>(simd: S, data: &mut [u32], max_val: u32) {
    let n = S::u32s::LEN;
    let v_max = S::u32s::splat(simd, max_val);
    let mut chunks = data.chunks_exact_mut(n);
    for chunk in &mut chunks {
        let v = S::u32s::from_slice(simd, chunk);
        (v_max - v.min(v_max)).store_slice(chunk);
    }
    for v in chunks.into_remainder() {
        *v = max_val.saturating_sub(*v);
    }
}

pub(crate) fn invert_white_is_zero_u8_chunk(data: &mut [u8], max_val: u8) {
    dispatch!(Level::new(), simd => invert_u8_simd(simd, data, max_val));
}

pub(crate) fn invert_white_is_zero_u16_chunk(data: &mut [u16], max_val: u16) {
    dispatch!(Level::new(), simd => invert_u16_simd(simd, data, max_val));
}

pub(crate) fn invert_white_is_zero_u32_chunk(data: &mut [u32], max_val: u32) {
    dispatch!(Level::new(), simd => invert_u32_simd(simd, data, max_val));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{deinterleave_planes, interleave_planes};

    fn check_roundtrip<T>(make_val: impl Fn(usize) -> T)
    where
        T: TiffSimdSample + PartialEq + core::fmt::Debug,
    {
        for spp in [1_usize, 2, 3, 4, 5] {
            for &pixels in &[0_usize, 1, 7, 15, 16, 17, 31, 32, 33, 65, 257, 70_000] {
                let w = pixels as u32;
                let h = if pixels == 0 { 0 } else { 1 };
                let src: Vec<T> = (0..pixels * spp).map(&make_val).collect();
                let planes = deinterleave_planes(w, h, spp, &src).unwrap();
                assert_eq!(planes.len(), spp);
                for (c, plane) in planes.iter().enumerate() {
                    let raw = plane.as_raw();
                    assert_eq!(raw.len(), pixels);
                    for (i, &v) in raw.iter().enumerate() {
                        assert_eq!(v, src[i * spp + c], "spp={spp} pixels={pixels} c={c} i={i}");
                    }
                }
                let back = interleave_planes(&planes);
                assert_eq!(back, src, "interleave roundtrip spp={spp} pixels={pixels}");
            }
        }
    }

    #[test]
    fn simd_interleave_and_deinterleave_match_scalar_for_all_types() {
        check_roundtrip(|i| ((i * 73 + 11) & 0xff) as u8);
        check_roundtrip(|i| ((i * 977 + 13) & 0xffff) as u16);
        check_roundtrip(|i| (i as u32).wrapping_mul(2654435761));
        check_roundtrip(|i| (i as f32) * 0.25 - 10.0);
        check_roundtrip(|i| (i as f64) * 0.125 - 5.0);
    }

    #[test]
    fn simd_invert_white_is_zero_matches_saturating_sub() {
        for &len in &[0_usize, 1, 15, 16, 17, 33, 65] {
            let max8 = 127_u8;
            let mut got8: Vec<u8> = (0..len).map(|i| ((i * 19) & 0xff) as u8).collect();
            let exp8: Vec<u8> = got8.iter().map(|&v| max8.saturating_sub(v)).collect();
            invert_white_is_zero_u8_chunk(&mut got8, max8);
            assert_eq!(got8, exp8);

            let max16 = 16_383_u16;
            let mut got16: Vec<u16> = (0..len).map(|i| ((i * 701) & 0x7fff) as u16).collect();
            let exp16: Vec<u16> = got16.iter().map(|&v| max16.saturating_sub(v)).collect();
            invert_white_is_zero_u16_chunk(&mut got16, max16);
            assert_eq!(got16, exp16);

            let max32 = 1_000_000_u32;
            let mut got32: Vec<u32> = (0..len).map(|i| (i as u32) * 50_000).collect();
            let exp32: Vec<u32> = got32.iter().map(|&v| max32.saturating_sub(v)).collect();
            invert_white_is_zero_u32_chunk(&mut got32, max32);
            assert_eq!(got32, exp32);
        }
    }
}
