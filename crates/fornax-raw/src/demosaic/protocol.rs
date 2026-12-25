use rayon::prelude::*;

use crate::error::DemosaicError;
use crate::{BayerPattern, MonoImage, RawFloat, RgbImage};

/// Deferred demosaic execution plan.
///
/// Constructing a plan validates geometry and algorithm options without
/// allocating the full RGB output buffer or spawning Rayon work. Calling
/// [`IDemosaicPlan::render_with`] allocates one THP-backed [`RgbImage`] and
/// executes the algorithm inside the caller's Rayon pool, optionally fusing
/// downstream pixel-level post-processing.
///
/// # Examples
///
/// ```
/// use fornax_raw::demosaic::{Demosaic, IDemosaic, IDemosaicPlan};
/// use fornax_raw::{BayerPattern, MonoImage};
///
/// let mosaic = MonoImage::from_raw(2, 2, vec![0.25_f32; 4]).unwrap();
/// let plan = Demosaic::Linear
///     .demosaic(&mosaic, BayerPattern::RGGB)
///     .unwrap();
/// assert_eq!(plan.dimensions(), (2, 2));
/// let rgb = plan.render().unwrap();
/// assert_eq!(rgb.dimensions(), (2, 2));
/// ```
pub trait IDemosaicPlan<T: RawFloat + Send + Sync>: Send {
    /// Returns the RGB output dimensions in pixels.
    fn dimensions(&self) -> (u32, u32);

    /// Executes the demosaic plan into one [`RgbImage`] and applies `post`
    /// to each output row slice (`width * 3` samples).
    fn render_with(self, post: impl Fn(&mut [T]) + Sync) -> Result<RgbImage<T>, DemosaicError>
    where
        Self: Sized;

    /// Executes the demosaic plan into one [`RgbImage`].
    fn render(self) -> Result<RgbImage<T>, DemosaicError>
    where
        Self: Sized,
    {
        self.render_with(|_| {})
    }
}

pub(super) fn alloc_rgb_thp_vec<T: RawFloat>(
    width: u32,
    height: u32,
) -> Result<Vec<T>, DemosaicError> {
    let w = width as usize;
    let h = height as usize;
    let len =
        w.checked_mul(h)
            .and_then(|px| px.checked_mul(3))
            .ok_or(DemosaicError::ImageTooLarge {
                width: w,
                height: h,
            })?;
    fornax_large_alloc::zeroed_samples(len).map_err(|_| DemosaicError::ImageTooLarge {
        width: w,
        height: h,
    })
}

pub(super) fn alloc_rgb_thp<T: RawFloat>(
    width: u32,
    height: u32,
) -> Result<RgbImage<T>, DemosaicError> {
    let values = alloc_rgb_thp_vec(width, height)?;
    Ok(RgbImage::from_raw(width, height, values)
        .expect("demosaic output dimensions match the allocated buffer"))
}

pub(super) fn render_row_streaming<T: RawFloat + Send + Sync>(
    width: u32,
    height: u32,
    fill_rows: impl Fn(usize, &mut [T]) + Sync,
    post: impl Fn(&mut [T]) + Sync,
) -> Result<RgbImage<T>, DemosaicError> {
    let mut img = alloc_rgb_thp(width, height)?;
    if width == 0 || height == 0 {
        return Ok(img);
    }
    let threads = rayon::current_num_threads();
    let rows_per_task = (height as usize / (threads * 4)).clamp(8, 128);
    let row_stride = width as usize * 3;
    let raw_out: &mut [T] = &mut img;

    raw_out
        .par_chunks_mut(row_stride * rows_per_task)
        .enumerate()
        .for_each(|(i, chunk)| {
            let y0 = i * rows_per_task;
            fill_rows(y0, chunk);
            for row in chunk.chunks_exact_mut(row_stride) {
                post(row);
            }
        });
    Ok(img)
}

pub(super) fn apply_post_in_place<T>(image: &mut RgbImage<T>, post: impl Fn(&mut [T]) + Sync)
where
    T: RawFloat + Send + Sync,
{
    let width = image.width() as usize;
    let height = image.height() as usize;
    if width == 0 || height == 0 {
        return;
    }
    let threads = rayon::current_num_threads();
    let rows_per_task = (height / (threads * 4)).clamp(8, 128);
    let row_stride = width * 3;

    image
        .as_mut()
        .par_chunks_mut(row_stride * rows_per_task)
        .for_each(|chunk| {
            for row in chunk.chunks_exact_mut(row_stride) {
                post(row);
            }
        });
}

/// Builds a deferred demosaic plan from a normalized Bayer mosaic.
///
/// # Errors
///
/// Returns [`DemosaicError`] when the mosaic geometry or Bayer pattern cannot
/// be processed by the implementation.
///
/// # Examples
///
/// ```
/// use fornax_raw::demosaic::{Demosaic, IDemosaic, IDemosaicPlan};
/// use fornax_raw::{BayerPattern, MonoImage};
///
/// let mosaic = MonoImage::from_raw(2, 2, vec![0.25_f32; 4]).unwrap();
/// let plan = Demosaic::Linear
///     .demosaic(&mosaic, BayerPattern::RGGB)
///     .unwrap();
/// assert_eq!(plan.dimensions(), (2, 2));
/// ```
pub trait IDemosaic<T: RawFloat + Send + Sync> {
    /// Builds a deferred demosaic plan for `bayer` using `pattern`.
    fn demosaic<'a>(
        &self,
        bayer: &'a MonoImage<T>,
        pattern: BayerPattern,
    ) -> Result<impl IDemosaicPlan<T> + 'a, DemosaicError>;
}
