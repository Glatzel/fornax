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

    /// Executes the demosaic plan directly into caller-owned `dst`
    /// (`len == width * height * 3`), applying `post` to each contiguous
    /// RGB segment (length divisible by 3) while cache-hot.
    fn render_into(
        self,
        dst: &mut [T],
        post: impl Fn(&mut [T]) + Sync,
    ) -> Result<(), DemosaicError>
    where
        Self: Sized;

    /// Executes the demosaic plan and streams cache-hot RGB segments into a
    /// caller-owned `dst` of any `Out: Send` (e.g., `u8`, `u16`, `f32`) via
    /// `write_segment(src_rgb, dst_out)` (`src_rgb.len() == dst_out.len()`).
    fn render_into_mapped<Out: Send>(
        self,
        dst: &mut [Out],
        write_segment: impl Fn(&mut [T], &mut [Out]) + Sync,
    ) -> Result<(), DemosaicError>
    where
        Self: Sized;

    /// Executes the demosaic plan into one [`RgbImage`] and applies `post`
    /// to each output row slice (`width * 3` samples).
    fn render_with(self, post: impl Fn(&mut [T]) + Sync) -> Result<RgbImage<T>, DemosaicError>
    where
        Self: Sized,
    {
        let (width, height) = self.dimensions();
        let mut img = alloc_rgb_thp(width, height)?;
        self.render_into(img.as_mut(), post)?;
        Ok(img)
    }

    /// Executes the demosaic plan into one [`RgbImage`].
    fn render(self) -> Result<RgbImage<T>, DemosaicError>
    where
        Self: Sized,
    {
        self.render_with(|_| {})
    }
}

pub(super) fn validate_rgb_dst_len(
    width: u32,
    height: u32,
    actual: usize,
) -> Result<(), DemosaicError> {
    let w = width as usize;
    let h = height as usize;
    let expected =
        w.checked_mul(h)
            .and_then(|px| px.checked_mul(3))
            .ok_or(DemosaicError::ImageTooLarge {
                width: w,
                height: h,
            })?;
    if actual != expected {
        return Err(DemosaicError::InvalidSampleCount { expected, actual });
    }
    Ok(())
}

pub(super) fn alloc_rgb_thp_vec<T: bytemuck::Zeroable>(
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

pub(super) fn alloc_rgb_thp<T: image::Primitive + bytemuck::Zeroable>(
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
    dst: &mut [T],
    fill_rows: impl Fn(usize, &mut [T]) + Sync,
    post: impl Fn(&mut [T]) + Sync,
) -> Result<(), DemosaicError> {
    validate_rgb_dst_len(width, height, dst.len())?;
    if width == 0 || height == 0 {
        return Ok(());
    }
    let threads = rayon::current_num_threads();
    let rows_per_task = (height as usize / (threads * 4)).clamp(8, 128);
    let row_stride = width as usize * 3;

    dst.par_chunks_mut(row_stride * rows_per_task)
        .enumerate()
        .for_each(|(i, chunk)| {
            let y0 = i * rows_per_task;
            fill_rows(y0, chunk);
            for row in chunk.chunks_exact_mut(row_stride) {
                post(row);
            }
        });
    Ok(())
}

pub(super) fn render_row_streaming_mapped<T: RawFloat + Send + Sync, Out: Send>(
    width: u32,
    height: u32,
    dst: &mut [Out],
    fill_rows: impl Fn(usize, &mut [T]) + Sync,
    write_segment: impl Fn(&mut [T], &mut [Out]) + Sync,
) -> Result<(), DemosaicError> {
    validate_rgb_dst_len(width, height, dst.len())?;
    if width == 0 || height == 0 {
        return Ok(());
    }
    let threads = rayon::current_num_threads();
    let rows_per_task = (height as usize / (threads * 4)).clamp(8, 128);
    let row_stride = width as usize * 3;

    dst.par_chunks_mut(row_stride * rows_per_task)
        .enumerate()
        .for_each_init(
            || vec![T::zero(); row_stride * rows_per_task],
            |scratch, (i, dst_chunk)| {
                let y0 = i * rows_per_task;
                let buf = &mut scratch[..dst_chunk.len()];
                fill_rows(y0, buf);
                for (src_row, dst_row) in buf
                    .chunks_exact_mut(row_stride)
                    .zip(dst_chunk.chunks_exact_mut(row_stride))
                {
                    write_segment(src_row, dst_row);
                }
            },
        );
    Ok(())
}

pub(super) struct TileTarget<'a, Out> {
    pub(super) tile_y: usize,
    pub(super) tile_x: usize,
    pub(super) row_start: usize,
    pub(super) col_start: usize,
    pub(super) col_end: usize,
    pub(super) rows: Vec<&'a mut [Out]>,
}

pub(super) fn split_tile_targets<'a, Out>(
    mut dst: &'a mut [Out],
    width: usize,
    row_ranges: &[(usize, usize)],
    col_ranges: &[(usize, usize)],
) -> Vec<TileTarget<'a, Out>> {
    let tiles_y = row_ranges.len();
    let tiles_x = col_ranges.len();
    let mut targets = Vec::with_capacity(tiles_y * tiles_x);
    for (tile_y, &(r0, r1)) in row_ranges.iter().enumerate() {
        for (tile_x, &(c0, c1)) in col_ranges.iter().enumerate() {
            targets.push(TileTarget {
                tile_y,
                tile_x,
                row_start: r0,
                col_start: c0,
                col_end: c1,
                rows: Vec::with_capacity(r1 - r0),
            });
        }
    }

    let row_stride = width * 3;
    for (tile_y, &(r0, r1)) in row_ranges.iter().enumerate() {
        let band_rows = r1 - r0;
        let (band, rest) = dst.split_at_mut(band_rows * row_stride);
        dst = rest;
        for mut row_slice in band.chunks_exact_mut(row_stride) {
            for (tile_x, &(c0, c1)) in col_ranges.iter().enumerate() {
                let (seg, tail) = row_slice.split_at_mut((c1 - c0) * 3);
                row_slice = tail;
                targets[tile_y * tiles_x + tile_x].rows.push(seg);
            }
        }
    }

    targets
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
