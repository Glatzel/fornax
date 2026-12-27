#![allow(
    dead_code,
    reason = "the generic scale and transfer helpers are consumed by Phase C kernels"
)]

use std::cmp::Ordering;

use num_traits::cast;
use rayon::prelude::*;

use crate::RawFloat;
use crate::error::DemosaicError;

const SCALE_PERCENTILE_NUMERATOR: usize = 995;
const SCALE_PERCENTILE_DENOMINATOR: usize = 1_000;
const PARALLEL_THRESHOLD: usize = 65_536;
const CHUNK_LEN: usize = 65_536;

const SRGB_SLOPE: f64 = 12.92;
const SRGB_DISPLAY_GAMMA: f64 = 1.0 / 2.4;
const SRGB_ALPHA: f64 = 1.055;
const SRGB_OFFSET: f64 = 0.055;
const SRGB_LINEAR_THRESHOLD: f64 = 0.003_130_8;
const SRGB_ENCODED_THRESHOLD: f64 = 0.040_45;
const SRGB_DECODE_GAMMA: f64 = 2.4;

pub(super) fn normalization_scale<T>(samples: &[T]) -> T
where
    T: RawFloat,
{
    normalization_scale_impl(samples, false).expect("unchecked normalization_scale cannot fail")
}

pub(super) fn normalization_scale_checked<T>(samples: &[T]) -> Result<T, DemosaicError>
where
    T: RawFloat,
{
    normalization_scale_impl(samples, true)
}

fn normalization_scale_impl<T>(samples: &[T], check_finite: bool) -> Result<T, DemosaicError>
where
    T: RawFloat,
{
    if let Some(s_f32) = crate::simd::try_cast_slice::<T, f32>(samples) {
        let scale = normalization_scale_f32(s_f32, check_finite)?;
        return Ok(crate::simd::try_cast_slice::<f32, T>(std::slice::from_ref(&scale)).unwrap()[0]);
    }
    if let Some(s_f64) = crate::simd::try_cast_slice::<T, f64>(samples) {
        let scale = normalization_scale_f64(s_f64, check_finite)?;
        return Ok(crate::simd::try_cast_slice::<f64, T>(std::slice::from_ref(&scale)).unwrap()[0]);
    }
    if samples.len() <= PARALLEL_THRESHOLD {
        return normalization_scale_small(samples, check_finite);
    }
    normalization_scale_parallel(samples, check_finite)
}

fn normalization_scale_f32(samples: &[f32], check_finite: bool) -> Result<f32, DemosaicError> {
    if samples.len() > u32::MAX as usize {
        return normalization_scale_parallel(samples, check_finite);
    }
    // Upper bound for positive finite f32 magnitudes: `0x7F7F_FFFF`.
    // `(m.wrapping_sub(1)) < 0x7F7F_FFFF` is true iff `m` is positive and
    // finite (excludes `0` because `0u32.wrapping_sub(1) == u32::MAX`, and
    // excludes `Inf`/`NaN` which have `m >= 0x7F80_0000`).
    const MAX_FINITE_MAG: u32 = 0x7F7F_FFFF;

    if samples.len() <= PARALLEL_THRESHOLD {
        let mut mags = Vec::with_capacity(samples.len());
        for &s in samples {
            let m = s.to_bits() & 0x7FFF_FFFF;
            if m.wrapping_sub(1) < MAX_FINITE_MAG {
                mags.push(m);
            } else if m != 0 && check_finite {
                return Err(DemosaicError::InvalidInput(
                    "non-finite sample in Bayer mosaic".into(),
                ));
            }
        }
        if mags.is_empty() {
            return Ok(1.0);
        }
        let rank =
            (SCALE_PERCENTILE_NUMERATOR * (mags.len() - 1)).div_ceil(SCALE_PERCENTILE_DENOMINATOR);
        let (_, &mut bits, _) = mags.select_nth_unstable(rank);
        return Ok(f32::from_bits(bits));
    }

    // Pass 1: 11-bit top prefix (exponent + top 3 mantissa bits) in 8 KB u32
    // histogram (1 alloc per thread).
    let (hist, has_non_finite) = samples
        .par_chunks(CHUNK_LEN)
        .fold(
            || (vec![0_u32; 2048], false),
            |(mut local_hist, mut non_finite), chunk| {
                for &s in chunk {
                    let m = s.to_bits() & 0x7FFF_FFFF;
                    if m.wrapping_sub(1) < MAX_FINITE_MAG {
                        local_hist[(m >> 20) as usize] += 1;
                    } else if m != 0 {
                        non_finite = true;
                    }
                }
                (local_hist, non_finite)
            },
        )
        .reduce(
            || (vec![0_u32; 2048], false),
            |(mut a, nf_a), (b, nf_b)| {
                for (dst, src) in a.iter_mut().zip(b) {
                    *dst += src;
                }
                (a, nf_a || nf_b)
            },
        );

    if check_finite && has_non_finite {
        return Err(DemosaicError::InvalidInput(
            "non-finite sample in Bayer mosaic".into(),
        ));
    }

    let total_pos: usize = hist.iter().map(|&c| c as usize).sum();
    if total_pos == 0 {
        return Ok(1.0);
    }

    let rank =
        (SCALE_PERCENTILE_NUMERATOR * (total_pos - 1)).div_ceil(SCALE_PERCENTILE_DENOMINATOR);
    let (mut bucket_idx, mut below) = (0_usize, 0_usize);
    for (idx, &count) in hist.iter().enumerate() {
        let c = count as usize;
        if below + c > rank {
            bucket_idx = idx;
            break;
        }
        below += c;
    }

    let mut remaining_rank = rank - below;
    let mut bucket_count = hist[bucket_idx] as usize;
    let mut prefix = (bucket_idx as u32) << 20;
    let mut prefix_mask = 0x7FF_u32 << 20;

    // Pass 2 & Pass 3: 10-bit middle and 10-bit bottom prefixes (4 KB stack
    // each), resolving all 31 magnitude bits with zero heap Vec allocation when
    // bucket_count stays large.
    for shift in [10_u32, 0_u32] {
        if bucket_count <= PARALLEL_THRESHOLD {
            break;
        }
        let (sub_hist, min_k, max_k) = samples
            .par_chunks(CHUNK_LEN)
            .fold(
                || (vec![0_u32; 1024], u32::MAX, 0_u32),
                |(mut local_hist, mut lo, mut hi), chunk| {
                    for &s in chunk {
                        let m = s.to_bits() & 0x7FFF_FFFF;
                        if m.wrapping_sub(1) < MAX_FINITE_MAG && (m & prefix_mask) == prefix {
                            local_hist[((m >> shift) & 0x3FF) as usize] += 1;
                            lo = lo.min(m);
                            hi = hi.max(m);
                        }
                    }
                    (local_hist, lo, hi)
                },
            )
            .reduce(
                || (vec![0_u32; 1024], u32::MAX, 0_u32),
                |(mut a, lo_a, hi_a), (b, lo_b, hi_b)| {
                    for (dst, src) in a.iter_mut().zip(b) {
                        *dst += src;
                    }
                    (a, lo_a.min(lo_b), hi_a.max(hi_b))
                },
            );

        if min_k == max_k {
            return Ok(f32::from_bits(min_k));
        }

        let mut sub_below = 0_usize;
        let mut sub_idx = 0_usize;
        for (idx, &count) in sub_hist.iter().enumerate() {
            let c = count as usize;
            if sub_below + c > remaining_rank {
                sub_idx = idx;
                break;
            }
            sub_below += c;
        }

        remaining_rank -= sub_below;
        bucket_count = sub_hist[sub_idx] as usize;
        prefix |= (sub_idx as u32) << shift;
        prefix_mask |= 0x3FF_u32 << shift;
    }

    if prefix_mask == 0x7FFF_FFFF {
        return Ok(f32::from_bits(prefix));
    }

    let mut bucket_vals: Vec<u32> = samples
        .par_chunks(CHUNK_LEN)
        .map(|chunk| {
            let mut local = Vec::new();
            for &s in chunk {
                let m = s.to_bits() & 0x7FFF_FFFF;
                if m.wrapping_sub(1) < MAX_FINITE_MAG && (m & prefix_mask) == prefix {
                    local.push(m);
                }
            }
            local
        })
        .reduce(Vec::new, |mut a, mut b| {
            a.append(&mut b);
            a
        });

    let (_, &mut bits, _) = bucket_vals.select_nth_unstable(remaining_rank);
    Ok(f32::from_bits(bits))
}

fn normalization_scale_f64(samples: &[f64], check_finite: bool) -> Result<f64, DemosaicError> {
    if samples.len() > u32::MAX as usize {
        return normalization_scale_parallel(samples, check_finite);
    }
    const MAX_FINITE_MAG: u64 = 0x7FEF_FFFF_FFFF_FFFF;

    if samples.len() <= PARALLEL_THRESHOLD {
        let mut mags = Vec::with_capacity(samples.len());
        for &s in samples {
            let m = s.to_bits() & 0x7FFF_FFFF_FFFF_FFFF;
            if m.wrapping_sub(1) < MAX_FINITE_MAG {
                mags.push(m);
            } else if m != 0 && check_finite {
                return Err(DemosaicError::InvalidInput(
                    "non-finite sample in Bayer mosaic".into(),
                ));
            }
        }
        if mags.is_empty() {
            return Ok(1.0);
        }
        let rank =
            (SCALE_PERCENTILE_NUMERATOR * (mags.len() - 1)).div_ceil(SCALE_PERCENTILE_DENOMINATOR);
        let (_, &mut bits, _) = mags.select_nth_unstable(rank);
        return Ok(f64::from_bits(bits));
    }

    let (hist, has_non_finite) = samples
        .par_chunks(CHUNK_LEN)
        .fold(
            || (vec![0_u32; 2048], false),
            |(mut local_hist, mut non_finite), chunk| {
                for &s in chunk {
                    let m = s.to_bits() & 0x7FFF_FFFF_FFFF_FFFF;
                    if m.wrapping_sub(1) < MAX_FINITE_MAG {
                        local_hist[(m >> 52) as usize] += 1;
                    } else if m != 0 {
                        non_finite = true;
                    }
                }
                (local_hist, non_finite)
            },
        )
        .reduce(
            || (vec![0_u32; 2048], false),
            |(mut a, nf_a), (b, nf_b)| {
                for (dst, src) in a.iter_mut().zip(b) {
                    *dst += src;
                }
                (a, nf_a || nf_b)
            },
        );

    if check_finite && has_non_finite {
        return Err(DemosaicError::InvalidInput(
            "non-finite sample in Bayer mosaic".into(),
        ));
    }

    let total_pos: usize = hist.iter().map(|&c| c as usize).sum();
    if total_pos == 0 {
        return Ok(1.0);
    }

    let rank =
        (SCALE_PERCENTILE_NUMERATOR * (total_pos - 1)).div_ceil(SCALE_PERCENTILE_DENOMINATOR);
    let (mut bucket_idx, mut below) = (0_usize, 0_usize);
    for (idx, &count) in hist.iter().enumerate() {
        let c = count as usize;
        if below + c > rank {
            bucket_idx = idx;
            break;
        }
        below += c;
    }

    let mut remaining_rank = rank - below;
    let mut bucket_count = hist[bucket_idx] as usize;
    let mut prefix = (bucket_idx as u64) << 52;
    let mut prefix_mask = 0x7FF_u64 << 52;

    for shift in [40_u32, 28, 16, 4] {
        if bucket_count <= PARALLEL_THRESHOLD {
            break;
        }
        let (sub_hist, min_k, max_k) = samples
            .par_chunks(CHUNK_LEN)
            .fold(
                || (vec![0_u32; 4096], u64::MAX, 0_u64),
                |(mut local_hist, mut lo, mut hi), chunk| {
                    for &s in chunk {
                        let m = s.to_bits() & 0x7FFF_FFFF_FFFF_FFFF;
                        if m.wrapping_sub(1) < MAX_FINITE_MAG && (m & prefix_mask) == prefix {
                            local_hist[((m >> shift) & 0xFFF) as usize] += 1;
                            lo = lo.min(m);
                            hi = hi.max(m);
                        }
                    }
                    (local_hist, lo, hi)
                },
            )
            .reduce(
                || (vec![0_u32; 4096], u64::MAX, 0_u64),
                |(mut a, lo_a, hi_a), (b, lo_b, hi_b)| {
                    for (dst, src) in a.iter_mut().zip(b) {
                        *dst += src;
                    }
                    (a, lo_a.min(lo_b), hi_a.max(hi_b))
                },
            );

        if min_k == max_k {
            return Ok(f64::from_bits(min_k));
        }

        let mut sub_below = 0_usize;
        let mut sub_idx = 0_usize;
        for (idx, &count) in sub_hist.iter().enumerate() {
            let c = count as usize;
            if sub_below + c > remaining_rank {
                sub_idx = idx;
                break;
            }
            sub_below += c;
        }

        remaining_rank -= sub_below;
        bucket_count = sub_hist[sub_idx] as usize;
        prefix |= (sub_idx as u64) << shift;
        prefix_mask |= 0xFFF_u64 << shift;
    }

    let mut bucket_vals: Vec<u64> = samples
        .par_chunks(CHUNK_LEN)
        .map(|chunk| {
            let mut local = Vec::new();
            for &s in chunk {
                let m = s.to_bits() & 0x7FFF_FFFF_FFFF_FFFF;
                if m.wrapping_sub(1) < MAX_FINITE_MAG && (m & prefix_mask) == prefix {
                    local.push(m);
                }
            }
            local
        })
        .reduce(Vec::new, |mut a, mut b| {
            a.append(&mut b);
            a
        });

    let (_, &mut bits, _) = bucket_vals.select_nth_unstable(remaining_rank);
    Ok(f64::from_bits(bits))
}

fn normalization_scale_small<T>(samples: &[T], check_finite: bool) -> Result<T, DemosaicError>
where
    T: RawFloat,
{
    let mut magnitudes = Vec::new();
    for &sample in samples {
        if !sample.is_finite() {
            if check_finite {
                return Err(DemosaicError::InvalidInput(
                    "non-finite sample in Bayer mosaic".into(),
                ));
            }
            continue;
        }
        let mag = sample.abs();
        if mag > T::zero() {
            magnitudes.push(mag);
        }
    }
    if magnitudes.is_empty() {
        return Ok(T::one());
    }

    let rank = (SCALE_PERCENTILE_NUMERATOR * (magnitudes.len() - 1))
        .div_ceil(SCALE_PERCENTILE_DENOMINATOR);
    let (_, &mut scale, _) = magnitudes.select_nth_unstable_by(rank, |left, right| {
        left.partial_cmp(right).unwrap_or(Ordering::Equal)
    });
    Ok(scale)
}

#[inline(always)]
fn positive_f64_bits<T: RawFloat>(sample: T) -> Option<u64> {
    if !sample.is_finite() {
        return None;
    }
    let mag = sample.abs();
    if mag > T::zero() {
        Some(
            mag.to_f64()
                .expect("finite RawFloat converts losslessly to f64")
                .to_bits(),
        )
    } else {
        None
    }
}

fn normalization_scale_parallel<T>(samples: &[T], check_finite: bool) -> Result<T, DemosaicError>
where
    T: RawFloat,
{
    let (hist, has_non_finite) = samples
        .par_chunks(CHUNK_LEN)
        .fold(
            || (vec![0_usize; 2048], false),
            |(mut local_hist, mut non_finite), chunk| {
                for &sample in chunk {
                    if !sample.is_finite() {
                        non_finite = true;
                        continue;
                    }
                    let mag = sample.abs();
                    if mag > T::zero() {
                        let bits = mag
                            .to_f64()
                            .expect("finite RawFloat converts losslessly to f64")
                            .to_bits();
                        local_hist[(bits >> 52) as usize] += 1;
                    }
                }
                (local_hist, non_finite)
            },
        )
        .reduce(
            || (vec![0_usize; 2048], false),
            |(mut a, nf_a), (b, nf_b)| {
                for (dst, src) in a.iter_mut().zip(b) {
                    *dst += src;
                }
                (a, nf_a || nf_b)
            },
        );

    if check_finite && has_non_finite {
        return Err(DemosaicError::InvalidInput(
            "non-finite sample in Bayer mosaic".into(),
        ));
    }

    let total_pos: usize = hist.iter().sum();
    if total_pos == 0 {
        return Ok(T::one());
    }

    let rank =
        (SCALE_PERCENTILE_NUMERATOR * (total_pos - 1)).div_ceil(SCALE_PERCENTILE_DENOMINATOR);
    let (mut bucket_idx, mut below) = (0_usize, 0_usize);
    for (idx, &count) in hist.iter().enumerate() {
        if below + count > rank {
            bucket_idx = idx;
            break;
        }
        below += count;
    }

    let mut remaining_rank = rank - below;
    let mut bucket_count = hist[bucket_idx];
    let mut prefix = (bucket_idx as u64) << 52;
    let mut prefix_mask = 0x7FF_u64 << 52;

    for shift in [40_u32, 28, 16, 4] {
        if bucket_count <= PARALLEL_THRESHOLD {
            break;
        }
        let (sub_hist, min_k, max_k) = samples
            .par_chunks(CHUNK_LEN)
            .fold(
                || (vec![0_usize; 4096], u64::MAX, 0_u64),
                |(mut local_hist, mut lo, mut hi), chunk| {
                    for &sample in chunk {
                        if let Some(bits) = positive_f64_bits(sample)
                            && (bits & prefix_mask) == prefix
                        {
                            local_hist[((bits >> shift) & 0xFFF) as usize] += 1;
                            lo = lo.min(bits);
                            hi = hi.max(bits);
                        }
                    }
                    (local_hist, lo, hi)
                },
            )
            .reduce(
                || (vec![0_usize; 4096], u64::MAX, 0_u64),
                |(mut a, lo_a, hi_a), (b, lo_b, hi_b)| {
                    for (dst, src) in a.iter_mut().zip(b) {
                        *dst += src;
                    }
                    (a, lo_a.min(lo_b), hi_a.max(hi_b))
                },
            );

        if min_k == max_k {
            return Ok(cast::<f64, T>(f64::from_bits(min_k))
                .expect("finite f64 scale converts back to RawFloat"));
        }

        let mut sub_below = 0_usize;
        let mut sub_idx = 0_usize;
        for (idx, &count) in sub_hist.iter().enumerate() {
            if sub_below + count > remaining_rank {
                sub_idx = idx;
                break;
            }
            sub_below += count;
        }

        remaining_rank -= sub_below;
        bucket_count = sub_hist[sub_idx];
        prefix |= (sub_idx as u64) << shift;
        prefix_mask |= 0xFFF_u64 << shift;
    }

    let mut bucket_vals: Vec<T> = samples
        .par_chunks(CHUNK_LEN)
        .map(|chunk| {
            let mut local = Vec::new();
            for &sample in chunk {
                if let Some(bits) = positive_f64_bits(sample)
                    && (bits & prefix_mask) == prefix
                {
                    local.push(sample.abs());
                }
            }
            local
        })
        .reduce(Vec::new, |mut a, mut b| {
            a.append(&mut b);
            a
        });

    let (_, &mut scale, _) = bucket_vals.select_nth_unstable_by(remaining_rank, |left, right| {
        left.partial_cmp(right).unwrap_or(Ordering::Equal)
    });
    Ok(scale)
}

pub(super) struct SrgbTransfer<T: RawFloat> {
    slope: T,
    display_gamma: T,
    alpha: T,
    offset: T,
    linear_threshold: T,
    encoded_threshold: T,
    decode_gamma: T,
}

impl<T: RawFloat> SrgbTransfer<T> {
    pub(super) fn new() -> Self {
        let from_f64 = |value| cast::<f64, T>(value).expect("the transfer constants fit in T");
        Self {
            slope: from_f64(SRGB_SLOPE),
            display_gamma: from_f64(SRGB_DISPLAY_GAMMA),
            alpha: from_f64(SRGB_ALPHA),
            offset: from_f64(SRGB_OFFSET),
            linear_threshold: from_f64(SRGB_LINEAR_THRESHOLD),
            encoded_threshold: from_f64(SRGB_ENCODED_THRESHOLD),
            decode_gamma: from_f64(SRGB_DECODE_GAMMA),
        }
    }

    pub(super) fn encode(&self, value: T) -> T {
        let sign = if value < T::zero() {
            -T::one()
        } else {
            T::one()
        };
        let magnitude = value.abs();
        let encoded = if magnitude > T::one() {
            magnitude.powf(self.display_gamma)
        } else if magnitude <= self.linear_threshold {
            self.slope * magnitude
        } else {
            self.alpha
                .mul_add(magnitude.powf(self.display_gamma), -self.offset)
        };
        sign * encoded
    }

    pub(super) fn decode(&self, value: T) -> T {
        let sign = if value < T::zero() {
            -T::one()
        } else {
            T::one()
        };
        let magnitude = value.abs();
        let decoded = if magnitude > T::one() {
            magnitude.powf(self.decode_gamma)
        } else if magnitude <= self.encoded_threshold {
            magnitude / self.slope
        } else {
            ((magnitude + self.offset) / self.alpha).powf(self.decode_gamma)
        };
        sign * decoded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "actual {actual:?}, expected {expected:?}"
        );
    }

    #[test]
    fn normalization_scale_is_homogeneous_and_ignores_zero() {
        let samples = [-4.0_f64, -1.0, 2.0, 3.0, 0.0];
        let scale = normalization_scale(&samples);
        assert_close(scale, 4.0, 1.0e-12);
        assert_close(normalization_scale(&[0.0_f64; 8]), 1.0, 0.0);
        assert_close(f64::from(normalization_scale::<f32>(&[0.0; 8])), 1.0, 0.0);
    }

    #[test]
    fn srgb_transfer_round_trips_signed_and_hdr_values() {
        for &value in &[-4.0_f64, -1.0, -0.25, 0.0, 0.003, 0.25, 1.0, 2.0, 1.0e4] {
            let transfer = SrgbTransfer::<f64>::new();
            let encoded = transfer.encode(value);
            assert_close(transfer.decode(encoded), value, 2.0e-12);
        }
        let transfer = SrgbTransfer::<f64>::new();
        assert_close(transfer.encode(-0.5), -transfer.encode(0.5), 2.0e-12);
        assert!(transfer.encode(2.0) > 1.0);
    }

    #[test]
    fn parallel_normalization_scale_matches_bruteforce_bit_for_bit() {
        let ramp_f32: Vec<f32> = (0..100_000)
            .map(|i| {
                let sign = if i % 3 == 0 { -1.0 } else { 1.0 };
                sign * ((i as f32) * 0.001_23 + 1.0e-7)
            })
            .collect();
        let expected_f32 = normalization_scale_small(&ramp_f32, false).unwrap();
        let actual_f32 = normalization_scale(&ramp_f32);
        assert_eq!(actual_f32.to_bits(), expected_f32.to_bits());

        let constant_f64 = vec![0.42_f64; 100_000];
        assert_eq!(
            normalization_scale(&constant_f64).to_bits(),
            0.42_f64.to_bits()
        );

        let mixed_f64: Vec<f64> = (0..100_000)
            .map(|i| {
                if i % 7 == 0 {
                    0.0
                } else {
                    (i as f64 + 1.0) * 1.0e-9
                }
            })
            .collect();
        let expected_f64 = normalization_scale_small(&mixed_f64, true).unwrap();
        let actual_f64 = normalization_scale_checked(&mixed_f64).unwrap();
        assert_eq!(actual_f64.to_bits(), expected_f64.to_bits());

        let mut with_nan = ramp_f32;
        with_nan[77_777] = f32::NAN;
        assert!(normalization_scale_checked(&with_nan).is_err());
        assert_eq!(
            normalization_scale(&with_nan).to_bits(),
            normalization_scale_small(&with_nan, false)
                .unwrap()
                .to_bits()
        );
    }

    #[test]
    fn normalization_scale_handles_subnormals_signed_zero_inf_and_clustered_buckets() {
        let sub = f32::MIN_POSITIVE * 0.5;
        let special = [-0.0_f32, 0.0, sub, -sub, f32::INFINITY, f32::NEG_INFINITY];
        assert_eq!(
            normalization_scale(&special).to_bits(),
            normalization_scale_small(&special, false)
                .unwrap()
                .to_bits()
        );
        assert!(normalization_scale_checked(&special).is_err());

        // Clustered values in the same top 11-bit and middle 10-bit buckets,
        // forcing Pass 2 and Pass 3 exact 31-bit resolution on f32.
        let base_bits = 1.0_f32.to_bits();
        let clustered: Vec<f32> = (0..200_000_u32)
            .map(|i| f32::from_bits(base_bits + (i & 0x3FF)))
            .collect();
        let expected = normalization_scale_small(&clustered, false).unwrap();
        let actual = normalization_scale_checked(&clustered).unwrap();
        assert_eq!(actual.to_bits(), expected.to_bits());
    }
}
