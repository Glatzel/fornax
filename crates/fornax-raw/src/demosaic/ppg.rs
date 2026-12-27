//! Patterned pixel grouping (PPG) Bayer demosaicing.
//!
//! Estimates green at red/blue sites using horizontal and vertical gradients
//! with a local min/max envelope inside a 3-pixel border, reconstructs red/blue
//! at green sites from cardinal color differences inside a 1-pixel border, and
//! reconstructs the remaining channel at red/blue sites from diagonal color
//! differences inside a 1-pixel border.

use generic_num::num;
use rayon::prelude::*;

use super::protocol::{IDemosaicPlan, validate_rgb_dst_len};
use crate::error::DemosaicError;
use crate::{BayerChannel, BayerPattern, MonoImage, RawFloat};

const RED: usize = 0;
const GREEN: usize = 1;
const BLUE: usize = 2;

pub struct PpgPlan<'a, T> {
    raw: &'a [T],
    width: u32,
    height: u32,
    pattern: BayerPattern,
}

impl<T: RawFloat + Send + Sync> IDemosaicPlan<T> for PpgPlan<'_, T> {
    fn dimensions(&self) -> (u32, u32) { (self.width, self.height) }

    fn render_into(
        self,
        dst: &mut [T],
        post: impl Fn(&mut [T]) + Sync,
    ) -> Result<(), DemosaicError> {
        validate_rgb_dst_len(self.width, self.height, dst.len())?;
        if self.width == 0 || self.height == 0 {
            return Ok(());
        }
        let threads = rayon::current_num_threads();
        let rows_per_task = (self.height as usize / (threads * 4)).clamp(8, 128);
        let width = self.width as usize;
        let row_stride = width * 3;

        dst.par_chunks_mut(row_stride * rows_per_task)
            .enumerate()
            .for_each_init(
                || vec![T::zero(); (rows_per_task + 2) * width],
                |green_strip, (i, chunk)| {
                    let y0 = i * rows_per_task;
                    self.fill_rows_with_strip(y0, chunk, green_strip);
                    for row in chunk.chunks_exact_mut(row_stride) {
                        post(row);
                    }
                },
            );
        Ok(())
    }

    fn render_into_mapped<Out: Send>(
        self,
        dst: &mut [Out],
        write_segment: impl Fn(&mut [T], &mut [Out]) + Sync,
    ) -> Result<(), DemosaicError> {
        validate_rgb_dst_len(self.width, self.height, dst.len())?;
        if self.width == 0 || self.height == 0 {
            return Ok(());
        }
        let threads = rayon::current_num_threads();
        let rows_per_task = (self.height as usize / (threads * 4)).clamp(8, 128);
        let width = self.width as usize;
        let row_stride = width * 3;

        dst.par_chunks_mut(row_stride * rows_per_task)
            .enumerate()
            .for_each_init(
                || {
                    (
                        vec![T::zero(); (rows_per_task + 2) * width],
                        vec![T::zero(); row_stride * rows_per_task],
                    )
                },
                |(green_strip, scratch), (i, dst_chunk)| {
                    let y0 = i * rows_per_task;
                    let buf = &mut scratch[..dst_chunk.len()];
                    self.fill_rows_with_strip(y0, buf, green_strip);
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
}

impl<T: RawFloat + Send + Sync> PpgPlan<'_, T> {
    pub(super) fn fill_row_range(&self, y: usize, x_start: usize, x_end: usize, out: &mut [T]) {
        if x_start >= x_end {
            return;
        }
        let width = self.width as usize;
        let height = self.height as usize;
        let gx_start = x_start.saturating_sub(1);
        let gx_end = (x_end + 1).min(width);
        let gw = gx_end - gx_start;
        let gy_start = y.saturating_sub(1);
        let gy_end = (y + 2).min(height);
        let mut green_strip = vec![T::zero(); (gy_end - gy_start) * gw];
        for gy in gy_start..gy_end {
            let row_offset = (gy - gy_start) * gw;
            for gx in gx_start..gx_end {
                green_strip[row_offset + (gx - gx_start)] = self.green_at(gx as u32, gy as u32);
            }
        }
        self.fill_row_slice(y, x_start, x_end, gx_start, gw, gy_start, &green_strip, out);
    }

    #[cfg(test)]
    fn fill_rows(&self, y0: usize, out: &mut [T]) {
        let width = self.width as usize;
        let row_stride = width * 3;
        let chunk_rows = out.len() / row_stride;
        if chunk_rows == 0 {
            return;
        }
        let mut green_strip = vec![T::zero(); (chunk_rows + 2) * width];
        self.fill_rows_with_strip(y0, out, &mut green_strip);
    }

    fn fill_rows_with_strip(&self, y0: usize, out: &mut [T], green_strip: &mut [T]) {
        let width = self.width as usize;
        let height = self.height as usize;
        let row_stride = width * 3;
        let chunk_rows = out.len() / row_stride;
        if chunk_rows == 0 {
            return;
        }

        // Cache green values for the chunk plus a 1-row halo above and below so
        // cardinal/diagonal chroma interpolation never recomputes `green_at`.
        let g_y_start = y0.saturating_sub(1);
        let g_y_end = (y0 + chunk_rows + 1).min(height);
        for y in g_y_start..g_y_end {
            let row_offset = (y - g_y_start) * width;
            self.fill_green_row(y, &mut green_strip[row_offset..row_offset + width]);
        }

        for (dy, row) in out.chunks_exact_mut(row_stride).enumerate() {
            self.fill_row_slice(y0 + dy, 0, width, 0, width, g_y_start, green_strip, row);
        }
    }

    fn fill_green_row(&self, y: usize, green_row: &mut [T]) {
        let width = self.width as usize;
        let height = self.height as usize;
        if y < 3 || y + 3 >= height || width < 7 {
            for (x, slot) in green_row.iter_mut().enumerate() {
                *slot = self.green_at(x as u32, y as u32);
            }
            return;
        }

        for (x, slot) in green_row.iter_mut().enumerate().take(3) {
            *slot = self.green_at(x as u32, y as u32);
        }

        let lane3_is_green = self.pattern.channel_at(3, y as u32).is_green();
        let mut x = 3;
        if let (Some(raw_f32), Some(g_f32)) = (
            crate::simd::try_cast_slice::<T, f32>(self.raw),
            crate::simd::try_cast_slice_mut::<T, f32>(green_row),
        ) {
            x = ppg_simd::fill_green_interior_f32(raw_f32, width, y, lane3_is_green, g_f32);
        } else if let (Some(raw_f64), Some(g_f64)) = (
            crate::simd::try_cast_slice::<T, f64>(self.raw),
            crate::simd::try_cast_slice_mut::<T, f64>(green_row),
        ) {
            x = ppg_simd::fill_green_interior_f64(raw_f64, width, y, lane3_is_green, g_f64);
        }

        while x < width - 3 {
            green_row[x] = self.green_at(x as u32, y as u32);
            x += 1;
        }
        for (x, slot) in green_row.iter_mut().enumerate().take(width).skip(width - 3) {
            *slot = self.green_at(x as u32, y as u32);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_row_slice(
        &self,
        y: usize,
        x_start: usize,
        x_end: usize,
        g_x_start: usize,
        g_stride: usize,
        g_y_start: usize,
        green_strip: &[T],
        out: &mut [T],
    ) {
        let width = self.width as usize;
        let height = self.height as usize;
        let yu = y as u32;

        let interior_start = x_start.max(1);
        let interior_end = x_end.min(width - 1);
        let mut simd_done_end = interior_start;

        if y > 0 && y + 1 < height && interior_end > interior_start + 3 {
            let row_is_r_row = matches!(
                self.pattern.channel_at(0, yu),
                BayerChannel::R | BayerChannel::GRedRow
            );
            let lane0_is_rb = !self
                .pattern
                .channel_at(interior_start as u32, yu)
                .is_green();
            let g_off = (y - g_y_start) * g_stride + (interior_start - 1 - g_x_start);
            let g_prev = &green_strip[g_off - g_stride..];
            let g_cur = &green_strip[g_off..];
            let g_next = &green_strip[g_off + g_stride..];
            let out_off = (interior_start - x_start) * 3;
            let interior_len = interior_end - interior_start;

            if let (Some(raw_f32), Some(gp_f32), Some(gc_f32), Some(gn_f32), Some(out_f32)) = (
                crate::simd::try_cast_slice::<T, f32>(self.raw),
                crate::simd::try_cast_slice::<T, f32>(g_prev),
                crate::simd::try_cast_slice::<T, f32>(g_cur),
                crate::simd::try_cast_slice::<T, f32>(g_next),
                crate::simd::try_cast_slice_mut::<T, f32>(&mut out[out_off..]),
            ) {
                let raw_prev = &raw_f32[(y - 1) * width + interior_start - 1..];
                let raw_cur = &raw_f32[y * width + interior_start - 1..];
                let raw_next = &raw_f32[(y + 1) * width + interior_start - 1..];
                simd_done_end = interior_start
                    + ppg_simd::fill_chroma_interior_f32(
                        raw_prev,
                        raw_cur,
                        raw_next,
                        gp_f32,
                        gc_f32,
                        gn_f32,
                        interior_len,
                        row_is_r_row,
                        lane0_is_rb,
                        out_f32,
                    );
            } else if let (Some(raw_f64), Some(gp_f64), Some(gc_f64), Some(gn_f64), Some(out_f64)) = (
                crate::simd::try_cast_slice::<T, f64>(self.raw),
                crate::simd::try_cast_slice::<T, f64>(g_prev),
                crate::simd::try_cast_slice::<T, f64>(g_cur),
                crate::simd::try_cast_slice::<T, f64>(g_next),
                crate::simd::try_cast_slice_mut::<T, f64>(&mut out[out_off..]),
            ) {
                let raw_prev = &raw_f64[(y - 1) * width + interior_start - 1..];
                let raw_cur = &raw_f64[y * width + interior_start - 1..];
                let raw_next = &raw_f64[(y + 1) * width + interior_start - 1..];
                simd_done_end = interior_start
                    + ppg_simd::fill_chroma_interior_f64(
                        raw_prev,
                        raw_cur,
                        raw_next,
                        gp_f64,
                        gc_f64,
                        gn_f64,
                        interior_len,
                        row_is_r_row,
                        lane0_is_rb,
                        out_f64,
                    );
            }
        }

        let chunks = out.as_chunks_mut::<3>().0;
        for (dx, pixel) in chunks.iter_mut().enumerate() {
            let x = x_start + dx;
            if x >= interior_start && x < simd_done_end {
                continue;
            }
            let xu = x as u32;
            let green = self.green_from_strip(green_strip, g_x_start, g_stride, g_y_start, xu, yu);
            let sensor = self.pattern.channel_at(xu, yu);

            match sensor {
                BayerChannel::R | BayerChannel::B => {
                    let current = sensor_color(sensor);
                    let missing = BLUE - current;
                    pixel[current] = self.raw_at(xu, yu);
                    pixel[GREEN] = green;
                    pixel[missing] = self.opposite_at_non_green(
                        xu,
                        yu,
                        current,
                        green,
                        green_strip,
                        g_x_start,
                        g_stride,
                        g_y_start,
                    );
                }
                BayerChannel::GRedRow | BayerChannel::GBlueRow => {
                    let horizontal = horizontal_color(sensor);
                    pixel[GREEN] = green;
                    pixel[horizontal] = self.opposite_at_green(
                        xu,
                        yu,
                        horizontal,
                        green,
                        green_strip,
                        g_x_start,
                        g_stride,
                        g_y_start,
                    );
                    pixel[BLUE - horizontal] = self.opposite_at_green(
                        xu,
                        yu,
                        BLUE - horizontal,
                        green,
                        green_strip,
                        g_x_start,
                        g_stride,
                        g_y_start,
                    );
                }
            }
        }
    }

    #[inline(always)]
    const fn green_from_strip(
        &self,
        strip: &[T],
        g_x_start: usize,
        g_stride: usize,
        g_y_start: usize,
        x: u32,
        y: u32,
    ) -> T {
        strip[(y as usize - g_y_start) * g_stride + (x as usize - g_x_start)]
    }

    fn green_at(&self, x: u32, y: u32) -> T {
        let sensor = self.pattern.channel_at(x, y);
        if sensor.is_green() {
            return self.raw_at(x, y);
        }
        if self.in_three_pixel_border(x, y) {
            return self.border_channel(x, y, GREEN);
        }

        let center = self.raw_at(x, y);
        let north = self.raw_at(x, y - 1);
        let east = self.raw_at(x + 1, y);
        let south = self.raw_at(x, y + 1);
        let west = self.raw_at(x - 1, y);
        let north2 = self.raw_at(x, y - 2);
        let east2 = self.raw_at(x + 2, y);
        let south2 = self.raw_at(x, y + 2);
        let west2 = self.raw_at(x - 2, y);
        let north3 = self.raw_at(x, y - 3);
        let east3 = self.raw_at(x + 3, y);
        let south3 = self.raw_at(x, y + 3);
        let west3 = self.raw_at(x - 3, y);
        debug_assert_eq!(self.pattern.channel_at(x - 2, y), sensor);
        debug_assert_eq!(self.pattern.channel_at(x + 2, y), sensor);
        debug_assert_eq!(self.pattern.channel_at(x, y - 2), sensor);
        debug_assert_eq!(self.pattern.channel_at(x, y + 2), sensor);
        let horizontal_guess = (west + center + east) * num!(2) - east2 - west2;
        let horizontal_diff =
            ((west2 - center).abs() + (east2 - center).abs() + (west - east).abs()) * num!(3)
                + ((east3 - east).abs() + (west3 - west).abs()) * num!(2);
        let vertical_guess = (north + center + south) * num!(2) - south2 - north2;
        let vertical_diff =
            ((north2 - center).abs() + (south2 - center).abs() + (north - south).abs()) * num!(3)
                + ((south3 - south).abs() + (north3 - north).abs()) * num!(2);

        let (guess, first, second) = if horizontal_diff > vertical_diff {
            (vertical_guess, north, south)
        } else {
            (horizontal_guess, west, east)
        };

        (guess / num!(4))
            .max(first.min(second))
            .min(first.max(second))
    }

    #[allow(clippy::too_many_arguments)]
    fn opposite_at_green(
        &self,
        x: u32,
        y: u32,
        color: usize,
        center_green: T,
        green_strip: &[T],
        g_x_start: usize,
        g_stride: usize,
        g_y_start: usize,
    ) -> T {
        if x == 0 || y == 0 || x + 1 == self.width || y + 1 == self.height {
            return self.border_channel(x, y, color);
        }

        let horizontal = horizontal_color(self.pattern.channel_at(x, y));
        let (first, second, green) = if color == horizontal {
            (
                self.raw_at(x - 1, y),
                self.raw_at(x + 1, y),
                [
                    self.green_from_strip(green_strip, g_x_start, g_stride, g_y_start, x - 1, y),
                    center_green,
                    self.green_from_strip(green_strip, g_x_start, g_stride, g_y_start, x + 1, y),
                ],
            )
        } else {
            (
                self.raw_at(x, y - 1),
                self.raw_at(x, y + 1),
                [
                    self.green_from_strip(green_strip, g_x_start, g_stride, g_y_start, x, y - 1),
                    center_green,
                    self.green_from_strip(green_strip, g_x_start, g_stride, g_y_start, x, y + 1),
                ],
            )
        };

        (first + second + green[1] * num!(2) - green[0] - green[2]) / num!(2)
    }

    #[allow(clippy::too_many_arguments)]
    fn opposite_at_non_green(
        &self,
        x: u32,
        y: u32,
        current: usize,
        center: T,
        green_strip: &[T],
        g_x_start: usize,
        g_stride: usize,
        g_y_start: usize,
    ) -> T {
        let missing = BLUE - current;
        if x == 0 || y == 0 || x + 1 == self.width || y + 1 == self.height {
            return self.border_channel(x, y, missing);
        }

        let ne = self.raw_at(x + 1, y - 1);
        let sw = self.raw_at(x - 1, y + 1);
        let nw = self.raw_at(x - 1, y - 1);
        let se = self.raw_at(x + 1, y + 1);
        let g_ne = self.green_from_strip(green_strip, g_x_start, g_stride, g_y_start, x + 1, y - 1);
        let g_sw = self.green_from_strip(green_strip, g_x_start, g_stride, g_y_start, x - 1, y + 1);
        let g_nw = self.green_from_strip(green_strip, g_x_start, g_stride, g_y_start, x - 1, y - 1);
        let g_se = self.green_from_strip(green_strip, g_x_start, g_stride, g_y_start, x + 1, y + 1);
        let ne_diff = (ne - sw).abs() + (g_ne - center).abs() + (center - g_sw).abs();
        let nw_diff = (nw - se).abs() + (g_nw - center).abs() + (center - g_se).abs();
        let ne_guess = ne + sw + center * num!(2) - g_ne - g_sw;
        let nw_guess = nw + se + center * num!(2) - g_nw - g_se;
        let guess = if ne_diff > nw_diff {
            nw_guess
        } else if ne_diff < nw_diff {
            ne_guess
        } else {
            (ne_guess + nw_guess) / num!(2)
        };
        guess / num!(2)
    }

    fn border_channel(&self, x: u32, y: u32, color: usize) -> T {
        if sensor_color(self.pattern.channel_at(x, y)) == color {
            return self.raw_at(x, y);
        }

        let mut sum = T::zero();
        let mut count = 0_u32;
        for dy in -1_i32..=1 {
            for dx in -1_i32..=1 {
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                if nx < 0 || ny < 0 || nx >= self.width as i32 || ny >= self.height as i32 {
                    continue;
                }
                let nx = nx as u32;
                let ny = ny as u32;
                if sensor_color(self.pattern.channel_at(nx, ny)) == color {
                    sum = sum + self.raw_at(nx, ny);
                    count += 1;
                }
            }
        }
        sum / num!(count)
    }

    const fn in_three_pixel_border(&self, x: u32, y: u32) -> bool {
        x < 3 || y < 3 || x + 3 >= self.width || y + 3 >= self.height
    }

    const fn raw_at(&self, x: u32, y: u32) -> T {
        self.raw[y as usize * self.width as usize + x as usize]
    }
}

#[inline(always)]
const fn sensor_color(channel: BayerChannel) -> usize {
    match channel {
        BayerChannel::R => RED,
        BayerChannel::GRedRow | BayerChannel::GBlueRow => GREEN,
        BayerChannel::B => BLUE,
    }
}

#[inline(always)]
const fn horizontal_color(green_channel: BayerChannel) -> usize {
    match green_channel {
        BayerChannel::GRedRow => RED,
        BayerChannel::GBlueRow => BLUE,
        BayerChannel::R | BayerChannel::B => unreachable!(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DemosaicPpg;

impl DemosaicPpg {
    pub fn plan<'a, T>(
        &self,
        bayer: &'a MonoImage<T>,
        pattern: BayerPattern,
    ) -> Result<PpgPlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        if bayer.width() < 3 || bayer.height() < 3 {
            return Err(DemosaicError::InvalidInput(
                "PPG requires an image at least 3x3".into(),
            ));
        }
        Ok(PpgPlan {
            raw: bayer.as_raw(),
            width: bayer.width(),
            height: bayer.height(),
            pattern,
        })
    }
}

mod ppg_simd {
    use fearless_simd::{Level, Select, Simd, SimdBase, dispatch};

    #[inline(always)]
    fn fill_green_interior_f32_impl<S: Simd>(
        simd: S,
        raw: &[f32],
        width: usize,
        y: usize,
        lane3_is_green: bool,
        green_row: &mut [f32],
    ) -> usize {
        let n = S::f32s::LEN;
        if width < n + 6 {
            return 3;
        }
        let two = S::f32s::splat(simd, 2.0);
        let three = S::f32s::splat(simd, 3.0);
        let quarter = S::f32s::splat(simd, 0.25);

        let even_vals = [
            1.0_f32, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0,
        ];
        let mask_even =
            S::f32s::from_slice(simd, &even_vals[..n]).simd_gt(S::f32s::splat(simd, 0.5));
        let is_green_mask = if lane3_is_green {
            mask_even
        } else {
            !mask_even
        };

        let r_m3 = &raw[(y - 3) * width..];
        let r_m2 = &raw[(y - 2) * width..];
        let r_m1 = &raw[(y - 1) * width..];
        let r_0 = &raw[y * width..];
        let r_p1 = &raw[(y + 1) * width..];
        let r_p2 = &raw[(y + 2) * width..];
        let r_p3 = &raw[(y + 3) * width..];

        let mut x = 3;
        while x + n <= width - 3 {
            let center = S::f32s::from_slice(simd, &r_0[x..x + n]);
            let west = S::f32s::from_slice(simd, &r_0[x - 1..x - 1 + n]);
            let east = S::f32s::from_slice(simd, &r_0[x + 1..x + 1 + n]);
            let west2 = S::f32s::from_slice(simd, &r_0[x - 2..x - 2 + n]);
            let east2 = S::f32s::from_slice(simd, &r_0[x + 2..x + 2 + n]);
            let west3 = S::f32s::from_slice(simd, &r_0[x - 3..x - 3 + n]);
            let east3 = S::f32s::from_slice(simd, &r_0[x + 3..x + 3 + n]);

            let north = S::f32s::from_slice(simd, &r_m1[x..x + n]);
            let south = S::f32s::from_slice(simd, &r_p1[x..x + n]);
            let north2 = S::f32s::from_slice(simd, &r_m2[x..x + n]);
            let south2 = S::f32s::from_slice(simd, &r_p2[x..x + n]);
            let north3 = S::f32s::from_slice(simd, &r_m3[x..x + n]);
            let south3 = S::f32s::from_slice(simd, &r_p3[x..x + n]);

            let h_guess = (west + center + east) * two - east2 - west2;
            let h_diff = ((west2 - center).abs() + (east2 - center).abs() + (west - east).abs())
                * three
                + ((east3 - east).abs() + (west3 - west).abs()) * two;
            let v_guess = (north + center + south) * two - south2 - north2;
            let v_diff =
                ((north2 - center).abs() + (south2 - center).abs() + (north - south).abs()) * three
                    + ((south3 - south).abs() + (north3 - north).abs()) * two;

            let use_v = h_diff.simd_gt(v_diff);
            let guess = use_v.select(v_guess, h_guess);
            let first = use_v.select(north, west);
            let second = use_v.select(south, east);
            let new_g = (guess * quarter)
                .max(first.min(second))
                .min(first.max(second));
            is_green_mask
                .select(center, new_g)
                .store_slice(&mut green_row[x..x + n]);
            x += n;
        }
        x
    }

    #[inline(always)]
    fn fill_green_interior_f64_impl<S: Simd>(
        simd: S,
        raw: &[f64],
        width: usize,
        y: usize,
        lane3_is_green: bool,
        green_row: &mut [f64],
    ) -> usize {
        let n = S::f64s::LEN;
        if width < n + 6 {
            return 3;
        }
        let two = S::f64s::splat(simd, 2.0);
        let three = S::f64s::splat(simd, 3.0);
        let quarter = S::f64s::splat(simd, 0.25);

        let even_vals = [1.0_f64, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
        let mask_even =
            S::f64s::from_slice(simd, &even_vals[..n]).simd_gt(S::f64s::splat(simd, 0.5));
        let is_green_mask = if lane3_is_green {
            mask_even
        } else {
            !mask_even
        };

        let r_m3 = &raw[(y - 3) * width..];
        let r_m2 = &raw[(y - 2) * width..];
        let r_m1 = &raw[(y - 1) * width..];
        let r_0 = &raw[y * width..];
        let r_p1 = &raw[(y + 1) * width..];
        let r_p2 = &raw[(y + 2) * width..];
        let r_p3 = &raw[(y + 3) * width..];

        let mut x = 3;
        while x + n <= width - 3 {
            let center = S::f64s::from_slice(simd, &r_0[x..x + n]);
            let west = S::f64s::from_slice(simd, &r_0[x - 1..x - 1 + n]);
            let east = S::f64s::from_slice(simd, &r_0[x + 1..x + 1 + n]);
            let west2 = S::f64s::from_slice(simd, &r_0[x - 2..x - 2 + n]);
            let east2 = S::f64s::from_slice(simd, &r_0[x + 2..x + 2 + n]);
            let west3 = S::f64s::from_slice(simd, &r_0[x - 3..x - 3 + n]);
            let east3 = S::f64s::from_slice(simd, &r_0[x + 3..x + 3 + n]);

            let north = S::f64s::from_slice(simd, &r_m1[x..x + n]);
            let south = S::f64s::from_slice(simd, &r_p1[x..x + n]);
            let north2 = S::f64s::from_slice(simd, &r_m2[x..x + n]);
            let south2 = S::f64s::from_slice(simd, &r_p2[x..x + n]);
            let north3 = S::f64s::from_slice(simd, &r_m3[x..x + n]);
            let south3 = S::f64s::from_slice(simd, &r_p3[x..x + n]);

            let h_guess = (west + center + east) * two - east2 - west2;
            let h_diff = ((west2 - center).abs() + (east2 - center).abs() + (west - east).abs())
                * three
                + ((east3 - east).abs() + (west3 - west).abs()) * two;
            let v_guess = (north + center + south) * two - south2 - north2;
            let v_diff =
                ((north2 - center).abs() + (south2 - center).abs() + (north - south).abs()) * three
                    + ((south3 - south).abs() + (north3 - north).abs()) * two;

            let use_v = h_diff.simd_gt(v_diff);
            let guess = use_v.select(v_guess, h_guess);
            let first = use_v.select(north, west);
            let second = use_v.select(south, east);
            let new_g = (guess * quarter)
                .max(first.min(second))
                .min(first.max(second));
            is_green_mask
                .select(center, new_g)
                .store_slice(&mut green_row[x..x + n]);
            x += n;
        }
        x
    }

    pub(super) fn fill_green_interior_f32(
        raw: &[f32],
        width: usize,
        y: usize,
        lane3_is_green: bool,
        green_row: &mut [f32],
    ) -> usize {
        dispatch!(Level::new(), simd => fill_green_interior_f32_impl(simd, raw, width, y, lane3_is_green, green_row))
    }

    pub(super) fn fill_green_interior_f64(
        raw: &[f64],
        width: usize,
        y: usize,
        lane3_is_green: bool,
        green_row: &mut [f64],
    ) -> usize {
        dispatch!(Level::new(), simd => fill_green_interior_f64_impl(simd, raw, width, y, lane3_is_green, green_row))
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn fill_chroma_interior_f32_impl<S: Simd>(
        simd: S,
        raw_prev: &[f32],
        raw_cur: &[f32],
        raw_next: &[f32],
        g_prev: &[f32],
        g_cur: &[f32],
        g_next: &[f32],
        len: usize,
        row_is_r_row: bool,
        lane0_is_rb: bool,
        out: &mut [f32],
    ) -> usize {
        let n = S::f32s::LEN;
        if len < n {
            return 0;
        }
        let half = S::f32s::splat(simd, 0.5);
        let two = S::f32s::splat(simd, 2.0);
        let even_vals = [
            1.0_f32, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0,
        ];
        let mask_even =
            S::f32s::from_slice(simd, &even_vals[..n]).simd_gt(S::f32s::splat(simd, 0.5));
        let is_rb = if lane0_is_rb { mask_even } else { !mask_even };

        let mut r_buf = [0.0_f32; 16];
        let mut g_buf = [0.0_f32; 16];
        let mut b_buf = [0.0_f32; 16];

        let mut k = 0;
        while k + n <= len {
            let raw_l = S::f32s::from_slice(simd, &raw_cur[k..k + n]);
            let raw_c = S::f32s::from_slice(simd, &raw_cur[k + 1..k + 1 + n]);
            let raw_r = S::f32s::from_slice(simd, &raw_cur[k + 2..k + 2 + n]);
            let raw_t = S::f32s::from_slice(simd, &raw_prev[k + 1..k + 1 + n]);
            let raw_b = S::f32s::from_slice(simd, &raw_next[k + 1..k + 1 + n]);
            let nw = S::f32s::from_slice(simd, &raw_prev[k..k + n]);
            let ne = S::f32s::from_slice(simd, &raw_prev[k + 2..k + 2 + n]);
            let sw = S::f32s::from_slice(simd, &raw_next[k..k + n]);
            let se = S::f32s::from_slice(simd, &raw_next[k + 2..k + 2 + n]);

            let g_l = S::f32s::from_slice(simd, &g_cur[k..k + n]);
            let g_c = S::f32s::from_slice(simd, &g_cur[k + 1..k + 1 + n]);
            let g_r = S::f32s::from_slice(simd, &g_cur[k + 2..k + 2 + n]);
            let g_t = S::f32s::from_slice(simd, &g_prev[k + 1..k + 1 + n]);
            let g_b = S::f32s::from_slice(simd, &g_next[k + 1..k + 1 + n]);
            let g_nw = S::f32s::from_slice(simd, &g_prev[k..k + n]);
            let g_ne = S::f32s::from_slice(simd, &g_prev[k + 2..k + 2 + n]);
            let g_sw = S::f32s::from_slice(simd, &g_next[k..k + n]);
            let g_se = S::f32s::from_slice(simd, &g_next[k + 2..k + 2 + n]);

            let g2 = g_c * two;
            let h_opp = (raw_l + raw_r + g2 - g_l - g_r) * half;
            let v_opp = (raw_t + raw_b + g2 - g_t - g_b) * half;

            let ne_diff = (ne - sw).abs() + (g_ne - g_c).abs() + (g_c - g_sw).abs();
            let nw_diff = (nw - se).abs() + (g_nw - g_c).abs() + (g_c - g_se).abs();
            let ne_guess = ne + sw + g2 - g_ne - g_sw;
            let nw_guess = nw + se + g2 - g_nw - g_se;
            let diag_guess = ne_diff.simd_gt(nw_diff).select(
                nw_guess,
                ne_diff
                    .simd_lt(nw_diff)
                    .select(ne_guess, (ne_guess + nw_guess) * half),
            ) * half;

            let (r, b) = if row_is_r_row {
                (is_rb.select(raw_c, h_opp), is_rb.select(diag_guess, v_opp))
            } else {
                (is_rb.select(diag_guess, v_opp), is_rb.select(raw_c, h_opp))
            };

            r.store_slice(&mut r_buf[..n]);
            g_c.store_slice(&mut g_buf[..n]);
            b.store_slice(&mut b_buf[..n]);
            let out_slice = &mut out[k * 3..(k + n) * 3];
            for (i, px) in out_slice.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                *px = [r_buf[i], g_buf[i], b_buf[i]];
            }
            k += n;
        }
        k
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn fill_chroma_interior_f64_impl<S: Simd>(
        simd: S,
        raw_prev: &[f64],
        raw_cur: &[f64],
        raw_next: &[f64],
        g_prev: &[f64],
        g_cur: &[f64],
        g_next: &[f64],
        len: usize,
        row_is_r_row: bool,
        lane0_is_rb: bool,
        out: &mut [f64],
    ) -> usize {
        let n = S::f64s::LEN;
        if len < n {
            return 0;
        }
        let half = S::f64s::splat(simd, 0.5);
        let two = S::f64s::splat(simd, 2.0);
        let even_vals = [1.0_f64, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
        let mask_even =
            S::f64s::from_slice(simd, &even_vals[..n]).simd_gt(S::f64s::splat(simd, 0.5));
        let is_rb = if lane0_is_rb { mask_even } else { !mask_even };

        let mut r_buf = [0.0_f64; 8];
        let mut g_buf = [0.0_f64; 8];
        let mut b_buf = [0.0_f64; 8];

        let mut k = 0;
        while k + n <= len {
            let raw_l = S::f64s::from_slice(simd, &raw_cur[k..k + n]);
            let raw_c = S::f64s::from_slice(simd, &raw_cur[k + 1..k + 1 + n]);
            let raw_r = S::f64s::from_slice(simd, &raw_cur[k + 2..k + 2 + n]);
            let raw_t = S::f64s::from_slice(simd, &raw_prev[k + 1..k + 1 + n]);
            let raw_b = S::f64s::from_slice(simd, &raw_next[k + 1..k + 1 + n]);
            let nw = S::f64s::from_slice(simd, &raw_prev[k..k + n]);
            let ne = S::f64s::from_slice(simd, &raw_prev[k + 2..k + 2 + n]);
            let sw = S::f64s::from_slice(simd, &raw_next[k..k + n]);
            let se = S::f64s::from_slice(simd, &raw_next[k + 2..k + 2 + n]);

            let g_l = S::f64s::from_slice(simd, &g_cur[k..k + n]);
            let g_c = S::f64s::from_slice(simd, &g_cur[k + 1..k + 1 + n]);
            let g_r = S::f64s::from_slice(simd, &g_cur[k + 2..k + 2 + n]);
            let g_t = S::f64s::from_slice(simd, &g_prev[k + 1..k + 1 + n]);
            let g_b = S::f64s::from_slice(simd, &g_next[k + 1..k + 1 + n]);
            let g_nw = S::f64s::from_slice(simd, &g_prev[k..k + n]);
            let g_ne = S::f64s::from_slice(simd, &g_prev[k + 2..k + 2 + n]);
            let g_sw = S::f64s::from_slice(simd, &g_next[k..k + n]);
            let g_se = S::f64s::from_slice(simd, &g_next[k + 2..k + 2 + n]);

            let g2 = g_c * two;
            let h_opp = (raw_l + raw_r + g2 - g_l - g_r) * half;
            let v_opp = (raw_t + raw_b + g2 - g_t - g_b) * half;

            let ne_diff = (ne - sw).abs() + (g_ne - g_c).abs() + (g_c - g_sw).abs();
            let nw_diff = (nw - se).abs() + (g_nw - g_c).abs() + (g_c - g_se).abs();
            let ne_guess = ne + sw + g2 - g_ne - g_sw;
            let nw_guess = nw + se + g2 - g_nw - g_se;
            let diag_guess = ne_diff.simd_gt(nw_diff).select(
                nw_guess,
                ne_diff
                    .simd_lt(nw_diff)
                    .select(ne_guess, (ne_guess + nw_guess) * half),
            ) * half;

            let (r, b) = if row_is_r_row {
                (is_rb.select(raw_c, h_opp), is_rb.select(diag_guess, v_opp))
            } else {
                (is_rb.select(diag_guess, v_opp), is_rb.select(raw_c, h_opp))
            };

            r.store_slice(&mut r_buf[..n]);
            g_c.store_slice(&mut g_buf[..n]);
            b.store_slice(&mut b_buf[..n]);
            let out_slice = &mut out[k * 3..(k + n) * 3];
            for (i, px) in out_slice.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                *px = [r_buf[i], g_buf[i], b_buf[i]];
            }
            k += n;
        }
        k
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn fill_chroma_interior_f32(
        raw_prev: &[f32],
        raw_cur: &[f32],
        raw_next: &[f32],
        g_prev: &[f32],
        g_cur: &[f32],
        g_next: &[f32],
        len: usize,
        row_is_r_row: bool,
        lane0_is_rb: bool,
        out: &mut [f32],
    ) -> usize {
        dispatch!(Level::new(), simd => fill_chroma_interior_f32_impl(
            simd, raw_prev, raw_cur, raw_next, g_prev, g_cur, g_next, len, row_is_r_row, lane0_is_rb, out
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn fill_chroma_interior_f64(
        raw_prev: &[f64],
        raw_cur: &[f64],
        raw_next: &[f64],
        g_prev: &[f64],
        g_cur: &[f64],
        g_next: &[f64],
        len: usize,
        row_is_r_row: bool,
        lane0_is_rb: bool,
        out: &mut [f64],
    ) -> usize {
        dispatch!(Level::new(), simd => fill_chroma_interior_f64_impl(
            simd, raw_prev, raw_cur, raw_next, g_prev, g_cur, g_next, len, row_is_r_row, lane0_is_rb, out
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MonoImage;

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn fixed_9x9_rggb_mosaic_matches_reference() -> mischief::Result<()> {
        // PPG reads up to three pixels in each direction. A 9x9 fixture is the
        // smallest practical fixed oracle with a broad interior region rather
        // than only the border fallback.
        let input = [
            [
                0.0_f32, 204.0, 60.0, 264.0, 120.0, 324.0, 180.0, 36.0, 240.0,
            ],
            [24.0, 312.0, 252.0, 192.0, 132.0, 72.0, 12.0, 300.0, 240.0],
            [48.0, 72.0, 96.0, 120.0, 144.0, 168.0, 192.0, 216.0, 240.0],
            [72.0, 180.0, 288.0, 48.0, 156.0, 264.0, 24.0, 132.0, 240.0],
            [96.0, 288.0, 132.0, 324.0, 168.0, 12.0, 204.0, 48.0, 240.0],
            [120.0, 48.0, 324.0, 252.0, 180.0, 108.0, 36.0, 312.0, 240.0],
            [
                144.0, 156.0, 168.0, 180.0, 192.0, 204.0, 216.0, 228.0, 240.0,
            ],
            [168.0, 264.0, 12.0, 108.0, 204.0, 300.0, 48.0, 144.0, 240.0],
            [192.0, 24.0, 204.0, 36.0, 216.0, 48.0, 228.0, 60.0, 240.0],
        ];
        let image = MonoImage::from_raw(9, 9, input.into_iter().flatten().collect()).unwrap();
        let output = DemosaicPpg.plan(&image, BayerPattern::RGGB)?.render()?;
        insta::assert_snapshot!(crate::demosaic::test_support::format_rgb_3dp(&output));
        Ok(())
    }

    #[test]
    fn uniform_mosaic_has_neutral_rgb_output() -> mischief::Result<()> {
        let image = MonoImage::from_raw(8, 8, vec![0.25_f32; 64]).unwrap();
        for pattern in BayerPattern::ALL {
            let output = DemosaicPpg.plan(&image, pattern)?.render()?;
            assert!(
                output
                    .as_raw()
                    .iter()
                    .all(|sample| (*sample - 0.25).abs() < 1.0e-6)
            );
        }
        Ok(())
    }

    #[test]
    fn measured_bayer_samples_are_preserved() -> mischief::Result<()> {
        let samples = (0..81)
            .map(|sample| sample as f64 / 80.0)
            .collect::<Vec<_>>();
        let image = MonoImage::from_raw(9, 9, samples).unwrap();
        for pattern in BayerPattern::ALL {
            let output = DemosaicPpg.plan(&image, pattern)?.render()?;
            for y in 0..image.height() {
                for x in 0..image.width() {
                    let color = sensor_color(pattern.channel_at(x, y));
                    assert_eq!(
                        output.get_pixel(x, y)[color],
                        image.get_pixel(x, y)[0],
                        "{pattern} at ({x}, {y})"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn rows_can_be_filled_independently() -> mischief::Result<()> {
        let samples = (0..72)
            .map(|sample| sample as f32 / 71.0)
            .collect::<Vec<_>>();
        let image = MonoImage::from_raw(8, 9, samples).unwrap();
        let plan = DemosaicPpg.plan(&image, BayerPattern::GRBG)?;

        let mut rows = vec![0.0; 8 * 3 * 9];
        plan.fill_rows(0, &mut rows);

        let mut single_rows = vec![0.0; 8 * 3 * 9];
        let row_stride = 8 * 3;
        for y in 0..9 {
            plan.fill_rows(y, &mut single_rows[y * row_stride..(y + 1) * row_stride]);
        }
        let whole = plan.render()?;
        assert_eq!(whole.as_raw(), &rows);
        assert_eq!(whole.as_raw(), &single_rows);
        Ok(())
    }

    #[test]
    fn images_smaller_than_three_pixels_are_rejected() {
        for (width, height) in [(1, 1), (2, 2), (2, 3), (3, 2)] {
            let image = MonoImage::from_raw(
                width,
                height,
                vec![0.0_f32; width as usize * height as usize],
            )
            .unwrap();
            assert!(matches!(
                DemosaicPpg.plan(&image, BayerPattern::RGGB),
                Err(DemosaicError::InvalidInput(_))
            ));
        }
    }

    fn seeded_mosaic<T>(width: u32, height: u32, offset: f64, scale: f64) -> MonoImage<T>
    where
        T: RawFloat,
    {
        let samples = (0..width * height)
            .map(|i| {
                let h = i.wrapping_mul(0x9e37_79b9).rotate_left(13) ^ i.wrapping_mul(0x85eb_ca6b);
                let u = f64::from((h ^ (h >> 16)) & 0xffff) / 65535.0;
                num!(scale.mul_add(u, offset))
            })
            .collect();
        MonoImage::from_raw(width, height, samples).unwrap()
    }

    #[test]
    fn signed_and_zero_constants_are_preserved() -> mischief::Result<()> {
        for pattern in BayerPattern::ALL {
            for value in [-0.25_f32, 0.0_f32, 4.0_f32] {
                let image = MonoImage::from_raw(16, 16, vec![value; 256]).unwrap();
                let output = DemosaicPpg.plan(&image, pattern)?.render()?;
                assert!(
                    output
                        .as_raw()
                        .iter()
                        .all(|sample| (*sample - value).abs() < 1.0e-6)
                );
            }
            for value in [-0.25_f64, 0.0_f64, 1.0e4_f64] {
                let image = MonoImage::from_raw(16, 16, vec![value; 256]).unwrap();
                let output = DemosaicPpg.plan(&image, pattern)?.render()?;
                assert!(
                    output
                        .as_raw()
                        .iter()
                        .all(|sample| (*sample - value).abs() < 1.0e-11)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn signed_zero_crossing_ramp_is_finite_and_exact() -> mischief::Result<()> {
        let width = 16_u32;
        let height = 16_u32;
        let samples = (0..height)
            .flat_map(|y| {
                (0..width).map(move |x| {
                    let t = (x + y) as f64 / f64::from(width + height - 2);
                    0.5f64.mul_add(t, -0.25)
                })
            })
            .collect();
        let image = MonoImage::from_raw(width, height, samples).unwrap();
        let output = DemosaicPpg.plan(&image, BayerPattern::RGGB)?.render()?;
        for y in 0..height {
            for x in 0..width {
                for ch in output.get_pixel(x, y).0 {
                    assert!(ch.is_finite());
                }
            }
        }
        for y in 4..height - 4 {
            for x in 4..width - 4 {
                let expected = -0.25 + 0.5 * (x + y) as f64 / f64::from(width + height - 2);
                for ch in output.get_pixel(x, y).0 {
                    assert!(
                        (ch - expected).abs() < 1.0e-12,
                        "at ({x},{y}): {ch} vs {expected}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn positive_scale_equivariance_holds_in_f32_and_f64() -> mischief::Result<()> {
        let base_f32: MonoImage<f32> = seeded_mosaic(24, 24, -0.5, 2.5);
        let base_out_f32 = DemosaicPpg.plan(&base_f32, BayerPattern::GBRG)?.render()?;
        for scale in [1.0e-4_f32, 1.0e-1, 10.0, 1.0e4] {
            let scaled = MonoImage::from_raw(
                24,
                24,
                base_f32.as_raw().iter().map(|v| *v * scale).collect(),
            )
            .unwrap();
            let out = DemosaicPpg.plan(&scaled, BayerPattern::GBRG)?.render()?;
            for (a, b) in out.as_raw().iter().zip(base_out_f32.as_raw()) {
                let expected = *b * scale;
                let tol = 1.0e-5 * expected.abs().max(scale);
                assert!(
                    (*a - expected).abs() <= tol,
                    "f32 scale {scale}: {a} vs {expected}"
                );
            }
        }

        let base_f64: MonoImage<f64> = seeded_mosaic(24, 24, -0.5, 2.5);
        let base_out_f64 = DemosaicPpg.plan(&base_f64, BayerPattern::GBRG)?.render()?;
        for scale in [1.0e-6_f64, 1.0e6] {
            let scaled = MonoImage::from_raw(
                24,
                24,
                base_f64.as_raw().iter().map(|v| *v * scale).collect(),
            )
            .unwrap();
            let out = DemosaicPpg.plan(&scaled, BayerPattern::GBRG)?.render()?;
            for (a, b) in out.as_raw().iter().zip(base_out_f64.as_raw()) {
                let expected = *b * scale;
                let tol = 1.0e-11 * expected.abs().max(scale);
                assert!(
                    (*a - expected).abs() <= tol,
                    "f64 scale {scale}: {a} vs {expected}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn shift_invariance_holds_in_f32_and_f64() -> mischief::Result<()> {
        let base_f32: MonoImage<f32> = seeded_mosaic(24, 24, -0.25, 1.5);
        let base_out_f32 = DemosaicPpg.plan(&base_f32, BayerPattern::BGGR)?.render()?;
        for shift in [-0.37_f32, 12.5_f32] {
            let shifted = MonoImage::from_raw(
                24,
                24,
                base_f32.as_raw().iter().map(|v| *v + shift).collect(),
            )
            .unwrap();
            let out = DemosaicPpg.plan(&shifted, BayerPattern::BGGR)?.render()?;
            for (a, b) in out.as_raw().iter().zip(base_out_f32.as_raw()) {
                let expected = *b + shift;
                let tol = 2.0e-5 * expected.abs().max(1.0);
                assert!(
                    (*a - expected).abs() <= tol,
                    "f32 shift {shift}: {a} vs {expected}"
                );
            }
        }

        let base_f64: MonoImage<f64> = seeded_mosaic(24, 24, -0.25, 1.5);
        let base_out_f64 = DemosaicPpg.plan(&base_f64, BayerPattern::BGGR)?.render()?;
        for shift in [-0.37_f64, 12.5_f64] {
            let shifted = MonoImage::from_raw(
                24,
                24,
                base_f64.as_raw().iter().map(|v| *v + shift).collect(),
            )
            .unwrap();
            let out = DemosaicPpg.plan(&shifted, BayerPattern::BGGR)?.render()?;
            for (a, b) in out.as_raw().iter().zip(base_out_f64.as_raw()) {
                let expected = *b + shift;
                assert!(
                    (*a - expected).abs() <= 1.0e-11,
                    "f64 shift {shift}: {a} vs {expected}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn vertical_flip_symmetry_holds() -> mischief::Result<()> {
        let width = 24_u32;
        let height = 24_u32;
        let base: MonoImage<f64> = seeded_mosaic(width, height, -0.5, 2.0);
        let mut flipped_samples = Vec::with_capacity((width * height) as usize);
        for y in (0..height).rev() {
            for x in 0..width {
                flipped_samples.push(base.get_pixel(x, y)[0]);
            }
        }
        let flipped = MonoImage::from_raw(width, height, flipped_samples).unwrap();

        for (pattern, flipped_pattern) in [
            (BayerPattern::RGGB, BayerPattern::GBRG),
            (BayerPattern::GBRG, BayerPattern::RGGB),
            (BayerPattern::BGGR, BayerPattern::GRBG),
            (BayerPattern::GRBG, BayerPattern::BGGR),
        ] {
            let out = DemosaicPpg.plan(&base, pattern)?.render()?;
            let out_flip = DemosaicPpg.plan(&flipped, flipped_pattern)?.render()?;
            for y in 0..height {
                for x in 0..width {
                    let a = out.get_pixel(x, y).0;
                    let b = out_flip.get_pixel(x, height - 1 - y).0;
                    for c in 0..3 {
                        assert!(
                            (a[c] - b[c]).abs() < 1.0e-12,
                            "{pattern} at ({x},{y}) ch {c}"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn fill_row_range_matches_full_render() {
        let samples: Vec<f32> = (0..40 * 40).map(|i| (i as f32) / 1600.0).collect();
        let bayer = MonoImage::from_raw(40, 40, samples).unwrap();
        let plan = DemosaicPpg.plan(&bayer, BayerPattern::RGGB).unwrap();
        let full = plan.render().unwrap();
        let full_raw = full.as_raw();

        let plan2 = DemosaicPpg.plan(&bayer, BayerPattern::RGGB).unwrap();
        for y in [0_usize, 1, 8, 9, 20, 31, 39] {
            for (x0, x1) in [(0, 9), (31, 40), (9, 31), (5, 17)] {
                let mut seg = vec![0.0_f32; (x1 - x0) * 3];
                plan2.fill_row_range(y, x0, x1, &mut seg);
                let start = (y * 40 + x0) * 3;
                let end = (y * 40 + x1) * 3;
                assert_eq!(seg, full_raw[start..end], "row {y} [{x0}..{x1})");
            }
        }
    }
}
