use fearless_simd::{Bytes, Level, Select, Simd, SimdBase, dispatch, u8x16};

/// Unpacks 10-bit MSB-packed samples into `u16`, returning the number of
/// samples written by SIMD (caller handles any remaining tail).
#[inline]
pub(crate) fn unpack_10_msb_prefix(source: &[u8], target: &mut [u16]) -> usize {
    #[cfg(target_arch = "x86_64")]
    if let Some(n) = x86::unpack_10_msb(source, target) {
        return n;
    }
    let _ = (source, target);
    0
}

/// Unpacks 12-bit MSB-packed samples into `u16`, returning the number of
/// samples written by SIMD (caller handles any remaining tail).
#[inline]
pub(crate) fn unpack_12_msb_prefix(source: &[u8], target: &mut [u16]) -> usize {
    #[cfg(target_arch = "x86_64")]
    if let Some(n) = x86::unpack_12_msb(source, target) {
        return n;
    }
    let _ = (source, target);
    0
}

/// Unpacks 12-bit LSB-packed samples into `u16`, returning the number of
/// samples written by SIMD (caller handles any remaining tail).
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "used by 12-bit LSB unpacking tests and callers")
)]
#[inline]
pub(crate) fn unpack_12_lsb_prefix(source: &[u8], target: &mut [u16]) -> usize {
    #[cfg(target_arch = "x86_64")]
    if let Some(n) = x86::unpack_12_lsb(source, target) {
        return n;
    }
    let _ = (source, target);
    0
}

/// Unpacks 14-bit MSB-packed samples into `u16`, returning the number of
/// samples written by SIMD (caller handles any remaining tail).
#[inline]
pub(crate) fn unpack_14_msb_prefix(source: &[u8], target: &mut [u16]) -> usize {
    #[cfg(target_arch = "x86_64")]
    if let Some(n) = x86::unpack_14_msb(source, target) {
        return n;
    }
    let _ = (source, target);
    0
}

/// Unpacks 16-bit integer words from `source` (`target.len() * 2` bytes) into
/// `target`, optionally byte-swapping and masking.
#[inline]
pub(crate) fn unpack_u16_words(source: &[u8], target: &mut [u16], swap_bytes: bool, mask: u16) {
    debug_assert_eq!(source.len(), target.len() * 2);
    if !swap_bytes && mask == u16::MAX {
        bytemuck::cast_slice_mut(target).copy_from_slice(source);
        return;
    }
    match (swap_bytes, mask == u16::MAX) {
        (false, true) => unreachable!(),
        (false, false) => {
            dispatch!(Level::new(), simd => unpack_u16_words_simd::<_, false, true>(simd, source, target, mask));
        }
        (true, true) => {
            dispatch!(Level::new(), simd => unpack_u16_words_simd::<_, true, false>(simd, source, target, mask));
        }
        (true, false) => {
            dispatch!(Level::new(), simd => unpack_u16_words_simd::<_, true, true>(simd, source, target, mask));
        }
    }
}

#[inline(always)]
fn unpack_u16_words_simd<S: Simd, const SWAP: bool, const MASKED: bool>(
    simd: S,
    source: &[u8],
    target: &mut [u16],
    mask: u16,
) {
    let lanes = S::u16s::LEN;
    let mask_v = S::u16s::splat(simd, mask);
    let mut s_chunks = source.chunks_exact(lanes * 2);
    let mut d_chunks = target.chunks_exact_mut(lanes);

    for (s_chunk, d_chunk) in (&mut s_chunks).zip(&mut d_chunks) {
        let mut v: S::u16s = S::u8s::from_slice(simd, s_chunk).bitcast();
        if SWAP {
            v = (v << 8) | (v >> 8);
        }
        if MASKED {
            v &= mask_v;
        }
        v.store_slice(d_chunk);
    }

    for (d, s) in d_chunks
        .into_remainder()
        .iter_mut()
        .zip(s_chunks.remainder().as_chunks::<2>().0)
    {
        let raw = u16::from_ne_bytes(*s);
        let word = if SWAP { raw.swap_bytes() } else { raw };
        *d = if MASKED { word & mask } else { word };
    }
}

/// Reads `target.len()` 32-bit words from `source` with byte-swap.
#[inline]
pub(crate) fn read_u32_bswap(source: &[u8], target: &mut [u32]) {
    debug_assert_eq!(source.len(), target.len() * 4);
    dispatch!(Level::new(), simd => read_u32_bswap_simd(simd, source, target));
}

#[inline(always)]
fn read_u32_bswap_simd<S: Simd>(simd: S, source: &[u8], target: &mut [u32]) {
    let lanes = S::u32s::LEN;
    let bswap_block = u8x16::from_slice(
        simd,
        &[3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12],
    );
    let bswap_idx = S::u8s::block_splat(bswap_block);
    let mut s_chunks = source.chunks_exact(lanes * 4);
    let mut d_chunks = target.chunks_exact_mut(lanes);

    for (s_chunk, d_chunk) in (&mut s_chunks).zip(&mut d_chunks) {
        let swapped: S::u32s = S::u8s::from_slice(simd, s_chunk)
            .swizzle_dyn_within_blocks(bswap_idx)
            .bitcast();
        swapped.store_slice(d_chunk);
    }

    for (d, s) in d_chunks
        .into_remainder()
        .iter_mut()
        .zip(s_chunks.remainder().as_chunks::<4>().0)
    {
        *d = u32::from_ne_bytes(*s).swap_bytes();
    }
}

/// Reads `target.len()` 64-bit words from `source` with byte-swap.
#[inline]
pub(crate) fn read_u64_bswap(source: &[u8], target: &mut [u64]) {
    debug_assert_eq!(source.len(), target.len() * 8);
    dispatch!(Level::new(), simd => read_u64_bswap_simd(simd, source, target));
}

#[inline(always)]
fn read_u64_bswap_simd<S: Simd>(simd: S, source: &[u8], target: &mut [u64]) {
    let lanes = S::u64s::LEN;
    let bswap_block = u8x16::from_slice(
        simd,
        &[7, 6, 5, 4, 3, 2, 1, 0, 15, 14, 13, 12, 11, 10, 9, 8],
    );
    let bswap_idx = S::u8s::block_splat(bswap_block);
    let mut s_chunks = source.chunks_exact(lanes * 8);
    let mut d_chunks = target.chunks_exact_mut(lanes);

    for (s_chunk, d_chunk) in (&mut s_chunks).zip(&mut d_chunks) {
        let swapped: S::u64s = S::u8s::from_slice(simd, s_chunk)
            .swizzle_dyn_within_blocks(bswap_idx)
            .bitcast();
        swapped.store_slice(d_chunk);
    }

    for (d, s) in d_chunks
        .into_remainder()
        .iter_mut()
        .zip(s_chunks.remainder().as_chunks::<8>().0)
    {
        *d = u64::from_ne_bytes(*s).swap_bytes();
    }
}

/// Decodes IEEE-754 binary16 values from `source` into `f32` `target`,
/// returning the number of samples decoded by SIMD.
#[inline]
pub(crate) fn decode_fp16_prefix(source: &[u8], target: &mut [f32], swap_bytes: bool) -> usize {
    #[cfg(target_arch = "x86_64")]
    if let Some(n) = x86::decode_fp16(source, target, swap_bytes) {
        return n;
    }
    let _ = (source, target, swap_bytes);
    0
}

// ---------------------------------------------------------------------------
// Predictor kernels
// ---------------------------------------------------------------------------

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn undiff_u8(row: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    if x86::undiff_u8(row) {
        return;
    }
    let mut acc = 0_u8;
    for b in row {
        acc = acc.wrapping_add(*b);
        *b = acc;
    }
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn undiff_u8_rows(payload: &mut [u8], row_bytes: usize) {
    if row_bytes == 0 || payload.is_empty() {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if x86::undiff_u8_rows(payload, row_bytes) {
        return;
    }
    for row in payload.chunks_exact_mut(row_bytes) {
        let mut acc = 0_u8;
        for b in row {
            acc = acc.wrapping_add(*b);
            *b = acc;
        }
    }
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn diff_u8_rows(payload: &mut [u8], row_bytes: usize) {
    if row_bytes <= 1 || payload.is_empty() {
        return;
    }
    dispatch!(Level::new(), simd => {
        for row in payload.chunks_exact_mut(row_bytes) {
            diff_u8_simd(simd, row);
        }
    });
}

#[inline(always)]
fn diff_u8_simd<S: Simd>(simd: S, row: &mut [u8]) {
    let lanes = S::u8s::LEN;
    let mut i = row.len();
    while i > lanes {
        let start = i - lanes;
        let cur = S::u8s::from_slice(simd, &row[start..i]);
        let prev = S::u8s::from_slice(simd, &row[start - 1..i - 1]);
        (cur - prev).store_slice(&mut row[start..i]);
        i = start;
    }
    for j in (1..i).rev() {
        row[j] = row[j].wrapping_sub(row[j - 1]);
    }
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn undiff_u16(row: &mut [u8], swap_bytes: bool) {
    #[cfg(target_arch = "x86_64")]
    if x86::undiff_u16(row, swap_bytes) {
        return;
    }
    let mut acc = 0_u16;
    for chunk in row.as_chunks_mut::<2>().0 {
        let raw = u16::from_ne_bytes(*chunk);
        let v = if swap_bytes { raw.swap_bytes() } else { raw };
        acc = acc.wrapping_add(v);
        let out = if swap_bytes { acc.swap_bytes() } else { acc };
        *chunk = out.to_ne_bytes();
    }
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn undiff_u16_rows(payload: &mut [u8], row_bytes: usize, swap_bytes: bool) {
    if row_bytes == 0 || payload.is_empty() {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if x86::undiff_u16_rows(payload, row_bytes, swap_bytes) {
        return;
    }
    for row in payload.chunks_exact_mut(row_bytes) {
        let mut acc = 0_u16;
        for chunk in row.as_chunks_mut::<2>().0 {
            let raw = u16::from_ne_bytes(*chunk);
            let v = if swap_bytes { raw.swap_bytes() } else { raw };
            acc = acc.wrapping_add(v);
            let out = if swap_bytes { acc.swap_bytes() } else { acc };
            *chunk = out.to_ne_bytes();
        }
    }
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn diff_u16_rows(payload: &mut [u8], row_bytes: usize, swap_bytes: bool) {
    if row_bytes <= 2 || payload.is_empty() {
        return;
    }
    dispatch!(Level::new(), simd => {
        for row in payload.chunks_exact_mut(row_bytes) {
            diff_u16_simd(simd, row, swap_bytes);
        }
    });
}

#[inline(always)]
fn diff_u16_simd<S: Simd>(simd: S, row: &mut [u8], swap_bytes: bool) {
    let chunk_bytes = S::u16s::LEN * 2;
    let mut i = row.len() - (row.len() % 2);
    while i >= chunk_bytes + 2 {
        let start = i - chunk_bytes;
        let mut cur: S::u16s = S::u8s::from_slice(simd, &row[start..i]).bitcast();
        let mut prev: S::u16s = S::u8s::from_slice(simd, &row[start - 2..i - 2]).bitcast();
        if swap_bytes {
            cur = (cur << 8) | (cur >> 8);
            prev = (prev << 8) | (prev >> 8);
        }
        let mut diff = cur - prev;
        if swap_bytes {
            diff = (diff << 8) | (diff >> 8);
        }
        diff.to_bytes().store_slice(&mut row[start..i]);
        i = start;
    }
    for j in (2..i).step_by(2).rev() {
        let cur = u16::from_ne_bytes([row[j], row[j + 1]]);
        let prev = u16::from_ne_bytes([row[j - 2], row[j - 1]]);
        let (cur, prev) = if swap_bytes {
            (cur.swap_bytes(), prev.swap_bytes())
        } else {
            (cur, prev)
        };
        let d = cur.wrapping_sub(prev);
        let out = if swap_bytes { d.swap_bytes() } else { d };
        row[j..j + 2].copy_from_slice(&out.to_ne_bytes());
    }
    if i >= 2 && swap_bytes {
        // First sample is unchanged in value, already in target byte order.
    }
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn undiff_u32(row: &mut [u8], swap_bytes: bool) {
    #[cfg(target_arch = "x86_64")]
    if x86::undiff_u32(row, swap_bytes) {
        return;
    }
    let mut acc = 0_u32;
    for chunk in row.as_chunks_mut::<4>().0 {
        let raw = u32::from_ne_bytes(*chunk);
        let v = if swap_bytes { raw.swap_bytes() } else { raw };
        acc = acc.wrapping_add(v);
        let out = if swap_bytes { acc.swap_bytes() } else { acc };
        *chunk = out.to_ne_bytes();
    }
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn undiff_u32_rows(payload: &mut [u8], row_bytes: usize, swap_bytes: bool) {
    if row_bytes == 0 || payload.is_empty() {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if x86::undiff_u32_rows(payload, row_bytes, swap_bytes) {
        return;
    }
    for row in payload.chunks_exact_mut(row_bytes) {
        let mut acc = 0_u32;
        for chunk in row.as_chunks_mut::<4>().0 {
            let raw = u32::from_ne_bytes(*chunk);
            let v = if swap_bytes { raw.swap_bytes() } else { raw };
            acc = acc.wrapping_add(v);
            let out = if swap_bytes { acc.swap_bytes() } else { acc };
            *chunk = out.to_ne_bytes();
        }
    }
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn diff_u32_rows(payload: &mut [u8], row_bytes: usize, swap_bytes: bool) {
    if row_bytes <= 4 || payload.is_empty() {
        return;
    }
    if swap_bytes {
        dispatch!(Level::new(), simd => {
            for row in payload.chunks_exact_mut(row_bytes) {
                diff_u32_simd::<_, true>(simd, row);
            }
        });
    } else {
        dispatch!(Level::new(), simd => {
            for row in payload.chunks_exact_mut(row_bytes) {
                diff_u32_simd::<_, false>(simd, row);
            }
        });
    }
}

#[inline(always)]
fn diff_u32_simd<S: Simd, const SWAP: bool>(simd: S, row: &mut [u8]) {
    let chunk_bytes = S::u32s::LEN * 4;
    let bswap_block = u8x16::from_slice(
        simd,
        &[3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12],
    );
    let bswap_idx = S::u8s::block_splat(bswap_block);
    let mut i = row.len() - (row.len() % 4);
    while i >= chunk_bytes + 4 {
        let start = i - chunk_bytes;
        let cur_b = S::u8s::from_slice(simd, &row[start..i]);
        let prev_b = S::u8s::from_slice(simd, &row[start - 4..i - 4]);
        let (cur, prev): (S::u32s, S::u32s) = if SWAP {
            (
                cur_b.swizzle_dyn_within_blocks(bswap_idx).bitcast(),
                prev_b.swizzle_dyn_within_blocks(bswap_idx).bitcast(),
            )
        } else {
            (cur_b.bitcast(), prev_b.bitcast())
        };
        let diff_b = (cur - prev).to_bytes();
        let out_b = if SWAP {
            diff_b.swizzle_dyn_within_blocks(bswap_idx)
        } else {
            diff_b
        };
        out_b.store_slice(&mut row[start..i]);
        i = start;
    }
    for j in (4..i).step_by(4).rev() {
        let cur = u32::from_ne_bytes([row[j], row[j + 1], row[j + 2], row[j + 3]]);
        let prev = u32::from_ne_bytes([row[j - 4], row[j - 3], row[j - 2], row[j - 1]]);
        let (cur, prev) = if SWAP {
            (cur.swap_bytes(), prev.swap_bytes())
        } else {
            (cur, prev)
        };
        let d = cur.wrapping_sub(prev);
        let out = if SWAP { d.swap_bytes() } else { d };
        row[j..j + 4].copy_from_slice(&out.to_ne_bytes());
    }
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn undiff_u8_strided(row: &mut [u8], stride: usize) -> bool {
    #[cfg(target_arch = "x86_64")]
    if x86::undiff_u8_strided(row, stride) {
        return true;
    }
    let _ = (row, stride);
    false
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn undiff_u16_strided(row: &mut [u8], stride: usize, swap_bytes: bool) -> bool {
    #[cfg(target_arch = "x86_64")]
    if x86::undiff_u16_strided(row, stride, swap_bytes) {
        return true;
    }
    let _ = (row, stride, swap_bytes);
    false
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn diff_u8_strided(row: &mut [u8], stride: usize) {
    if row.len() <= stride {
        return;
    }
    dispatch!(Level::new(), simd => diff_u8_strided_simd(simd, row, stride));
}

#[inline(always)]
fn diff_u8_strided_simd<S: Simd>(simd: S, row: &mut [u8], stride: usize) {
    let lanes = S::u8s::LEN;
    let mut i = row.len();
    while i >= lanes + stride {
        let start = i - lanes;
        let cur = S::u8s::from_slice(simd, &row[start..i]);
        let prev = S::u8s::from_slice(simd, &row[start - stride..i - stride]);
        (cur - prev).store_slice(&mut row[start..i]);
        i = start;
    }
    for j in (stride..i).rev() {
        row[j] = row[j].wrapping_sub(row[j - stride]);
    }
}

#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn diff_u16_strided(row: &mut [u8], stride: usize, swap_bytes: bool) {
    let stride_bytes = stride * 2;
    if row.len() <= stride_bytes {
        return;
    }
    dispatch!(Level::new(), simd => diff_u16_strided_simd(simd, row, stride_bytes, swap_bytes));
}

#[inline(always)]
fn diff_u16_strided_simd<S: Simd>(simd: S, row: &mut [u8], stride_bytes: usize, swap_bytes: bool) {
    let chunk_bytes = S::u16s::LEN * 2;
    let mut i = row.len() - (row.len() % 2);
    while i >= chunk_bytes + stride_bytes {
        let start = i - chunk_bytes;
        let mut cur: S::u16s = S::u8s::from_slice(simd, &row[start..i]).bitcast();
        let mut prev: S::u16s =
            S::u8s::from_slice(simd, &row[start - stride_bytes..i - stride_bytes]).bitcast();
        if swap_bytes {
            cur = (cur << 8) | (cur >> 8);
            prev = (prev << 8) | (prev >> 8);
        }
        let mut diff = cur - prev;
        if swap_bytes {
            diff = (diff << 8) | (diff >> 8);
        }
        diff.to_bytes().store_slice(&mut row[start..i]);
        i = start;
    }
    for j in (stride_bytes..i).step_by(2).rev() {
        let cur = u16::from_ne_bytes([row[j], row[j + 1]]);
        let prev = u16::from_ne_bytes([row[j - stride_bytes], row[j - stride_bytes + 1]]);
        let (cur, prev) = if swap_bytes {
            (cur.swap_bytes(), prev.swap_bytes())
        } else {
            (cur, prev)
        };
        let d = cur.wrapping_sub(prev);
        let out = if swap_bytes { d.swap_bytes() } else { d };
        row[j..j + 2].copy_from_slice(&out.to_ne_bytes());
    }
}

/// Element-wise `out[i] = cur[i].wrapping_sub(prev[i])` using `fearless_simd`.
#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn sub_bytes_slice(cur: &[u8], prev: &[u8], out: &mut [u8]) {
    debug_assert_eq!(cur.len(), out.len());
    debug_assert!(prev.len() >= out.len());
    dispatch!(Level::new(), simd => sub_bytes_simd(simd, cur, &prev[..out.len()], out));
}

#[inline(always)]
fn sub_bytes_simd<S: Simd>(simd: S, cur: &[u8], prev: &[u8], out: &mut [u8]) {
    let lanes = S::u8s::LEN;
    let mut c_chunks = cur.chunks_exact(lanes);
    let mut p_chunks = prev.chunks_exact(lanes);
    let mut o_chunks = out.chunks_exact_mut(lanes);
    for ((c, p), o) in (&mut c_chunks).zip(&mut p_chunks).zip(&mut o_chunks) {
        let cv = S::u8s::from_slice(simd, c);
        let pv = S::u8s::from_slice(simd, p);
        (cv - pv).store_slice(o);
    }
    for ((o, &c), &p) in o_chunks
        .into_remainder()
        .iter_mut()
        .zip(c_chunks.remainder())
        .zip(p_chunks.remainder())
    {
        *o = c.wrapping_sub(p);
    }
}

/// Un-shuffles 2 byte planes (`width` bytes each) into interleaved 2-byte
/// samples in `out`.
#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn unshuffle_bytes_2(planes: &[u8], out: &mut [u8], width: usize, little: bool) {
    debug_assert_eq!(planes.len(), width * 2);
    debug_assert_eq!(out.len(), width * 2);
    dispatch!(Level::new(), simd => unshuffle_bytes_2_simd(simd, planes, out, width, little));
}

#[inline(always)]
fn unshuffle_bytes_2_simd<S: Simd>(
    simd: S,
    planes: &[u8],
    out: &mut [u8],
    width: usize,
    little: bool,
) {
    let (p0, p1) = planes.split_at(width);
    let (first, second) = if little { (p1, p0) } else { (p0, p1) };
    let lanes = S::u8s::LEN;
    let mut f_chunks = first.chunks_exact(lanes);
    let mut s_chunks = second.chunks_exact(lanes);
    let mut o_chunks = out.chunks_exact_mut(lanes * 2);

    for ((fc, sc), oc) in (&mut f_chunks).zip(&mut s_chunks).zip(&mut o_chunks) {
        let fv = S::u8s::from_slice(simd, fc);
        let sv = S::u8s::from_slice(simd, sc);
        let (lo, hi) = fv.interleave(sv);
        let (o_lo, o_hi) = oc.split_at_mut(lanes);
        lo.store_slice(o_lo);
        hi.store_slice(o_hi);
    }

    for (dst, (&a, &b)) in o_chunks
        .into_remainder()
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(f_chunks.remainder().iter().zip(s_chunks.remainder()))
    {
        *dst = [a, b];
    }
}

/// Shuffles interleaved 2-byte samples in `src` into 2 byte planes (`width`
/// bytes each).
#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn shuffle_bytes_2(src: &[u8], planes: &mut [u8], width: usize, little: bool) {
    debug_assert_eq!(src.len(), width * 2);
    debug_assert_eq!(planes.len(), width * 2);
    dispatch!(Level::new(), simd => shuffle_bytes_2_simd(simd, src, planes, width, little));
}

#[inline(always)]
fn shuffle_bytes_2_simd<S: Simd>(
    simd: S,
    src: &[u8],
    planes: &mut [u8],
    width: usize,
    little: bool,
) {
    let (p0, p1) = planes.split_at_mut(width);
    let (first, second) = if little { (p1, p0) } else { (p0, p1) };
    let lanes = S::u8s::LEN;
    let mut s_chunks = src.chunks_exact(lanes * 2);
    let mut f_chunks = first.chunks_exact_mut(lanes);
    let mut sec_chunks = second.chunks_exact_mut(lanes);

    for ((sc, fc), secc) in (&mut s_chunks).zip(&mut f_chunks).zip(&mut sec_chunks) {
        let (s_lo, s_hi) = sc.split_at(lanes);
        let v_lo = S::u8s::from_slice(simd, s_lo);
        let v_hi = S::u8s::from_slice(simd, s_hi);
        let (evens, odds) = v_lo.deinterleave(v_hi);
        evens.store_slice(fc);
        odds.store_slice(secc);
    }

    for ((f, s), pair) in f_chunks
        .into_remainder()
        .iter_mut()
        .zip(sec_chunks.into_remainder())
        .zip(s_chunks.remainder().as_chunks::<2>().0)
    {
        *f = pair[0];
        *s = pair[1];
    }
}

/// Un-shuffles 4 byte planes (`width` bytes each) into interleaved 4-byte
/// samples in `out`.
#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn unshuffle_bytes_4(planes: &[u8], out: &mut [u8], width: usize, little: bool) {
    debug_assert_eq!(planes.len(), width * 4);
    debug_assert_eq!(out.len(), width * 4);
    dispatch!(Level::new(), simd => unshuffle_bytes_4_simd(simd, planes, out, width, little));
}

#[inline(always)]
fn unshuffle_bytes_4_simd<S: Simd>(
    simd: S,
    planes: &[u8],
    out: &mut [u8],
    width: usize,
    little: bool,
) {
    let (p0, rest) = planes.split_at(width);
    let (p1, rest) = rest.split_at(width);
    let (p2, p3) = rest.split_at(width);
    let (b0, b1, b2, b3) = if little {
        (p3, p2, p1, p0)
    } else {
        (p0, p1, p2, p3)
    };

    let lanes = S::u8s::LEN;
    let mut c0 = b0.chunks_exact(lanes);
    let mut c1 = b1.chunks_exact(lanes);
    let mut c2 = b2.chunks_exact(lanes);
    let mut c3 = b3.chunks_exact(lanes);
    let mut oc = out.chunks_exact_mut(lanes * 4);

    for ((((s0, s1), s2), s3), o) in (&mut c0)
        .zip(&mut c1)
        .zip(&mut c2)
        .zip(&mut c3)
        .zip(&mut oc)
    {
        let v0 = S::u8s::from_slice(simd, s0);
        let v1 = S::u8s::from_slice(simd, s1);
        let v2 = S::u8s::from_slice(simd, s2);
        let v3 = S::u8s::from_slice(simd, s3);
        let (t01_lo, t01_hi) = v0.interleave(v1);
        let (t23_lo, t23_hi) = v2.interleave(v3);
        let (o0, o1) = t01_lo
            .bitcast::<S::u16s>()
            .interleave(t23_lo.bitcast::<S::u16s>());
        let (o2, o3) = t01_hi
            .bitcast::<S::u16s>()
            .interleave(t23_hi.bitcast::<S::u16s>());
        let (o_01, o_23) = o.split_at_mut(lanes * 2);
        let (o_0, o_1) = o_01.split_at_mut(lanes);
        let (o_2, o_3) = o_23.split_at_mut(lanes);
        o0.to_bytes().store_slice(o_0);
        o1.to_bytes().store_slice(o_1);
        o2.to_bytes().store_slice(o_2);
        o3.to_bytes().store_slice(o_3);
    }

    for (dst, (((&a, &b), &c), &d)) in oc.into_remainder().as_chunks_mut::<4>().0.iter_mut().zip(
        c0.remainder()
            .iter()
            .zip(c1.remainder())
            .zip(c2.remainder())
            .zip(c3.remainder()),
    ) {
        *dst = [a, b, c, d];
    }
}

/// Shuffles interleaved 4-byte samples in `src` into 4 byte planes (`width`
/// bytes each).
#[allow(dead_code, reason = "used when predictor-enabled codecs are compiled")]
#[inline]
pub(crate) fn shuffle_bytes_4(src: &[u8], planes: &mut [u8], width: usize, little: bool) {
    debug_assert_eq!(src.len(), width * 4);
    debug_assert_eq!(planes.len(), width * 4);
    dispatch!(Level::new(), simd => shuffle_bytes_4_simd(simd, src, planes, width, little));
}

#[inline(always)]
fn shuffle_bytes_4_simd<S: Simd>(
    simd: S,
    src: &[u8],
    planes: &mut [u8],
    width: usize,
    little: bool,
) {
    let (p0, rest) = planes.split_at_mut(width);
    let (p1, rest) = rest.split_at_mut(width);
    let (p2, p3) = rest.split_at_mut(width);
    let (b0, b1, b2, b3) = if little {
        (p3, p2, p1, p0)
    } else {
        (p0, p1, p2, p3)
    };

    let lanes = S::u8s::LEN;
    let mut sc = src.chunks_exact(lanes * 4);
    let mut c0 = b0.chunks_exact_mut(lanes);
    let mut c1 = b1.chunks_exact_mut(lanes);
    let mut c2 = b2.chunks_exact_mut(lanes);
    let mut c3 = b3.chunks_exact_mut(lanes);

    for (s, (((d0, d1), d2), d3)) in (&mut sc).zip((&mut c0).zip(&mut c1).zip(&mut c2).zip(&mut c3))
    {
        let (s_01, s_23) = s.split_at(lanes * 2);
        let (s_0, s_1) = s_01.split_at(lanes);
        let (s_2, s_3) = s_23.split_at(lanes);
        let v0: S::u16s = S::u8s::from_slice(simd, s_0).bitcast();
        let v1: S::u16s = S::u8s::from_slice(simd, s_1).bitcast();
        let v2: S::u16s = S::u8s::from_slice(simd, s_2).bitcast();
        let v3: S::u16s = S::u8s::from_slice(simd, s_3).bitcast();
        let (a0, a1) = v0.deinterleave(v1);
        let (a2, a3) = v2.deinterleave(v3);
        let (r0, r1) = a0.to_bytes().deinterleave(a2.to_bytes());
        let (r2, r3) = a1.to_bytes().deinterleave(a3.to_bytes());
        r0.store_slice(d0);
        r1.store_slice(d1);
        r2.store_slice(d2);
        r3.store_slice(d3);
    }

    for ((((d0, d1), d2), d3), s) in c0
        .into_remainder()
        .iter_mut()
        .zip(c1.into_remainder())
        .zip(c2.into_remainder())
        .zip(c3.into_remainder())
        .zip(sc.remainder().as_chunks::<4>().0)
    {
        *d0 = s[0];
        *d1 = s[1];
        *d2 = s[2];
        *d3 = s[3];
    }
}

/// Scans `entropy[start..chunk_end]` for `0xFF` bytes using portable SIMD,
/// unstuffing `0xFF 0x00` into `dst` and stopping before any real JPEG marker
/// or dangling `0xFF`. Returns `(out_pos, stopped)`.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "used by ljpeg when all-codecs or feature-enabled")
)]
#[inline]
pub(crate) fn unstuff_entropy_chunk(
    entropy: &[u8],
    start: usize,
    chunk_end: usize,
    dst: &mut [u8],
) -> (usize, bool) {
    dispatch!(Level::new(), simd => unstuff_entropy_chunk_simd(simd, entropy, start, chunk_end, dst))
}

#[inline(always)]
fn unstuff_entropy_chunk_simd<S: Simd>(
    simd: S,
    entropy: &[u8],
    start: usize,
    chunk_end: usize,
    dst: &mut [u8],
) -> (usize, bool) {
    const MARKER_PREFIX: u8 = 0xFF;
    let skip_first = start > 0 && entropy[start - 1] == MARKER_PREFIX && entropy[start] == 0;
    let mut pos = start + usize::from(skip_first);
    let mut out_pos = 0_usize;
    let mut stopped = false;

    let lanes = S::u8s::LEN;
    let v_ff = S::u8s::splat(simd, MARKER_PREFIX);
    let v_zero = S::u8s::splat(simd, 0);
    let wlen = S::u64s::LEN;

    while pos + lanes <= chunk_end {
        let v = S::u8s::from_slice(simd, &entropy[pos..pos + lanes]);
        let eq = v.simd_eq(v_ff);
        let words: S::u64s = eq.select(v_ff, v_zero).bitcast();
        let mut buf = [0_u64; 8];
        words.store_slice(&mut buf[..wlen]);
        let mut any = 0_u64;
        for &w in &buf[..wlen] {
            any |= w;
        }
        if any == 0 {
            v.store_slice(&mut dst[out_pos..out_pos + lanes]);
            out_pos += lanes;
            pos += lanes;
        } else {
            let ff_offset = if cfg!(target_endian = "little") {
                let mut found = lanes;
                for (k, &w) in buf[..wlen].iter().enumerate() {
                    if w != 0 {
                        found = k * 8 + ((w.trailing_zeros() as usize) >> 3);
                        break;
                    }
                }
                found
            } else {
                entropy[pos..pos + lanes]
                    .iter()
                    .position(|&b| b == MARKER_PREFIX)
                    .unwrap_or(lanes)
            };
            dst[out_pos..out_pos + ff_offset].copy_from_slice(&entropy[pos..pos + ff_offset]);
            let ff_pos = pos + ff_offset;
            if entropy.get(ff_pos + 1) == Some(&0) {
                dst[out_pos + ff_offset] = MARKER_PREFIX;
                out_pos += ff_offset + 1;
                pos = ff_pos + 2;
            } else {
                out_pos += ff_offset;
                stopped = true;
                break;
            }
        }
    }

    if !stopped {
        while pos + 8 <= chunk_end {
            let bytes: [u8; 8] = entropy[pos..pos + 8]
                .try_into()
                .expect("eight-byte unstuff window is in bounds");
            dst[out_pos..out_pos + 8].copy_from_slice(&bytes);
            let word = u64::from_le_bytes(bytes);
            let has_ff = (!word).wrapping_sub(0x0101_0101_0101_0101) & word & 0x8080_8080_8080_8080;
            if has_ff == 0 {
                out_pos += 8;
                pos += 8;
            } else {
                let ff_offset = (has_ff.trailing_zeros() as usize) >> 3;
                let ff_pos = pos + ff_offset;
                if entropy.get(ff_pos + 1) == Some(&0) {
                    out_pos += ff_offset + 1;
                    pos = ff_pos + 2;
                } else {
                    out_pos += ff_offset;
                    stopped = true;
                    break;
                }
            }
        }
    }

    if !stopped {
        while pos < chunk_end {
            let byte = entropy[pos];
            if byte != MARKER_PREFIX {
                dst[out_pos] = byte;
                out_pos += 1;
                pos += 1;
            } else if entropy.get(pos + 1) == Some(&0) {
                dst[out_pos] = MARKER_PREFIX;
                out_pos += 1;
                pos += 2;
            } else {
                stopped = true;
                break;
            }
        }
    }

    (out_pos, stopped)
}

#[cfg(target_arch = "x86_64")]
#[allow(
    unsafe_code,
    reason = "x86_64 AVX2/SSSE3/F16C intrinsics for byte-shuffle bit unpacking, Hillis-Steele prefix sums, and hardware fp16"
)]
mod x86 {
    use std::arch::x86_64::*;

    #[inline]
    pub(super) fn unpack_10_msb(source: &[u8], target: &mut [u16]) -> Option<usize> {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified via `is_x86_feature_detected!("avx2")`.
            return Some(unsafe { unpack_10_msb_avx2(source, target) });
        }
        None
    }

    #[inline]
    pub(super) fn unpack_12_msb(source: &[u8], target: &mut [u16]) -> Option<usize> {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified via `is_x86_feature_detected!("avx2")`.
            return Some(unsafe { unpack_12_msb_avx2(source, target) });
        }
        None
    }

    #[inline]
    pub(super) fn unpack_12_lsb(source: &[u8], target: &mut [u16]) -> Option<usize> {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified via `is_x86_feature_detected!("avx2")`.
            return Some(unsafe { unpack_12_lsb_avx2(source, target) });
        }
        None
    }

    #[inline]
    pub(super) fn unpack_14_msb(source: &[u8], target: &mut [u16]) -> Option<usize> {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified via `is_x86_feature_detected!("avx2")`.
            return Some(unsafe { unpack_14_msb_avx2(source, target) });
        }
        None
    }

    #[inline]
    pub(super) fn decode_fp16(
        source: &[u8],
        target: &mut [f32],
        swap_bytes: bool,
    ) -> Option<usize> {
        if std::arch::is_x86_feature_detected!("f16c")
            && std::arch::is_x86_feature_detected!("avx")
            && std::arch::is_x86_feature_detected!("ssse3")
        {
            // SAFETY: F16C, AVX, and SSSE3 are verified via
            // `is_x86_feature_detected!`.
            return Some(unsafe { decode_fp16_f16c(source, target, swap_bytes) });
        }
        None
    }

    #[inline]
    pub(super) fn undiff_u8_rows(payload: &mut [u8], row_bytes: usize) -> bool {
        if std::arch::is_x86_feature_detected!("avx2") {
            for row in payload.chunks_exact_mut(row_bytes) {
                // SAFETY: AVX2 is verified via
                // `is_x86_feature_detected!("avx2")`.
                unsafe { undiff_u8_avx2(row) };
            }
            return true;
        }
        false
    }

    #[inline]
    pub(super) fn undiff_u16_rows(payload: &mut [u8], row_bytes: usize, swap_bytes: bool) -> bool {
        if std::arch::is_x86_feature_detected!("avx2") {
            for row in payload.chunks_exact_mut(row_bytes) {
                // SAFETY: AVX2 is verified via
                // `is_x86_feature_detected!("avx2")`.
                unsafe { undiff_u16_avx2(row, swap_bytes) };
            }
            return true;
        }
        false
    }

    #[inline]
    pub(super) fn undiff_u32_rows(payload: &mut [u8], row_bytes: usize, swap_bytes: bool) -> bool {
        if std::arch::is_x86_feature_detected!("avx2") {
            for row in payload.chunks_exact_mut(row_bytes) {
                // SAFETY: AVX2 is verified via
                // `is_x86_feature_detected!("avx2")`.
                unsafe { undiff_u32_avx2(row, swap_bytes) };
            }
            return true;
        }
        false
    }

    #[inline]
    pub(super) fn undiff_u8(row: &mut [u8]) -> bool {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified via `is_x86_feature_detected!("avx2")`.
            unsafe { undiff_u8_avx2(row) };
            return true;
        }
        false
    }

    #[inline]
    pub(super) fn undiff_u16(row: &mut [u8], swap_bytes: bool) -> bool {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified via `is_x86_feature_detected!("avx2")`.
            unsafe { undiff_u16_avx2(row, swap_bytes) };
            return true;
        }
        false
    }

    #[inline]
    pub(super) fn undiff_u32(row: &mut [u8], swap_bytes: bool) -> bool {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is verified via `is_x86_feature_detected!("avx2")`.
            unsafe { undiff_u32_avx2(row, swap_bytes) };
            return true;
        }
        false
    }

    #[inline]
    pub(super) fn undiff_u8_strided(row: &mut [u8], stride: usize) -> bool {
        if std::arch::is_x86_feature_detected!("ssse3") {
            match stride {
                2 => {
                    // SAFETY: SSSE3 is verified via
                    // `is_x86_feature_detected!("ssse3")`.
                    unsafe { undiff_u8_stride2_ssse3(row) };
                    return true;
                }
                3 => {
                    // SAFETY: SSSE3 is verified via
                    // `is_x86_feature_detected!("ssse3")`.
                    unsafe { undiff_u8_stride3_ssse3(row) };
                    return true;
                }
                4 => {
                    // SAFETY: SSSE3 is verified via
                    // `is_x86_feature_detected!("ssse3")`.
                    unsafe { undiff_u8_stride4_ssse3(row) };
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    #[inline]
    pub(super) fn undiff_u16_strided(row: &mut [u8], stride: usize, swap_bytes: bool) -> bool {
        if !swap_bytes && std::arch::is_x86_feature_detected!("ssse3") {
            match stride {
                2 => {
                    // SAFETY: SSSE3 is verified via
                    // `is_x86_feature_detected!("ssse3")`.
                    unsafe { undiff_u16_stride2_ssse3(row) };
                    return true;
                }
                3 => {
                    // SAFETY: SSSE3 is verified via
                    // `is_x86_feature_detected!("ssse3")`.
                    unsafe { undiff_u16_stride3_ssse3(row) };
                    return true;
                }
                4 => {
                    // SAFETY: SSSE3 is verified via
                    // `is_x86_feature_detected!("ssse3")`.
                    unsafe { undiff_u16_stride4_ssse3(row) };
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn unpack_12_msb_avx2(source: &[u8], target: &mut [u16]) -> usize {
        let mut si = 0_usize;
        let mut di = 0_usize;
        let s_len = source.len();
        let d_len = target.len();
        let src = source.as_ptr();
        let dst = target.as_mut_ptr();

        let shuf = _mm256_setr_epi8(
            1, 0, 2, 1, 4, 3, 5, 4, 7, 6, 8, 7, 10, 9, 11, 10, 1, 0, 2, 1, 4, 3, 5, 4, 7, 6, 8, 7,
            10, 9, 11, 10,
        );
        let mask_0fff = _mm256_set1_epi16(0x0fff_u16 as i16);

        while si + 28 <= s_len && di + 16 <= d_len {
            // SAFETY: loop bounds guarantee `si + 28 <= s_len` and `di + 16 <=
            // d_len`.
            unsafe {
                let lo = _mm_loadu_si128(src.add(si).cast());
                let hi = _mm_loadu_si128(src.add(si + 12).cast());
                let v = _mm256_set_m128i(hi, lo);
                let s = _mm256_shuffle_epi8(v, shuf);
                let even = _mm256_srli_epi16(s, 4);
                let odd = _mm256_and_si256(s, mask_0fff);
                let out = _mm256_blend_epi16(even, odd, 0xAA);
                _mm256_storeu_si256(dst.add(di).cast(), out);
            }
            si += 24;
            di += 16;
        }
        di
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn unpack_12_lsb_avx2(source: &[u8], target: &mut [u16]) -> usize {
        let mut si = 0_usize;
        let mut di = 0_usize;
        let s_len = source.len();
        let d_len = target.len();
        let src = source.as_ptr();
        let dst = target.as_mut_ptr();

        let shuf = _mm256_setr_epi8(
            0, 1, 1, 2, 3, 4, 4, 5, 6, 7, 7, 8, 9, 10, 10, 11, 0, 1, 1, 2, 3, 4, 4, 5, 6, 7, 7, 8,
            9, 10, 10, 11,
        );
        let mask_0fff = _mm256_set1_epi16(0x0fff_u16 as i16);

        while si + 28 <= s_len && di + 16 <= d_len {
            // SAFETY: loop bounds guarantee `si + 28 <= s_len` and `di + 16 <=
            // d_len`.
            unsafe {
                let lo = _mm_loadu_si128(src.add(si).cast());
                let hi = _mm_loadu_si128(src.add(si + 12).cast());
                let v = _mm256_set_m128i(hi, lo);
                let s = _mm256_shuffle_epi8(v, shuf);
                let even = _mm256_and_si256(s, mask_0fff);
                let odd = _mm256_srli_epi16(s, 4);
                let out = _mm256_blend_epi16(even, odd, 0xAA);
                _mm256_storeu_si256(dst.add(di).cast(), out);
            }
            si += 24;
            di += 16;
        }
        di
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn unpack_10_msb_avx2(source: &[u8], target: &mut [u16]) -> usize {
        let mut si = 0_usize;
        let mut di = 0_usize;
        let s_len = source.len();
        let d_len = target.len();
        let src = source.as_ptr();
        let dst = target.as_mut_ptr();

        let shuf = _mm256_setr_epi8(
            1, 0, 2, 1, 3, 2, 4, 3, 6, 5, 7, 6, 8, 7, 9, 8, 1, 0, 2, 1, 3, 2, 4, 3, 6, 5, 7, 6, 8,
            7, 9, 8,
        );
        let mul = _mm256_setr_epi16(
            1 << 10,
            1 << 12,
            1 << 14,
            0,
            1 << 10,
            1 << 12,
            1 << 14,
            0,
            1 << 10,
            1 << 12,
            1 << 14,
            0,
            1 << 10,
            1 << 12,
            1 << 14,
            0,
        );
        let mask_03ff = _mm256_set1_epi16(0x03ff_u16 as i16);

        while si + 26 <= s_len && di + 16 <= d_len {
            // SAFETY: loop bounds guarantee `si + 26 <= s_len` and `di + 16 <=
            // d_len`.
            unsafe {
                let lo = _mm_loadu_si128(src.add(si).cast());
                let hi = _mm_loadu_si128(src.add(si + 10).cast());
                let v = _mm256_set_m128i(hi, lo);
                let s = _mm256_shuffle_epi8(v, shuf);
                let shifted = _mm256_mulhi_epu16(s, mul);
                let merged = _mm256_blend_epi16(shifted, s, 0x88);
                let out = _mm256_and_si256(merged, mask_03ff);
                _mm256_storeu_si256(dst.add(di).cast(), out);
            }
            si += 20;
            di += 16;
        }
        di
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn unpack_14_msb_avx2(source: &[u8], target: &mut [u16]) -> usize {
        let mut si = 0_usize;
        let mut di = 0_usize;
        let s_len = source.len();
        let d_len = target.len();
        let src = source.as_ptr();
        let dst = target.as_mut_ptr();

        let shuf = _mm256_setr_epi8(
            1, 0, -1, -1, 3, 2, 1, -1, 5, 4, 3, -1, 6, 5, -1, -1, 1, 0, -1, -1, 3, 2, 1, -1, 5, 4,
            3, -1, 6, 5, -1, -1,
        );
        let shifts = _mm256_setr_epi32(2, 4, 6, 0, 2, 4, 6, 0);
        let mask_3fff = _mm256_set1_epi32(0x3fff);

        while si + 29 <= s_len && di + 16 <= d_len {
            // SAFETY: loop bounds guarantee `si + 29 <= s_len` and `di + 16 <=
            // d_len`.
            unsafe {
                let c0 = _mm_loadl_epi64(src.add(si).cast());
                let c1 = _mm_loadl_epi64(src.add(si + 7).cast());
                let c2 = _mm_loadl_epi64(src.add(si + 14).cast());
                let c3 = _mm_loadl_epi64(src.add(si + 21).cast());
                let v0 = _mm256_set_m128i(c2, c0);
                let v1 = _mm256_set_m128i(c3, c1);
                let s0 = _mm256_shuffle_epi8(v0, shuf);
                let s1 = _mm256_shuffle_epi8(v1, shuf);
                let r0 = _mm256_and_si256(_mm256_srlv_epi32(s0, shifts), mask_3fff);
                let r1 = _mm256_and_si256(_mm256_srlv_epi32(s1, shifts), mask_3fff);
                let out = _mm256_packus_epi32(r0, r1);
                _mm256_storeu_si256(dst.add(di).cast(), out);
            }
            si += 28;
            di += 16;
        }
        di
    }

    #[target_feature(enable = "f16c,avx,ssse3")]
    pub(super) unsafe fn decode_fp16_f16c(
        source: &[u8],
        target: &mut [f32],
        swap_bytes: bool,
    ) -> usize {
        let count = (source.len() / 16).min(target.len() / 8) * 8;
        let src = source.as_ptr();
        let dst = target.as_mut_ptr();
        let bswap = _mm_setr_epi8(1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14);
        let mut i = 0_usize;
        while i + 8 <= count {
            // SAFETY: `i + 8 <= count` ensures `i*2 + 16 <= source.len()` and
            // `i + 8 <= target.len()`.
            unsafe {
                let mut v = _mm_loadu_si128(src.add(i * 2).cast());
                if swap_bytes {
                    v = _mm_shuffle_epi8(v, bswap);
                }
                let f = _mm256_cvtph_ps(v);
                _mm256_storeu_ps(dst.add(i), f);
            }
            i += 8;
        }
        count
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn undiff_u8_avx2(row: &mut [u8]) {
        let len = row.len();
        let ptr = row.as_mut_ptr();
        let mut carry = _mm256_setzero_si256();
        let bcast_15 = _mm_set1_epi8(15);
        let mut i = 0_usize;
        while i + 32 <= len {
            // SAFETY: `i + 32 <= len` bounds the 32-byte load and store.
            unsafe {
                let mut v = _mm256_loadu_si256(ptr.add(i).cast());
                v = _mm256_add_epi8(v, _mm256_slli_si256::<1>(v));
                v = _mm256_add_epi8(v, _mm256_slli_si256::<2>(v));
                v = _mm256_add_epi8(v, _mm256_slli_si256::<4>(v));
                v = _mm256_add_epi8(v, _mm256_slli_si256::<8>(v));
                let lo15 = _mm_shuffle_epi8(_mm256_castsi256_si128(v), bcast_15);
                let cross = _mm256_set_m128i(lo15, _mm_setzero_si128());
                v = _mm256_add_epi8(v, cross);
                v = _mm256_add_epi8(v, carry);
                _mm256_storeu_si256(ptr.add(i).cast(), v);
                let hi15 = _mm_shuffle_epi8(_mm256_extracti128_si256::<1>(v), bcast_15);
                carry = _mm256_set_m128i(hi15, hi15);
            }
            i += 32;
        }
        let mut acc = if i > 0 { row[i - 1] } else { 0 };
        for b in &mut row[i..] {
            acc = acc.wrapping_add(*b);
            *b = acc;
        }
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn undiff_u16_avx2(row: &mut [u8], swap_bytes: bool) {
        let len = row.len() - (row.len() % 2);
        let ptr = row.as_mut_ptr();
        let mut carry = _mm256_setzero_si256();
        let bswap16 = _mm256_setr_epi8(
            1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14, 1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11,
            10, 13, 12, 15, 14,
        );
        let bcast_7 = _mm_setr_epi8(
            14, 15, 14, 15, 14, 15, 14, 15, 14, 15, 14, 15, 14, 15, 14, 15,
        );
        let mut i = 0_usize;
        while i + 32 <= len {
            // SAFETY: `i + 32 <= len` bounds the 32-byte load and store.
            unsafe {
                let mut v = _mm256_loadu_si256(ptr.add(i).cast());
                if swap_bytes {
                    v = _mm256_shuffle_epi8(v, bswap16);
                }
                v = _mm256_add_epi16(v, _mm256_slli_si256::<2>(v));
                v = _mm256_add_epi16(v, _mm256_slli_si256::<4>(v));
                v = _mm256_add_epi16(v, _mm256_slli_si256::<8>(v));
                let lo7 = _mm_shuffle_epi8(_mm256_castsi256_si128(v), bcast_7);
                let cross = _mm256_set_m128i(lo7, _mm_setzero_si128());
                v = _mm256_add_epi16(v, cross);
                v = _mm256_add_epi16(v, carry);
                let hi7 = _mm_shuffle_epi8(_mm256_extracti128_si256::<1>(v), bcast_7);
                carry = _mm256_set_m128i(hi7, hi7);
                if swap_bytes {
                    v = _mm256_shuffle_epi8(v, bswap16);
                }
                _mm256_storeu_si256(ptr.add(i).cast(), v);
            }
            i += 32;
        }
        let mut acc = if i >= 2 {
            let raw = u16::from_ne_bytes([row[i - 2], row[i - 1]]);
            if swap_bytes { raw.swap_bytes() } else { raw }
        } else {
            0
        };
        for chunk in row[i..len].as_chunks_mut::<2>().0 {
            let raw = u16::from_ne_bytes(*chunk);
            let v = if swap_bytes { raw.swap_bytes() } else { raw };
            acc = acc.wrapping_add(v);
            let out = if swap_bytes { acc.swap_bytes() } else { acc };
            *chunk = out.to_ne_bytes();
        }
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn undiff_u32_avx2(row: &mut [u8], swap_bytes: bool) {
        let len = row.len() - (row.len() % 4);
        let ptr = row.as_mut_ptr();
        let mut carry = _mm256_setzero_si256();
        let bswap32 = _mm256_setr_epi8(
            3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12, 3, 2, 1, 0, 7, 6, 5, 4, 11, 10,
            9, 8, 15, 14, 13, 12,
        );
        let mut i = 0_usize;
        while i + 32 <= len {
            // SAFETY: `i + 32 <= len` bounds the 32-byte load and store.
            unsafe {
                let mut v = _mm256_loadu_si256(ptr.add(i).cast());
                if swap_bytes {
                    v = _mm256_shuffle_epi8(v, bswap32);
                }
                v = _mm256_add_epi32(v, _mm256_slli_si256::<4>(v));
                v = _mm256_add_epi32(v, _mm256_slli_si256::<8>(v));
                let lo3 = _mm_shuffle_epi32::<0xff>(_mm256_castsi256_si128(v));
                let cross = _mm256_set_m128i(lo3, _mm_setzero_si128());
                v = _mm256_add_epi32(v, cross);
                v = _mm256_add_epi32(v, carry);
                let hi3 = _mm_shuffle_epi32::<0xff>(_mm256_extracti128_si256::<1>(v));
                carry = _mm256_set_m128i(hi3, hi3);
                if swap_bytes {
                    v = _mm256_shuffle_epi8(v, bswap32);
                }
                _mm256_storeu_si256(ptr.add(i).cast(), v);
            }
            i += 32;
        }
        let mut acc = if i >= 4 {
            let raw = u32::from_ne_bytes([row[i - 4], row[i - 3], row[i - 2], row[i - 1]]);
            if swap_bytes { raw.swap_bytes() } else { raw }
        } else {
            0
        };
        for chunk in row[i..len].as_chunks_mut::<4>().0 {
            let raw = u32::from_ne_bytes(*chunk);
            let v = if swap_bytes { raw.swap_bytes() } else { raw };
            acc = acc.wrapping_add(v);
            let out = if swap_bytes { acc.swap_bytes() } else { acc };
            *chunk = out.to_ne_bytes();
        }
    }

    #[target_feature(enable = "ssse3")]
    pub(super) unsafe fn undiff_u8_stride2_ssse3(row: &mut [u8]) {
        let len = row.len();
        let ptr = row.as_mut_ptr();
        let mut carry = _mm_setzero_si128();
        let bcast = _mm_setr_epi8(
            14, 15, 14, 15, 14, 15, 14, 15, 14, 15, 14, 15, 14, 15, 14, 15,
        );
        let mut i = 0_usize;
        while i + 16 <= len {
            // SAFETY: `i + 16 <= len` bounds the 16-byte load and store.
            unsafe {
                let mut v = _mm_loadu_si128(ptr.add(i).cast());
                v = _mm_add_epi8(v, _mm_slli_si128::<2>(v));
                v = _mm_add_epi8(v, _mm_slli_si128::<4>(v));
                v = _mm_add_epi8(v, _mm_slli_si128::<8>(v));
                v = _mm_add_epi8(v, carry);
                _mm_storeu_si128(ptr.add(i).cast(), v);
                carry = _mm_shuffle_epi8(v, bcast);
            }
            i += 16;
        }
        let mut acc = [
            if i >= 2 { row[i - 2] } else { 0 },
            if i >= 2 { row[i - 1] } else { 0 },
        ];
        for (idx, b) in row[i..].iter_mut().enumerate() {
            let c = idx & 1;
            acc[c] = acc[c].wrapping_add(*b);
            *b = acc[c];
        }
    }

    #[target_feature(enable = "ssse3")]
    pub(super) unsafe fn undiff_u8_stride3_ssse3(row: &mut [u8]) {
        let len = row.len();
        let ptr = row.as_mut_ptr();
        let mut carry = _mm_setzero_si128();
        let bcast = _mm_setr_epi8(9, 10, 11, 9, 10, 11, 9, 10, 11, 9, 10, 11, -1, -1, -1, -1);
        let mut i = 0_usize;
        while i + 16 <= len {
            // SAFETY: `i + 16 <= len` bounds the 16-byte load; we store only 12
            // bytes (`8 + 4`).
            unsafe {
                let mut v = _mm_loadu_si128(ptr.add(i).cast());
                v = _mm_add_epi8(v, _mm_slli_si128::<3>(v));
                v = _mm_add_epi8(v, _mm_slli_si128::<6>(v));
                v = _mm_add_epi8(v, carry);
                _mm_storel_epi64(ptr.add(i).cast(), v);
                let tail4 = _mm_extract_epi32::<2>(v);
                std::ptr::write_unaligned(ptr.add(i + 8).cast::<i32>(), tail4);
                carry = _mm_shuffle_epi8(v, bcast);
            }
            i += 12;
        }
        let mut acc = [
            if i >= 3 { row[i - 3] } else { 0 },
            if i >= 3 { row[i - 2] } else { 0 },
            if i >= 3 { row[i - 1] } else { 0 },
        ];
        for (idx, b) in row[i..].iter_mut().enumerate() {
            let c = idx % 3;
            acc[c] = acc[c].wrapping_add(*b);
            *b = acc[c];
        }
    }

    #[target_feature(enable = "ssse3")]
    pub(super) unsafe fn undiff_u8_stride4_ssse3(row: &mut [u8]) {
        let len = row.len();
        let ptr = row.as_mut_ptr();
        let mut carry = _mm_setzero_si128();
        let mut i = 0_usize;
        while i + 16 <= len {
            // SAFETY: `i + 16 <= len` bounds the 16-byte load and store.
            unsafe {
                let mut v = _mm_loadu_si128(ptr.add(i).cast());
                v = _mm_add_epi8(v, _mm_slli_si128::<4>(v));
                v = _mm_add_epi8(v, _mm_slli_si128::<8>(v));
                v = _mm_add_epi8(v, carry);
                _mm_storeu_si128(ptr.add(i).cast(), v);
                carry = _mm_shuffle_epi32::<0xff>(v);
            }
            i += 16;
        }
        let mut acc = [
            if i >= 4 { row[i - 4] } else { 0 },
            if i >= 4 { row[i - 3] } else { 0 },
            if i >= 4 { row[i - 2] } else { 0 },
            if i >= 4 { row[i - 1] } else { 0 },
        ];
        for (idx, b) in row[i..].iter_mut().enumerate() {
            let c = idx & 3;
            acc[c] = acc[c].wrapping_add(*b);
            *b = acc[c];
        }
    }

    #[target_feature(enable = "ssse3")]
    pub(super) unsafe fn undiff_u16_stride2_ssse3(row: &mut [u8]) {
        let len = row.len() - (row.len() % 2);
        let ptr = row.as_mut_ptr();
        let mut carry = _mm_setzero_si128();
        let bcast = _mm_setr_epi8(
            12, 13, 14, 15, 12, 13, 14, 15, 12, 13, 14, 15, 12, 13, 14, 15,
        );
        let mut i = 0_usize;
        while i + 16 <= len {
            // SAFETY: `i + 16 <= len` bounds the 16-byte load and store.
            unsafe {
                let mut v = _mm_loadu_si128(ptr.add(i).cast());
                v = _mm_add_epi16(v, _mm_slli_si128::<4>(v));
                v = _mm_add_epi16(v, _mm_slli_si128::<8>(v));
                v = _mm_add_epi16(v, carry);
                _mm_storeu_si128(ptr.add(i).cast(), v);
                carry = _mm_shuffle_epi8(v, bcast);
            }
            i += 16;
        }
        let mut acc = [
            if i >= 4 {
                u16::from_ne_bytes([row[i - 4], row[i - 3]])
            } else {
                0
            },
            if i >= 4 {
                u16::from_ne_bytes([row[i - 2], row[i - 1]])
            } else {
                0
            },
        ];
        for (idx, chunk) in row[i..len].as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let c = idx & 1;
            acc[c] = acc[c].wrapping_add(u16::from_ne_bytes(*chunk));
            *chunk = acc[c].to_ne_bytes();
        }
    }

    #[target_feature(enable = "ssse3")]
    pub(super) unsafe fn undiff_u16_stride3_ssse3(row: &mut [u8]) {
        let len = row.len() - (row.len() % 2);
        let ptr = row.as_mut_ptr();
        let mut carry = _mm_setzero_si128();
        let bcast = _mm_setr_epi8(6, 7, 8, 9, 10, 11, 6, 7, 8, 9, 10, 11, -1, -1, -1, -1);
        let mut i = 0_usize;
        while i + 16 <= len {
            // SAFETY: `i + 16 <= len` bounds the 16-byte load; we store only 12
            // bytes (2 RGB16 pixels).
            unsafe {
                let mut v = _mm_loadu_si128(ptr.add(i).cast());
                v = _mm_add_epi16(v, _mm_slli_si128::<6>(v));
                v = _mm_add_epi16(v, carry);
                _mm_storel_epi64(ptr.add(i).cast(), v);
                let tail4 = _mm_extract_epi32::<2>(v);
                std::ptr::write_unaligned(ptr.add(i + 8).cast::<i32>(), tail4);
                carry = _mm_shuffle_epi8(v, bcast);
            }
            i += 12;
        }
        let mut acc = [
            if i >= 6 {
                u16::from_ne_bytes([row[i - 6], row[i - 5]])
            } else {
                0
            },
            if i >= 6 {
                u16::from_ne_bytes([row[i - 4], row[i - 3]])
            } else {
                0
            },
            if i >= 6 {
                u16::from_ne_bytes([row[i - 2], row[i - 1]])
            } else {
                0
            },
        ];
        for (idx, chunk) in row[i..len].as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let c = idx % 3;
            acc[c] = acc[c].wrapping_add(u16::from_ne_bytes(*chunk));
            *chunk = acc[c].to_ne_bytes();
        }
    }

    #[target_feature(enable = "ssse3")]
    pub(super) unsafe fn undiff_u16_stride4_ssse3(row: &mut [u8]) {
        let len = row.len() - (row.len() % 2);
        let ptr = row.as_mut_ptr();
        let mut carry = _mm_setzero_si128();
        let mut i = 0_usize;
        while i + 16 <= len {
            // SAFETY: `i + 16 <= len` bounds the 16-byte load and store.
            unsafe {
                let mut v = _mm_loadu_si128(ptr.add(i).cast());
                v = _mm_add_epi16(v, _mm_slli_si128::<8>(v));
                v = _mm_add_epi16(v, carry);
                _mm_storeu_si128(ptr.add(i).cast(), v);
                carry = _mm_unpackhi_epi64(v, v);
            }
            i += 16;
        }
        let mut acc = [
            if i >= 8 {
                u16::from_ne_bytes([row[i - 8], row[i - 7]])
            } else {
                0
            },
            if i >= 8 {
                u16::from_ne_bytes([row[i - 6], row[i - 5]])
            } else {
                0
            },
            if i >= 8 {
                u16::from_ne_bytes([row[i - 4], row[i - 3]])
            } else {
                0
            },
            if i >= 8 {
                u16::from_ne_bytes([row[i - 2], row[i - 1]])
            } else {
                0
            },
        ];
        for (idx, chunk) in row[i..len].as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let c = idx & 3;
            acc[c] = acc[c].wrapping_add(u16::from_ne_bytes(*chunk));
            *chunk = acc[c].to_ne_bytes();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LENGTHS: &[usize] = &[
        0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 23, 24, 31, 32, 33, 47, 48, 63, 64, 65, 257, 1023,
    ];

    fn pack_bits_msb(samples: &[u16], bits: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = 0_u64;
        let mut n = 0_usize;
        for &s in samples {
            buf = (buf << bits) | u64::from(s);
            n += bits;
            while n >= 8 {
                n -= 8;
                out.push((buf >> n) as u8);
                buf &= (1_u64 << n) - 1;
            }
        }
        if n > 0 {
            out.push((buf << (8 - n)) as u8);
        }
        out
    }

    fn pack_bits_lsb(samples: &[u16], bits: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = 0_u64;
        let mut n = 0_usize;
        for &s in samples {
            buf |= u64::from(s) << n;
            n += bits;
            while n >= 8 {
                out.push((buf & 0xff) as u8);
                buf >>= 8;
                n -= 8;
            }
        }
        if n > 0 {
            out.push((buf & 0xff) as u8);
        }
        out
    }

    #[test]
    fn packed_bit_unpackers_match_scalar_across_lengths() {
        for &len in LENGTHS {
            for bits in [10_usize, 12, 14] {
                let mask = ((1_u32 << bits) - 1) as u16;
                let expected: Vec<u16> = (0..len)
                    .map(|i| ((i * 2_411 + 97) & usize::from(mask)) as u16)
                    .collect();
                let msb = pack_bits_msb(&expected, bits);
                let mut actual = vec![0_u16; len];
                let done = match bits {
                    10 => unpack_10_msb_prefix(&msb, &mut actual),
                    12 => unpack_12_msb_prefix(&msb, &mut actual),
                    14 => unpack_14_msb_prefix(&msb, &mut actual),
                    _ => unreachable!(),
                };
                assert_eq!(
                    actual[..done],
                    expected[..done],
                    "msb bits={bits} len={len}"
                );
            }
            let mask12 = 0x0fff_u16;
            let expected12: Vec<u16> = (0..len)
                .map(|i| ((i * 1_993 + 31) & usize::from(mask12)) as u16)
                .collect();
            let lsb = pack_bits_lsb(&expected12, 12);
            let mut actual12 = vec![0_u16; len];
            let done = unpack_12_lsb_prefix(&lsb, &mut actual12);
            assert_eq!(actual12[..done], expected12[..done], "lsb12 len={len}");
        }
    }

    #[test]
    fn u16_words_and_bswap_match_scalar_across_lengths() {
        for &len in LENGTHS {
            let words: Vec<u16> = (0..len)
                .map(|i| (i as u16).wrapping_mul(1_337).wrapping_add(7))
                .collect();
            let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
            for swap in [false, true] {
                for mask in [0xffff_u16, 0x3fff, 0x0fff] {
                    let mut actual = vec![0_u16; len];
                    unpack_u16_words(&bytes, &mut actual, swap, mask);
                    let expected: Vec<u16> = words
                        .iter()
                        .map(|&w| (if swap { w.swap_bytes() } else { w }) & mask)
                        .collect();
                    assert_eq!(
                        actual, expected,
                        "u16_words swap={swap} mask={mask:#x} len={len}"
                    );
                }
            }

            let u32s: Vec<u32> = (0..len)
                .map(|i| (i as u32).wrapping_mul(0x1234_5679))
                .collect();
            let b32: Vec<u8> = u32s.iter().flat_map(|v| v.to_ne_bytes()).collect();
            let mut a32 = vec![0_u32; len];
            read_u32_bswap(&b32, &mut a32);
            let e32: Vec<u32> = u32s.iter().map(|v| v.swap_bytes()).collect();
            assert_eq!(a32, e32, "u32_bswap len={len}");

            let u64s: Vec<u64> = (0..len)
                .map(|i| (i as u64).wrapping_mul(0x0123_4567_89ab_cdef))
                .collect();
            let b64: Vec<u8> = u64s.iter().flat_map(|v| v.to_ne_bytes()).collect();
            let mut a64 = vec![0_u64; len];
            read_u64_bswap(&b64, &mut a64);
            let e64: Vec<u64> = u64s.iter().map(|v| v.swap_bytes()).collect();
            assert_eq!(a64, e64, "u64_bswap len={len}");
        }
    }

    #[test]
    fn decode_fp16_matches_scalar_across_all_65536_patterns() {
        let all_u16: Vec<u16> = (0..=u16::MAX).collect();
        for big_endian in [false, true] {
            let bytes: Vec<u8> = all_u16
                .iter()
                .flat_map(|&v| {
                    if big_endian {
                        v.to_be_bytes()
                    } else {
                        v.to_le_bytes()
                    }
                })
                .collect();
            let mut actual = vec![0.0_f32; all_u16.len()];
            let swap = big_endian != cfg!(target_endian = "big");
            let done = decode_fp16_prefix(&bytes, &mut actual, swap);
            assert!(done == all_u16.len() || done == 0);
            for (i, &raw) in all_u16[..done].iter().enumerate() {
                let expected = crate::samples::extend_fp16(u32::from(raw));
                if expected.is_nan() {
                    assert!(actual[i].is_nan(), "pattern {raw:#06x} be={big_endian}");
                } else {
                    assert_eq!(
                        actual[i].to_bits(),
                        expected.to_bits(),
                        "pattern {raw:#06x} be={big_endian}: got {} vs {}",
                        actual[i],
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn predictor_kernels_round_trip_and_match_scalar() {
        for &len in LENGTHS {
            let orig_u8: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let mut buf = orig_u8.clone();
            diff_u8_rows(&mut buf, len);
            undiff_u8_rows(&mut buf, len);
            assert_eq!(buf, orig_u8, "u8 len={len}");

            for swap in [false, true] {
                let orig_u16: Vec<u8> = (0..len * 2).map(|i| (i * 53 + 7) as u8).collect();
                let mut b16 = orig_u16.clone();
                diff_u16_rows(&mut b16, len * 2, swap);
                undiff_u16_rows(&mut b16, len * 2, swap);
                assert_eq!(b16, orig_u16, "u16 swap={swap} len={len}");

                let orig_u32: Vec<u8> = (0..len * 4).map(|i| (i * 71 + 3) as u8).collect();
                let mut b32 = orig_u32.clone();
                diff_u32_rows(&mut b32, len * 4, swap);
                undiff_u32_rows(&mut b32, len * 4, swap);
                assert_eq!(b32, orig_u32, "u32 swap={swap} len={len}");
            }

            for stride in [2_usize, 3, 4] {
                let row_u8: Vec<u8> = (0..len * stride).map(|i| (i * 29 + 5) as u8).collect();
                let mut b_u8 = row_u8.clone();
                diff_u8_strided(&mut b_u8, stride);
                assert!(undiff_u8_strided(&mut b_u8, stride) || !cfg!(target_arch = "x86_64"));
                if cfg!(target_arch = "x86_64") {
                    assert_eq!(b_u8, row_u8, "u8 stride={stride} len={len}");
                }

                let row_u16: Vec<u8> = (0..len * stride * 2).map(|i| (i * 41 + 9) as u8).collect();
                let mut b_u16 = row_u16.clone();
                diff_u16_strided(&mut b_u16, stride, false);
                if undiff_u16_strided(&mut b_u16, stride, false) {
                    assert_eq!(b_u16, row_u16, "u16 stride={stride} len={len}");
                }
            }

            for little in [false, true] {
                let src2: Vec<u8> = (0..len * 2).map(|i| (i * 19 + 3) as u8).collect();
                let mut planes2 = vec![0_u8; len * 2];
                let mut rt2 = vec![0_u8; len * 2];
                shuffle_bytes_2(&src2, &mut planes2, len, little);
                unshuffle_bytes_2(&planes2, &mut rt2, len, little);
                assert_eq!(rt2, src2, "shuffle2 little={little} len={len}");

                let src4: Vec<u8> = (0..len * 4).map(|i| (i * 23 + 1) as u8).collect();
                let mut planes4 = vec![0_u8; len * 4];
                let mut rt4 = vec![0_u8; len * 4];
                shuffle_bytes_4(&src4, &mut planes4, len, little);
                unshuffle_bytes_4(&planes4, &mut rt4, len, little);
                assert_eq!(rt4, src4, "shuffle4 little={little} len={len}");
            }

            let cur: Vec<u8> = (0..len).map(|i| (i * 13) as u8).collect();
            let prev: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
            let mut out = vec![0_u8; len];
            sub_bytes_slice(&cur, &prev, &mut out);
            let expected: Vec<u8> = cur
                .iter()
                .zip(&prev)
                .map(|(c, p)| c.wrapping_sub(*p))
                .collect();
            assert_eq!(out, expected, "sub_bytes len={len}");
        }
    }
}
