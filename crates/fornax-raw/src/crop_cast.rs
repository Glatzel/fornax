use fornax_core::MonoImage;
use generic_num::num;
use image::math::Rect;
use rayon::prelude::*;

use crate::error::{DecodeError, PreprocessError};
use crate::metadata::Levels;
use crate::preprocessor::{band_rows, prepare_levels, validate_levels};
use crate::{CroppedMosaic, NormalizedMosaic, RawFloat};

/// Crops an image to `area` and converts every retained sample to `T`.
///
/// The output allocation goes through the shared large-allocation policy.
///
/// # Errors
///
/// Returns [`DecodeError::InvalidInput`] if the requested crop cannot form an
/// image or if the output layout overflows.
#[doc(hidden)]
pub fn crop_and_cast<S, T>(image: MonoImage<S>, area: Rect) -> Result<CroppedMosaic<T>, DecodeError>
where
    S: image::Primitive + Send + Sync + 'static,
    T: RawFloat,
{
    let (src_w, src_h) = image.dimensions();
    let (x, y) = (area.x as usize, area.y as usize);
    let (w, h) = (area.width as usize, area.height as usize);

    if w == 0 || h == 0 || x + w > src_w as usize || y + h > src_h as usize {
        return Err(DecodeError::InvalidInput(
            "crop area is out of bounds".into(),
        ));
    }

    let stride = src_w as usize;
    let source: &[S] = image.as_raw(); // borrow, no copy

    let mut samples = fornax_large_alloc::zeroed_samples(w * h).map_err(|error| {
        DecodeError::InvalidInput(format!("cropped mosaic allocation failed: {error}").into())
    })?;

    let rows_per_band = band_rows(w, h, std::mem::size_of::<T>());
    samples
        .par_chunks_mut(w * rows_per_band)
        .enumerate()
        .for_each(|(band, out_band)| {
            for (r, out_row) in out_band.chunks_exact_mut(w).enumerate() {
                let row = band * rows_per_band + r;
                let start = (y + row) * stride + x;
                let src = &source[start..start + w];
                if !crate::simd::cast_row(src, out_row) {
                    for (o, &v) in out_row.iter_mut().zip(src) {
                        *o = num!(v);
                    }
                }
            }
        });

    drop(image);
    MonoImage::from_raw(w as u32, h as u32, samples)
        .map(CroppedMosaic::new)
        .ok_or_else(|| DecodeError::InvalidInput("cropped mosaic dimensions are invalid".into()))
}

/// Crops an image to `area`, casts every retained sample to `T`, and
/// normalizes black/white levels in a single parallel pass.
///
/// The output allocation goes through the shared large-allocation policy.
///
/// # Errors
///
/// Returns [`PreprocessError`] if the requested crop is out of bounds, the
/// levels are invalid, or the output layout overflows.
#[doc(hidden)]
pub fn crop_and_normalize<S, T>(
    image: MonoImage<S>,
    area: Rect,
    levels: &Levels,
) -> Result<NormalizedMosaic<T>, PreprocessError>
where
    S: image::Primitive + Send + Sync + 'static,
    T: RawFloat,
{
    let (src_w, src_h) = image.dimensions();
    let (x, y) = (area.x as usize, area.y as usize);
    let (w, h) = (area.width as usize, area.height as usize);

    if w == 0 || h == 0 || x + w > src_w as usize || y + h > src_h as usize {
        return Err(PreprocessError::InvalidInput(
            "crop area is out of bounds".into(),
        ));
    }

    validate_levels(w, h, levels)?;
    let prepared = prepare_levels::<T>(w, levels);

    let stride = src_w as usize;
    let source: &[S] = image.as_raw();
    let len = w.checked_mul(h).ok_or(PreprocessError::ImageTooLarge {
        width: w,
        height: h,
    })?;
    let mut samples = fornax_large_alloc::zeroed_samples(len).map_err(|error| {
        PreprocessError::InvalidInput(
            format!("normalized mosaic allocation failed: {error}").into(),
        )
    })?;

    let rows_per_band = band_rows(w, h, std::mem::size_of::<T>());
    samples
        .par_chunks_mut(w * rows_per_band)
        .enumerate()
        .for_each(|(band, out_band)| {
            for (r, out_row) in out_band.chunks_exact_mut(w).enumerate() {
                let row = band * rows_per_band + r;
                let start = (y + row) * stride + x;
                let src = &source[start..start + w];
                prepared.cast_and_normalize_row(row, src, out_row);
            }
        });

    drop(image);
    MonoImage::from_raw(w as u32, h as u32, samples)
        .map(NormalizedMosaic::new)
        .ok_or_else(|| {
            PreprocessError::InvalidInput("normalized mosaic dimensions are invalid".into())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preprocessor::Preprocessor;
    use crate::protocol::IPreprocessor;

    fn sample_levels(black: MonoImage<f64>, dh: Vec<f64>, dv: Vec<f64>, white: f64) -> Levels {
        Levels {
            black,
            black_delta_h: dh,
            black_delta_v: dv,
            white,
        }
    }

    #[test]
    fn crop_and_normalize_matches_two_step_u16_and_f32() {
        let w = 16_u32;
        let h = 12_u32;
        let area = Rect {
            x: 2,
            y: 2,
            width: 12,
            height: 8,
        };
        let u16_data: Vec<u16> = (0..w * h).map(|i| 400 + (i as u16 * 37) % 16000).collect();
        let black = MonoImage::from_raw(2, 2, vec![512.0, 515.0, 518.0, 520.0]).unwrap();
        let dh = (0..12).map(|x| x as f64 * 0.5).collect::<Vec<_>>();
        let dv = (0..8).map(|y| y as f64 * 0.25).collect::<Vec<_>>();

        for levels in [
            sample_levels(black.clone(), Vec::new(), Vec::new(), 16383.0),
            sample_levels(black.clone(), dh, dv, 16383.0),
        ] {
            let src_a = MonoImage::from_raw(w, h, u16_data.clone()).unwrap();
            let src_b = MonoImage::from_raw(w, h, u16_data.clone()).unwrap();

            let fused = crop_and_normalize::<u16, f32>(src_a, area, &levels).unwrap();
            let cropped = crop_and_cast::<u16, f32>(src_b, area).unwrap();
            let two_step = Preprocessor.process(cropped, &levels).unwrap();
            assert_eq!(fused.image().as_raw(), two_step.image().as_raw());

            let f32_data: Vec<f32> = u16_data.iter().map(|&v| v as f32).collect();
            let fused_f = crop_and_normalize::<f32, f64>(
                MonoImage::from_raw(w, h, f32_data.clone()).unwrap(),
                area,
                &levels,
            )
            .unwrap();
            let two_step_f = Preprocessor
                .process(
                    crop_and_cast::<f32, f64>(MonoImage::from_raw(w, h, f32_data).unwrap(), area)
                        .unwrap(),
                    &levels,
                )
                .unwrap();
            assert_eq!(fused_f.image().as_raw(), two_step_f.image().as_raw());
        }
    }

    #[test]
    fn crop_and_normalize_validates_bounds_and_levels() {
        let img = MonoImage::from_raw(4, 4, vec![100_u16; 16]).unwrap();
        let bad_area = Rect {
            x: 2,
            y: 2,
            width: 4,
            height: 2,
        };
        let levels = sample_levels(
            MonoImage::from_raw(2, 2, vec![0.0; 4]).unwrap(),
            Vec::new(),
            Vec::new(),
            1000.0,
        );
        assert!(crop_and_normalize::<u16, f32>(img.clone(), bad_area, &levels).is_err());

        let bad_levels = sample_levels(
            MonoImage::from_raw(2, 2, vec![0.0; 4]).unwrap(),
            vec![0.0; 3],
            Vec::new(),
            1000.0,
        );
        let ok_area = Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        };
        assert!(crop_and_normalize::<u16, f32>(img, ok_area, &bad_levels).is_err());
    }
}
