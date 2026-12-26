use generic_num::num;
use rayon::prelude::*;

use crate::error::PreprocessError;
use crate::metadata::Levels;
use crate::protocol::IPreprocessor;
use crate::{CroppedMosaic, MonoImage, NormalizedMosaic, RawFloat};
pub struct Preprocessor;
impl<T> IPreprocessor<T> for Preprocessor
where
    T: RawFloat,
{
    fn process(
        &self,
        decoded: CroppedMosaic<T>,
        levels: &Levels,
    ) -> Result<NormalizedMosaic<T>, PreprocessError> {
        let image = decoded.into_image();
        let (width, height) = image.dimensions();
        let (w, h) = (width as usize, height as usize);

        validate_levels(w, h, levels)?;
        let prepared = prepare_levels::<T>(w, levels);

        let mut raw = image.into_raw();
        let expected = w.checked_mul(h).ok_or(PreprocessError::ImageTooLarge {
            width: w,
            height: h,
        })?;
        if raw.len() < expected {
            return Err(PreprocessError::InvalidSampleCount {
                expected,
                actual: raw.len(),
            });
        }
        raw.truncate(expected);

        let rows_per_band = band_rows(w, h, std::mem::size_of::<T>());
        raw.par_chunks_mut(w * rows_per_band)
            .enumerate()
            .for_each(|(band, rows)| {
                for (r, row) in rows.chunks_exact_mut(w).enumerate() {
                    prepared.normalize_row_in_place(band * rows_per_band + r, row);
                }
            });

        let normalized =
            MonoImage::from_raw(width, height, raw).expect("pixel count matches image dimensions");
        Ok(NormalizedMosaic::new(normalized))
    }
}

pub(crate) enum PreparedLevels<T> {
    Periodic2 {
        rows: Vec<([T; 2], [T; 2])>,
        ph: usize,
    },
    Periodic {
        tables: Vec<(Vec<T>, Vec<T>)>,
        ph: usize,
    },
    PerRow {
        base: Vec<Vec<T>>,
        dv: Vec<T>,
        white: T,
        ph: usize,
    },
}

impl<T: RawFloat> PreparedLevels<T> {
    #[inline]
    pub(crate) fn normalize_row_in_place(&self, y: usize, row: &mut [T]) {
        match self {
            Self::Periodic2 { rows, ph } => {
                let (b, inv) = rows[y % *ph];
                if let Some(row_f32) = crate::simd::try_cast_slice_mut::<T, f32>(row) {
                    let b_f32 = crate::simd::try_cast_slice::<T, f32>(&b).unwrap();
                    let k_f32 = crate::simd::try_cast_slice::<T, f32>(&inv).unwrap();
                    crate::simd::normalize_row_periodic2_f32(
                        row_f32,
                        [b_f32[0], b_f32[1]],
                        [k_f32[0], k_f32[1]],
                    );
                    return;
                }
                if let Some(row_f64) = crate::simd::try_cast_slice_mut::<T, f64>(row) {
                    let b_f64 = crate::simd::try_cast_slice::<T, f64>(&b).unwrap();
                    let k_f64 = crate::simd::try_cast_slice::<T, f64>(&inv).unwrap();
                    crate::simd::normalize_row_periodic2_f64(
                        row_f64,
                        [b_f64[0], b_f64[1]],
                        [k_f64[0], k_f64[1]],
                    );
                    return;
                }
                for (i, p) in row.iter_mut().enumerate() {
                    *p = (*p - b[i & 1]) * inv[i & 1];
                }
            }
            Self::Periodic { tables, ph } => {
                let (blk, inv) = &tables[y % *ph];
                if let Some(row_f32) = crate::simd::try_cast_slice_mut::<T, f32>(row) {
                    let blk_f32 = crate::simd::try_cast_slice::<T, f32>(blk).unwrap();
                    let inv_f32 = crate::simd::try_cast_slice::<T, f32>(inv).unwrap();
                    crate::simd::normalize_row_tables_f32(row_f32, blk_f32, inv_f32);
                    return;
                }
                if let Some(row_f64) = crate::simd::try_cast_slice_mut::<T, f64>(row) {
                    let blk_f64 = crate::simd::try_cast_slice::<T, f64>(blk).unwrap();
                    let inv_f64 = crate::simd::try_cast_slice::<T, f64>(inv).unwrap();
                    crate::simd::normalize_row_tables_f64(row_f64, blk_f64, inv_f64);
                    return;
                }
                for ((p, &b), &k) in row.iter_mut().zip(blk).zip(inv) {
                    *p = (*p - b) * k;
                }
            }
            Self::PerRow {
                base,
                dv,
                white,
                ph,
            } => {
                let base_row = &base[y % *ph];
                let dv_y = dv[y];
                let white = *white;
                if let Some(row_f32) = crate::simd::try_cast_slice_mut::<T, f32>(row) {
                    let base_f32 = crate::simd::try_cast_slice::<T, f32>(base_row).unwrap();
                    let dv_f32 = crate::simd::try_cast_slice::<T, f32>(std::slice::from_ref(&dv_y))
                        .unwrap()[0];
                    let w_f32 = crate::simd::try_cast_slice::<T, f32>(std::slice::from_ref(&white))
                        .unwrap()[0];
                    crate::simd::normalize_row_per_row_f32(row_f32, base_f32, dv_f32, w_f32);
                    return;
                }
                if let Some(row_f64) = crate::simd::try_cast_slice_mut::<T, f64>(row) {
                    let base_f64 = crate::simd::try_cast_slice::<T, f64>(base_row).unwrap();
                    let dv_f64 = crate::simd::try_cast_slice::<T, f64>(std::slice::from_ref(&dv_y))
                        .unwrap()[0];
                    let w_f64 = crate::simd::try_cast_slice::<T, f64>(std::slice::from_ref(&white))
                        .unwrap()[0];
                    crate::simd::normalize_row_per_row_f64(row_f64, base_f64, dv_f64, w_f64);
                    return;
                }
                let zero = T::zero();
                for (p, &b0) in row.iter_mut().zip(base_row) {
                    let b = b0 + dv_y;
                    let range = white - b;
                    let v = (*p - b) / range;
                    *p = if range > zero { v } else { zero };
                }
            }
        }
    }

    #[inline]
    pub(crate) fn cast_and_normalize_row<S: image::Primitive + 'static>(
        &self,
        y: usize,
        src: &[S],
        dst: &mut [T],
    ) {
        match self {
            Self::Periodic2 { rows, ph } => {
                let (b, inv) = rows[y % *ph];
                if crate::simd::cast_and_normalize_periodic2(src, dst, b, inv) {
                    return;
                }
                for (i, (o, &s)) in dst.iter_mut().zip(src).enumerate() {
                    let p: T = num!(s);
                    *o = (p - b[i & 1]) * inv[i & 1];
                }
            }
            Self::Periodic { tables, ph } => {
                let (blk, inv) = &tables[y % *ph];
                if crate::simd::cast_and_normalize_tables(src, dst, blk, inv) {
                    return;
                }
                for ((o, &s), (&b, &k)) in dst.iter_mut().zip(src).zip(blk.iter().zip(inv)) {
                    let p: T = num!(s);
                    *o = (p - b) * k;
                }
            }
            Self::PerRow {
                base,
                dv,
                white,
                ph,
            } => {
                let base_row = &base[y % *ph];
                let dv_y = dv[y];
                let white = *white;
                if crate::simd::cast_and_normalize_per_row(src, dst, base_row, dv_y, white) {
                    return;
                }
                let zero = T::zero();
                for ((o, &s), &b0) in dst.iter_mut().zip(src).zip(base_row) {
                    let p: T = num!(s);
                    let b = b0 + dv_y;
                    let range = white - b;
                    let v = (p - b) / range;
                    *o = if range > zero { v } else { zero };
                }
            }
        }
    }
}

pub(crate) fn prepare_levels<T: RawFloat>(w: usize, levels: &Levels) -> PreparedLevels<T> {
    let pw = levels.black.width() as usize;
    let ph = levels.black.height() as usize;
    let pattern: Vec<T> = levels.black.as_raw().iter().map(|v| num!(*v)).collect();
    let white: T = num!(levels.white);
    let zero = T::zero();

    if levels.black_delta_h.is_empty() && levels.black_delta_v.is_empty() && (pw == 1 || pw == 2) {
        let rows = (0..ph)
            .map(|py| {
                let b0 = pattern[py * pw];
                let b1 = if pw == 2 { pattern[py * pw + 1] } else { b0 };
                let r0 = white - b0;
                let r1 = white - b1;
                let (blk0, inv0) = if r0 > zero {
                    (b0, T::one() / r0)
                } else {
                    (zero, zero)
                };
                let (blk1, inv1) = if r1 > zero {
                    (b1, T::one() / r1)
                } else {
                    (zero, zero)
                };
                ([blk0, blk1], [inv0, inv1])
            })
            .collect();
        return PreparedLevels::Periodic2 { rows, ph };
    }

    let delta_h: Option<Vec<T>> = (!levels.black_delta_h.is_empty())
        .then(|| levels.black_delta_h.iter().map(|v| num!(*v)).collect());
    let delta_v: Option<Vec<T>> = (!levels.black_delta_v.is_empty())
        .then(|| levels.black_delta_v.iter().map(|v| num!(*v)).collect());

    // Full-width black row per pattern phase (ph rows, usually 2).
    // Folds in delta_h, so the inner loop has no modulo/cycle.
    let base: Vec<Vec<T>> = (0..ph)
        .map(|py| {
            (0..w)
                .map(|x| {
                    let b = pattern[py * pw + x % pw];
                    delta_h.as_ref().map_or(b, |d| b + d[x])
                })
                .collect()
        })
        .collect();

    match delta_v {
        None => {
            let tables: Vec<(Vec<T>, Vec<T>)> = base
                .iter()
                .map(|row| {
                    let mut blk = Vec::with_capacity(w);
                    let mut inv = Vec::with_capacity(w);
                    for &b in row {
                        let range = white - b;
                        if range > zero {
                            blk.push(b);
                            inv.push(T::one() / range);
                        } else {
                            blk.push(zero);
                            inv.push(zero);
                        }
                    }
                    (blk, inv)
                })
                .collect();
            PreparedLevels::Periodic { tables, ph }
        }
        Some(dv) => PreparedLevels::PerRow {
            base,
            dv,
            white,
            ph,
        },
    }
}

pub(crate) fn band_rows(w: usize, h: usize, elem_size: usize) -> usize {
    let target_bytes = crate::utils::l2_cache_bytes() / 4; // headroom for tables, shared L2, hybrid cores
    let by_bytes = (target_bytes / (w * elem_size).max(1)).max(1);

    // Aim for several bands per thread so rayon can load-balance.
    let threads = rayon::current_num_threads();
    let by_threads = h.div_ceil(threads * 4).max(1);

    by_bytes.min(by_threads)
}
pub(crate) fn validate_levels(
    width: usize,
    height: usize,
    levels: &Levels,
) -> Result<(), PreprocessError> {
    if width == 0 || height == 0 {
        return Err(PreprocessError::EmptyImage);
    }
    if levels.black.width() == 0 || levels.black.height() == 0 {
        return Err(PreprocessError::InvalidBlackPattern);
    }
    if !levels.black_delta_h.is_empty() && levels.black_delta_h.len() != width {
        return Err(PreprocessError::BlackDeltaWidthMismatch {
            expected: width,
            actual: levels.black_delta_h.len(),
        });
    }
    if !levels.black_delta_v.is_empty() && levels.black_delta_v.len() != height {
        return Err(PreprocessError::BlackDeltaHeightMismatch {
            expected: height,
            actual: levels.black_delta_v.len(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(black: MonoImage<f64>) -> Levels {
        Levels {
            black,
            black_delta_h: Vec::new(),
            black_delta_v: Vec::new(),
            white: 1.0,
        }
    }

    #[test]
    fn normalizes_with_repeated_black_pattern() -> Result<(), PreprocessError> {
        let image = MonoImage::from_raw(3, 2, vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6])
            .expect("image dimensions");
        let black =
            MonoImage::from_raw(2, 2, vec![0.0, 0.1, 0.2, 0.3]).expect("black-level dimensions");
        let output = Preprocessor.process(CroppedMosaic::new(image), &levels(black))?;
        assert_eq!(output.image().dimensions(), (3, 2));
        assert!(output.image().as_raw().iter().all(|value| *value > 0.0));
        Ok(())
    }

    #[test]
    fn preserves_sub_black_negative_samples() -> Result<(), PreprocessError> {
        let image = MonoImage::from_raw(1, 1, vec![0.1_f64]).expect("image dimensions");
        let black = MonoImage::from_raw(1, 1, vec![0.2_f64]).expect("black-level dimensions");
        let mut level_data = levels(black);
        level_data.white = 1.2;
        let output = Preprocessor.process(CroppedMosaic::new(image), &level_data)?;
        assert!((output.image().as_raw()[0] - -0.1).abs() < 1.0e-12);

        let image = MonoImage::from_raw(1, 1, vec![0.1_f64]).expect("image dimensions");
        let black = MonoImage::from_raw(1, 1, vec![0.0_f64]).expect("black-level dimensions");
        let mut level_data = levels(black);
        level_data.black_delta_v = vec![0.25];
        level_data.white = 1.25;
        let output = Preprocessor.process(CroppedMosaic::new(image), &level_data)?;
        assert!((output.image().as_raw()[0] - -0.15).abs() < 1.0e-12);
        Ok(())
    }

    #[cfg(debug_assertions)]
    #[test]
    fn empty_black_pattern_returns_error() {
        let image = MonoImage::from_raw(1, 1, vec![1.0]).expect("image dimensions");
        let black = MonoImage::new(0, 0);
        let error = Preprocessor
            .process(CroppedMosaic::new(image), &levels(black))
            .expect_err("empty black pattern must fail");
        assert_eq!(error, PreprocessError::InvalidBlackPattern);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn black_delta_lengths_are_checked() {
        let image = MonoImage::from_raw(2, 2, vec![1.0; 4]).expect("image dimensions");
        let black = MonoImage::from_raw(2, 2, vec![0.0; 4]).expect("black-level dimensions");
        let mut level_data = levels(black);
        level_data.black_delta_h = vec![0.0];
        let error = Preprocessor
            .process(CroppedMosaic::new(image), &level_data)
            .expect_err("mismatched horizontal delta must fail");
        assert_eq!(
            error,
            PreprocessError::BlackDeltaWidthMismatch {
                expected: 2,
                actual: 1
            }
        );

        let image = MonoImage::from_raw(2, 2, vec![1.0; 4]).expect("image dimensions");
        let black = MonoImage::from_raw(2, 2, vec![0.0; 4]).expect("black-level dimensions");
        let mut level_data = levels(black);
        level_data.black_delta_v = vec![0.0];
        let error = Preprocessor
            .process(CroppedMosaic::new(image), &level_data)
            .expect_err("mismatched vertical delta must fail");
        assert_eq!(
            error,
            PreprocessError::BlackDeltaHeightMismatch {
                expected: 2,
                actual: 1
            }
        );
    }

    #[test]
    fn cropped_image_ignores_retained_source_samples() -> Result<(), PreprocessError> {
        let mut image = MonoImage::from_raw(4, 2, (0..8).map(|value| value as f32).collect())
            .expect("image dimensions");
        image.crop_in_place(image::math::Rect {
            x: 1,
            y: 0,
            width: 3,
            height: 2,
        });
        let black = MonoImage::from_raw(2, 2, vec![0.0; 4]).expect("black-level dimensions");
        let output = Preprocessor.process(CroppedMosaic::new(image), &levels(black))?;
        assert_eq!(output.image().dimensions(), (3, 2));
        Ok(())
    }
}
