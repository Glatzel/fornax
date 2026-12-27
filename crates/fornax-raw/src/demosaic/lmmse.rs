//! Tiled directional LMMSE Bayer demosaicing in sensor-linear space.
//!
//! Implements Zhang-Wu directional linear minimum mean-square-error
//! interpolation directly on signed, unclamped, scale-normalized linear CFA
//! samples, with optional color-difference median and EECI refinement passes.

use generic_num::num;
use rayon::prelude::*;

use super::buffer::channel;
use super::numerics::normalization_scale;
use super::protocol::{IDemosaicPlan, TileTarget, split_tile_targets, validate_rgb_dst_len};
use super::{LmmseMode, LmmseOptions};
use crate::error::DemosaicError;
use crate::{BayerPattern, MonoImage, RawFloat};

const RED: usize = 0;
const GREEN: usize = 1;
const BLUE: usize = 2;

const VARIANCE_FLOOR: f64 = 1.0e-12;
const REFINE_EDGE_SCALE: f64 = 1.0e-2;

pub struct LmmsePlan<'a, T: RawFloat> {
    image: &'a MonoImage<T>,
    pattern: BayerPattern,
    options: LmmseOptions,
    halo: usize,
}

impl<T> IDemosaicPlan<T> for LmmsePlan<'_, T>
where
    T: RawFloat + Send + Sync,
{
    fn dimensions(&self) -> (u32, u32) { self.image.dimensions() }

    fn render_into(
        self,
        dst: &mut [T],
        post: impl Fn(&mut [T]) + Sync,
    ) -> Result<(), DemosaicError> {
        let width = self.image.width() as usize;
        let height = self.image.height() as usize;
        validate_rgb_dst_len(self.image.width(), self.image.height(), dst.len())?;
        interpolate(
            self.image.as_raw(),
            dst,
            width,
            height,
            self.pattern,
            self.options,
            self.halo,
            |row_buf, row_len, out| {
                let _ = (row_buf, row_len);
                post(out);
            },
            |row| Some(row),
        );
        Ok(())
    }

    fn render_into_mapped<Out: Send>(
        self,
        dst: &mut [Out],
        write_segment: impl Fn(&mut [T], &mut [Out]) + Sync,
    ) -> Result<(), DemosaicError> {
        let width = self.image.width() as usize;
        let height = self.image.height() as usize;
        validate_rgb_dst_len(self.image.width(), self.image.height(), dst.len())?;
        interpolate(
            self.image.as_raw(),
            dst,
            width,
            height,
            self.pattern,
            self.options,
            self.halo,
            |row_buf, row_len, out| write_segment(&mut row_buf[..row_len], out),
            |_| None,
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DemosaicLmmse;

impl DemosaicLmmse {
    #[cfg(test)]
    pub fn plan<'a, T>(
        &self,
        image: &'a MonoImage<T>,
        pattern: BayerPattern,
    ) -> Result<LmmsePlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        self.plan_with_options(image, pattern, LmmseOptions::DEFAULT)
    }

    pub fn plan_with_options<'a, T>(
        &self,
        image: &'a MonoImage<T>,
        pattern: BayerPattern,
        options: LmmseOptions,
    ) -> Result<LmmsePlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        let width = image.width() as usize;
        let height = image.height() as usize;
        if width < 2 || height < 2 {
            return Err(DemosaicError::InvalidInput(
                "LMMSE requires an image at least 2x2".into(),
            ));
        }

        let halo = required_halo(options.mode);
        let min_tile_size = 2 * halo + 2;
        if options.tile_size < min_tile_size || !options.tile_size.is_multiple_of(2) {
            return Err(DemosaicError::InvalidInput(
                format!(
                    "LMMSE tile_size must be even and at least {min_tile_size} for {:?}, got {}",
                    options.mode, options.tile_size
                )
                .into(),
            ));
        }

        Ok(LmmsePlan {
            image,
            pattern,
            options,
            halo,
        })
    }
}

const fn required_halo(mode: LmmseMode) -> usize {
    match mode {
        LmmseMode::Basic => 12,
        LmmseMode::Median => 14,
        LmmseMode::ThreeMedians => 16,
        LmmseMode::Refine(passes) => 16 + 6 * passes.get() as usize,
    }
}

#[allow(clippy::too_many_arguments)]
fn interpolate<T, Out: Send>(
    input: &[T],
    dst: &mut [Out],
    width: usize,
    height: usize,
    pattern: BayerPattern,
    options: LmmseOptions,
    halo: usize,
    emit_row: impl Fn(&mut [T], usize, &mut [Out]) + Sync,
    direct_row: impl Fn(&mut [Out]) -> Option<&mut [T]> + Sync,
) where
    T: RawFloat + Send + Sync,
{
    let (median_passes, refinement_passes) = match options.mode {
        LmmseMode::Basic => (0, 0),
        LmmseMode::Median => (1, 0),
        LmmseMode::ThreeMedians => (3, 0),
        LmmseMode::Refine(passes) => (3, usize::from(passes.get())),
    };

    let tile_size = options.tile_size;
    let tile_core = tile_size - 2 * halo;
    let scale = normalization_scale(input);
    let inv_scale = T::one() / scale;

    let h0 = T::one();
    let h1 = (-T::one() / num!(8.0)).exp();
    let h2 = (-num!(4.0) / num!(8.0)).exp();
    let h3 = (-num!(9.0) / num!(8.0)).exp();
    let h4 = (-num!(16.0) / num!(8.0)).exp();
    let hsum = num!(2.0) * (h1 + h2 + h3 + h4) + h0;
    let h = [h0 / hsum, h1 / hsum, h2 / hsum, h3 / hsum, h4 / hsum];

    let num_vertical = height.div_ceil(tile_core);
    let num_horizontal = width.div_ceil(tile_core);
    let row_ranges: Vec<(usize, usize)> = (0..num_vertical)
        .map(|tv| (tv * tile_core, ((tv + 1) * tile_core).min(height)))
        .collect();
    let col_ranges: Vec<(usize, usize)> = (0..num_horizontal)
        .map(|th| (th * tile_core, ((th + 1) * tile_core).min(width)))
        .collect();
    let targets = split_tile_targets(dst, width, &row_ranges, &col_ranges);

    let tile_area = tile_size * tile_size;
    targets.into_par_iter().for_each_init(
        || {
            (
                vec![T::zero(); 6 * tile_area],
                vec![T::zero(); tile_size * 3],
                vec![0_usize; tile_size],
            )
        },
        |(qix, row_buf, rx), target| {
            process_tile(
                qix,
                row_buf,
                rx,
                input,
                width,
                height,
                pattern,
                tile_size,
                halo,
                target,
                median_passes,
                refinement_passes,
                h,
                scale,
                inv_scale,
                &emit_row,
                &direct_row,
            );
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn process_tile<T, Out>(
    qix: &mut [T],
    row_buf: &mut [T],
    rx: &mut [usize],
    input: &[T],
    width: usize,
    height: usize,
    pattern: BayerPattern,
    tile_size: usize,
    halo: usize,
    mut target: TileTarget<'_, Out>,
    median_passes: usize,
    refinement_passes: usize,
    h: [T; 5],
    scale: T,
    inv_scale: T,
    emit_row: &impl Fn(&mut [T], usize, &mut [Out]),
    direct_row: &impl Fn(&mut [Out]) -> Option<&mut [T]>,
) where
    T: RawFloat,
{
    let tile_area = tile_size * tile_size;

    let row_start = target.row_start;
    let col_start = target.col_start;
    let core_rows = target.rows.len();
    let core_cols = target.col_end - col_start;
    let last_rr = core_rows + 2 * halo;
    let last_cc = core_cols + 2 * halo;

    for (cc, rx_slot) in rx.iter_mut().enumerate().take(last_cc) {
        *rx_slot = reflect_index(col_start as isize + cc as isize - halo as isize, width);
    }

    if let (Some(in_f32), Some(qix_f32), Some(h_f32), Some(scale_f32), Some(inv_f32)) = (
        crate::simd::try_cast_slice::<T, f32>(input),
        crate::simd::try_cast_slice_mut::<T, f32>(qix),
        crate::simd::try_cast_slice::<T, f32>(&h),
        crate::simd::try_cast_slice::<T, f32>(std::slice::from_ref(&scale)),
        crate::simd::try_cast_slice::<T, f32>(std::slice::from_ref(&inv_scale)),
    ) {
        let [h0, h1, h2, h3, h4] = [h_f32[0], h_f32[1], h_f32[2], h_f32[3], h_f32[4]];
        let sc = scale_f32[0];
        lmmse_simd::process_tile_f32(
            qix_f32,
            in_f32,
            &rx[..last_cc],
            width,
            height,
            pattern,
            tile_size,
            tile_area,
            row_start,
            halo,
            last_rr,
            last_cc,
            median_passes,
            refinement_passes,
            [h0, h1, h2, h3, h4],
            inv_f32[0],
        );

        let row_len = core_cols * 3;
        let (p_red, rest) = qix_f32.split_at_mut(tile_area);
        let (p_green, rest) = rest.split_at_mut(tile_area);
        let (p_blue, _) = rest.split_at_mut(tile_area);
        for (dy, dst_row) in target.rows.iter_mut().enumerate() {
            let rr = halo + dy;
            let row = row_start + dy;
            let tile_off = rr * tile_size + halo;
            let in_row = &in_f32[row * width + col_start..row * width + col_start + core_cols];
            let r_row = &p_red[tile_off..tile_off + core_cols];
            let g_row = &p_green[tile_off..tile_off + core_cols];
            let b_row = &p_blue[tile_off..tile_off + core_cols];
            let ch0 = pattern.channel_at(col_start as u32, row as u32);
            if let Some(out_t) = direct_row(dst_row) {
                let out_f32 = crate::simd::try_cast_slice_mut::<T, f32>(out_t).unwrap();
                lmmse_simd::write_lmmse_row_f32(in_row, r_row, g_row, b_row, sc, ch0, out_f32);
                emit_row(row_buf, row_len, dst_row);
            } else {
                let buf_f32 =
                    crate::simd::try_cast_slice_mut::<T, f32>(&mut row_buf[..row_len]).unwrap();
                lmmse_simd::write_lmmse_row_f32(in_row, r_row, g_row, b_row, sc, ch0, buf_f32);
                emit_row(row_buf, row_len, dst_row);
            }
        }
        return;
    }

    for rr in 0..last_rr {
        let row = reflect_index(row_start as isize + rr as isize - halo as isize, height);
        let row_in = &input[row * width..];
        let base = tile_index(5, rr, 0, tile_size, tile_area);
        for (cc, &rx_col) in rx.iter().enumerate().take(last_cc) {
            qix[base + cc] = row_in[rx_col] * inv_scale;
        }
    }

    color_differences(qix, last_rr, last_cc, pattern, tile_size, tile_area);
    low_pass(qix, last_rr, last_cc, h, tile_size, tile_area);
    mmse_interpolate(qix, last_rr, last_cc, pattern, tile_size, tile_area);
    copy_cfa_samples(qix, last_rr, last_cc, pattern, tile_size, tile_area);
    interpolate_red_blue(qix, last_rr, last_cc, pattern, tile_size, tile_area);

    for pass in 0..median_passes {
        let margin = 12 + pass;
        median_pass(qix, margin, last_rr, last_cc, pattern, tile_size, tile_area);
    }

    let restore_margin = if median_passes > 0 { 14 } else { 11 };
    for rrr in restore_margin..last_rr - restore_margin {
        for ccc in restore_margin..last_cc - restore_margin {
            let c = tile_channel(pattern, rrr, ccc);
            qix[tile_index(c, rrr, ccc, tile_size, tile_area)] =
                q(qix, 5, rrr, ccc, tile_size, tile_area);
        }
    }

    for pass in 0..refinement_passes {
        let base = 14 + 6 * pass;
        refine_tile(qix, base, last_rr, last_cc, pattern, tile_size, tile_area);
    }

    let row_len = core_cols * 3;
    for (dy, dst_row) in target.rows.iter_mut().enumerate() {
        let rr = halo + dy;
        let row = row_start + dy;
        if let Some(out_t) = direct_row(dst_row) {
            for dx in 0..core_cols {
                let cc = halo + dx;
                let col = col_start + dx;
                let mut out_rgb = [
                    q(qix, RED, rr, cc, tile_size, tile_area) * scale,
                    q(qix, GREEN, rr, cc, tile_size, tile_area) * scale,
                    q(qix, BLUE, rr, cc, tile_size, tile_area) * scale,
                ];
                out_rgb[channel(pattern, col as u32, row as u32)] = input[row * width + col];
                let off = dx * 3;
                out_t[off..off + 3].copy_from_slice(&out_rgb);
            }
            emit_row(row_buf, row_len, dst_row);
        } else {
            let buf = &mut row_buf[..row_len];
            for dx in 0..core_cols {
                let cc = halo + dx;
                let col = col_start + dx;
                let mut out_rgb = [
                    q(qix, RED, rr, cc, tile_size, tile_area) * scale,
                    q(qix, GREEN, rr, cc, tile_size, tile_area) * scale,
                    q(qix, BLUE, rr, cc, tile_size, tile_area) * scale,
                ];
                out_rgb[channel(pattern, col as u32, row as u32)] = input[row * width + col];
                let off = dx * 3;
                buf[off..off + 3].copy_from_slice(&out_rgb);
            }
            emit_row(row_buf, row_len, dst_row);
        }
    }
}

const fn reflect_index(index: isize, length: usize) -> usize {
    if length <= 1 {
        return 0;
    }
    let period = 2 * (length as isize - 1);
    let reflected = index.rem_euclid(period);
    if reflected < length as isize {
        reflected as usize
    } else {
        (period - reflected) as usize
    }
}

fn refine_tile<T>(
    qix: &mut [T],
    base: usize,
    last_rr: usize,
    last_cc: usize,
    pattern: BayerPattern,
    tile_size: usize,
    tile_area: usize,
) where
    T: RawFloat,
{
    let edge_scale: T = num!(REFINE_EDGE_SCALE);

    let m0 = base + 2;
    for rr in m0..last_rr - m0 {
        let mut cc = m0 + (tile_channel(pattern, rr, m0) & 1);
        let c = tile_channel(pattern, rr, cc);
        while cc < last_cc - m0 {
            let center_color = q(qix, c, rr, cc, tile_size, tile_area);
            let horizontal_green = (q(qix, GREEN, rr, cc + 1, tile_size, tile_area)
                - q(qix, GREEN, rr, cc - 1, tile_size, tile_area))
            .abs();
            let vertical_green = (q(qix, GREEN, rr + 1, cc, tile_size, tile_area)
                - q(qix, GREEN, rr - 1, cc, tile_size, tile_area))
            .abs();
            let left = T::one()
                / (edge_scale
                    + (q(qix, c, rr, cc - 2, tile_size, tile_area) - center_color).abs()
                    + horizontal_green);
            let right = T::one()
                / (edge_scale
                    + (q(qix, c, rr, cc + 2, tile_size, tile_area) - center_color).abs()
                    + horizontal_green);
            let up = T::one()
                / (edge_scale
                    + (q(qix, c, rr - 2, cc, tile_size, tile_area) - center_color).abs()
                    + vertical_green);
            let down = T::one()
                / (edge_scale
                    + (q(qix, c, rr + 2, cc, tile_size, tile_area) - center_color).abs()
                    + vertical_green);
            let left_difference = q(qix, GREEN, rr, cc - 1, tile_size, tile_area)
                - q(qix, c, rr, cc - 1, tile_size, tile_area);
            let right_difference = q(qix, GREEN, rr, cc + 1, tile_size, tile_area)
                - q(qix, c, rr, cc + 1, tile_size, tile_area);
            let up_difference = q(qix, GREEN, rr - 1, cc, tile_size, tile_area)
                - q(qix, c, rr - 1, cc, tile_size, tile_area);
            let down_difference = q(qix, GREEN, rr + 1, cc, tile_size, tile_area)
                - q(qix, c, rr + 1, cc, tile_size, tile_area);
            let numerator = left_difference.mul_add(
                left,
                right_difference.mul_add(right, up_difference.mul_add(up, down_difference * down)),
            );
            qix[tile_index(GREEN, rr, cc, tile_size, tile_area)] =
                center_color + numerator / (left + right + up + down);
            cc += 2;
        }
    }

    let m1 = base + 4;
    for rr in m1..last_rr - m1 {
        let mut cc = m1 + (tile_channel(pattern, rr, m1 + 1) & 1);
        let mut c = tile_channel(pattern, rr, cc + 1);
        while cc < last_cc - m1 {
            for _ in 0..2 {
                let center_green = q(qix, GREEN, rr, cc, tile_size, tile_area);
                let left_green =
                    (q(qix, GREEN, rr, cc - 2, tile_size, tile_area) - center_green).abs();
                let right_green =
                    (q(qix, GREEN, rr, cc + 2, tile_size, tile_area) - center_green).abs();
                let up_green =
                    (q(qix, GREEN, rr - 2, cc, tile_size, tile_area) - center_green).abs();
                let down_green =
                    (q(qix, GREEN, rr + 2, cc, tile_size, tile_area) - center_green).abs();
                let horizontal_color = (q(qix, c, rr, cc + 1, tile_size, tile_area)
                    - q(qix, c, rr, cc - 1, tile_size, tile_area))
                .abs();
                let vertical_color = (q(qix, c, rr + 1, cc, tile_size, tile_area)
                    - q(qix, c, rr - 1, cc, tile_size, tile_area))
                .abs();
                let left = T::one() / (edge_scale + left_green + horizontal_color);
                let right = T::one() / (edge_scale + right_green + horizontal_color);
                let up = T::one() / (edge_scale + up_green + vertical_color);
                let down = T::one() / (edge_scale + down_green + vertical_color);
                let left_difference = q(qix, GREEN, rr, cc - 1, tile_size, tile_area)
                    - q(qix, c, rr, cc - 1, tile_size, tile_area);
                let right_difference = q(qix, GREEN, rr, cc + 1, tile_size, tile_area)
                    - q(qix, c, rr, cc + 1, tile_size, tile_area);
                let up_difference = q(qix, GREEN, rr - 1, cc, tile_size, tile_area)
                    - q(qix, c, rr - 1, cc, tile_size, tile_area);
                let down_difference = q(qix, GREEN, rr + 1, cc, tile_size, tile_area)
                    - q(qix, c, rr + 1, cc, tile_size, tile_area);
                let numerator = left_difference.mul_add(
                    left,
                    right_difference
                        .mul_add(right, up_difference.mul_add(up, down_difference * down)),
                );
                qix[tile_index(c, rr, cc, tile_size, tile_area)] =
                    center_green - numerator / (left + right + up + down);
                c = 2 - c;
            }
            cc += 2;
        }
    }

    let m2 = base + 6;
    for rr in m2..last_rr - m2 {
        let mut cc = m2 + (tile_channel(pattern, rr, m2) & 1);
        while cc < last_cc - m2 {
            let sampled = tile_channel(pattern, rr, cc);
            let c = 2 - sampled;
            let d = sampled;
            let center_green = q(qix, GREEN, rr, cc, tile_size, tile_area);
            let center_integrated = q(qix, d, rr, cc, tile_size, tile_area);
            let horizontal_green = (q(qix, GREEN, rr, cc + 1, tile_size, tile_area)
                - q(qix, GREEN, rr, cc - 1, tile_size, tile_area))
            .abs();
            let vertical_green = (q(qix, GREEN, rr + 1, cc, tile_size, tile_area)
                - q(qix, GREEN, rr - 1, cc, tile_size, tile_area))
            .abs();
            let left = T::one()
                / (edge_scale
                    + (q(qix, d, rr, cc - 2, tile_size, tile_area) - center_integrated).abs()
                    + horizontal_green);
            let right = T::one()
                / (edge_scale
                    + (q(qix, d, rr, cc + 2, tile_size, tile_area) - center_integrated).abs()
                    + horizontal_green);
            let up = T::one()
                / (edge_scale
                    + (q(qix, d, rr - 2, cc, tile_size, tile_area) - center_integrated).abs()
                    + vertical_green);
            let down = T::one()
                / (edge_scale
                    + (q(qix, d, rr + 2, cc, tile_size, tile_area) - center_integrated).abs()
                    + vertical_green);
            let left_difference = q(qix, GREEN, rr, cc - 1, tile_size, tile_area)
                - q(qix, c, rr, cc - 1, tile_size, tile_area);
            let right_difference = q(qix, GREEN, rr, cc + 1, tile_size, tile_area)
                - q(qix, c, rr, cc + 1, tile_size, tile_area);
            let up_difference = q(qix, GREEN, rr - 1, cc, tile_size, tile_area)
                - q(qix, c, rr - 1, cc, tile_size, tile_area);
            let down_difference = q(qix, GREEN, rr + 1, cc, tile_size, tile_area)
                - q(qix, c, rr + 1, cc, tile_size, tile_area);
            let numerator = left_difference.mul_add(
                left,
                right_difference.mul_add(right, up_difference.mul_add(up, down_difference * down)),
            );
            qix[tile_index(c, rr, cc, tile_size, tile_area)] =
                center_green - numerator / (left + right + up + down);
            cc += 2;
        }
    }
}

fn color_differences<T>(
    qix: &mut [T],
    last_rr: usize,
    last_cc: usize,
    pattern: BayerPattern,
    tile_size: usize,
    tile_area: usize,
) where
    T: RawFloat,
{
    let half: T = num!(0.5);
    let quarter: T = num!(0.25);

    for rr in 2..last_rr - 2 {
        let mut cc = 2 + (tile_channel(pattern, rr, 2) & 1);
        while cc < last_cc - 2 {
            let center = q(qix, 5, rr, cc, tile_size, tile_area);
            let horizontal = half.mul_add(
                q(qix, 5, rr, cc - 1, tile_size, tile_area)
                    + q(qix, 5, rr, cc + 1, tile_size, tile_area)
                    - center,
                -quarter
                    * (q(qix, 5, rr, cc - 2, tile_size, tile_area)
                        + q(qix, 5, rr, cc + 2, tile_size, tile_area)),
            );
            let vertical = half.mul_add(
                q(qix, 5, rr - 1, cc, tile_size, tile_area)
                    + q(qix, 5, rr + 1, cc, tile_size, tile_area)
                    - center,
                -quarter
                    * (q(qix, 5, rr - 2, cc, tile_size, tile_area)
                        + q(qix, 5, rr + 2, cc, tile_size, tile_area)),
            );
            qix[tile_index(0, rr, cc, tile_size, tile_area)] = horizontal;
            qix[tile_index(1, rr, cc, tile_size, tile_area)] = vertical;
            cc += 2;
        }

        let mut cc = 2 + (tile_channel(pattern, rr, 3) & 1);
        while cc < last_cc - 2 {
            let center = q(qix, 5, rr, cc, tile_size, tile_area);
            let horizontal = half.mul_add(
                center
                    - q(qix, 5, rr, cc - 1, tile_size, tile_area)
                    - q(qix, 5, rr, cc + 1, tile_size, tile_area),
                quarter
                    * (q(qix, 5, rr, cc - 2, tile_size, tile_area)
                        + q(qix, 5, rr, cc + 2, tile_size, tile_area)),
            );
            let vertical = half.mul_add(
                center
                    - q(qix, 5, rr - 1, cc, tile_size, tile_area)
                    - q(qix, 5, rr + 1, cc, tile_size, tile_area),
                quarter
                    * (q(qix, 5, rr - 2, cc, tile_size, tile_area)
                        + q(qix, 5, rr + 2, cc, tile_size, tile_area)),
            );
            qix[tile_index(0, rr, cc, tile_size, tile_area)] = horizontal;
            qix[tile_index(1, rr, cc, tile_size, tile_area)] = vertical;
            cc += 2;
        }
    }
}

fn low_pass<T>(
    qix: &mut [T],
    last_rr: usize,
    last_cc: usize,
    h: [T; 5],
    tile_size: usize,
    tile_area: usize,
) where
    T: RawFloat,
{
    let [h0, h1, h2, h3, h4] = h;
    for rr in 6..last_rr - 6 {
        for cc in 6..last_cc - 6 {
            let horizontal = T::mul_add(
                h4,
                q(qix, 0, rr, cc - 4, tile_size, tile_area)
                    + q(qix, 0, rr, cc + 4, tile_size, tile_area),
                T::mul_add(
                    h3,
                    q(qix, 0, rr, cc - 3, tile_size, tile_area)
                        + q(qix, 0, rr, cc + 3, tile_size, tile_area),
                    T::mul_add(
                        h2,
                        q(qix, 0, rr, cc - 2, tile_size, tile_area)
                            + q(qix, 0, rr, cc + 2, tile_size, tile_area),
                        T::mul_add(
                            h1,
                            q(qix, 0, rr, cc - 1, tile_size, tile_area)
                                + q(qix, 0, rr, cc + 1, tile_size, tile_area),
                            h0 * q(qix, 0, rr, cc, tile_size, tile_area),
                        ),
                    ),
                ),
            );
            let vertical = T::mul_add(
                h4,
                q(qix, 1, rr - 4, cc, tile_size, tile_area)
                    + q(qix, 1, rr + 4, cc, tile_size, tile_area),
                T::mul_add(
                    h3,
                    q(qix, 1, rr - 3, cc, tile_size, tile_area)
                        + q(qix, 1, rr + 3, cc, tile_size, tile_area),
                    T::mul_add(
                        h2,
                        q(qix, 1, rr - 2, cc, tile_size, tile_area)
                            + q(qix, 1, rr + 2, cc, tile_size, tile_area),
                        T::mul_add(
                            h1,
                            q(qix, 1, rr - 1, cc, tile_size, tile_area)
                                + q(qix, 1, rr + 1, cc, tile_size, tile_area),
                            h0 * q(qix, 1, rr, cc, tile_size, tile_area),
                        ),
                    ),
                ),
            );
            qix[tile_index(2, rr, cc, tile_size, tile_area)] = horizontal;
            qix[tile_index(3, rr, cc, tile_size, tile_area)] = vertical;
        }
    }
}

fn mmse_interpolate<T>(
    qix: &mut [T],
    last_rr: usize,
    last_cc: usize,
    pattern: BayerPattern,
    tile_size: usize,
    tile_area: usize,
) where
    T: RawFloat,
{
    let half: T = num!(0.5);
    for rr in 10..last_rr - 10 {
        let mut cc = 10 + (tile_channel(pattern, rr, 10) & 1);
        while cc < last_cc - 10 {
            let horizontal_filtered = [
                q(qix, 2, rr, cc - 4, tile_size, tile_area),
                q(qix, 2, rr, cc - 3, tile_size, tile_area),
                q(qix, 2, rr, cc - 2, tile_size, tile_area),
                q(qix, 2, rr, cc - 1, tile_size, tile_area),
                q(qix, 2, rr, cc, tile_size, tile_area),
                q(qix, 2, rr, cc + 1, tile_size, tile_area),
                q(qix, 2, rr, cc + 2, tile_size, tile_area),
                q(qix, 2, rr, cc + 3, tile_size, tile_area),
                q(qix, 2, rr, cc + 4, tile_size, tile_area),
            ];
            let horizontal_raw = [
                q(qix, 0, rr, cc - 4, tile_size, tile_area),
                q(qix, 0, rr, cc - 3, tile_size, tile_area),
                q(qix, 0, rr, cc - 2, tile_size, tile_area),
                q(qix, 0, rr, cc - 1, tile_size, tile_area),
                q(qix, 0, rr, cc, tile_size, tile_area),
                q(qix, 0, rr, cc + 1, tile_size, tile_area),
                q(qix, 0, rr, cc + 2, tile_size, tile_area),
                q(qix, 0, rr, cc + 3, tile_size, tile_area),
                q(qix, 0, rr, cc + 4, tile_size, tile_area),
            ];
            let (xh, vh) = mmse_value(horizontal_filtered, horizontal_raw);

            let vertical_filtered = [
                q(qix, 3, rr - 4, cc, tile_size, tile_area),
                q(qix, 3, rr - 3, cc, tile_size, tile_area),
                q(qix, 3, rr - 2, cc, tile_size, tile_area),
                q(qix, 3, rr - 1, cc, tile_size, tile_area),
                q(qix, 3, rr, cc, tile_size, tile_area),
                q(qix, 3, rr + 1, cc, tile_size, tile_area),
                q(qix, 3, rr + 2, cc, tile_size, tile_area),
                q(qix, 3, rr + 3, cc, tile_size, tile_area),
                q(qix, 3, rr + 4, cc, tile_size, tile_area),
            ];
            let vertical_raw = [
                q(qix, 1, rr - 4, cc, tile_size, tile_area),
                q(qix, 1, rr - 3, cc, tile_size, tile_area),
                q(qix, 1, rr - 2, cc, tile_size, tile_area),
                q(qix, 1, rr - 1, cc, tile_size, tile_area),
                q(qix, 1, rr, cc, tile_size, tile_area),
                q(qix, 1, rr + 1, cc, tile_size, tile_area),
                q(qix, 1, rr + 2, cc, tile_size, tile_area),
                q(qix, 1, rr + 3, cc, tile_size, tile_area),
                q(qix, 1, rr + 4, cc, tile_size, tile_area),
            ];
            let (xv, vv) = mmse_value(vertical_filtered, vertical_raw);

            let denom = vh + vv;
            let fused = if denom > T::zero() {
                T::mul_add(xv, vh, xh * vv) / denom
            } else {
                (xh + xv) * half
            };
            qix[tile_index(4, rr, cc, tile_size, tile_area)] = fused;
            cc += 2;
        }
    }
}

fn mmse_value<T>(mut filtered: [T; 9], raw: [T; 9]) -> (T, T)
where
    T: RawFloat,
{
    let floor: T = num!(VARIANCE_FLOOR);
    let mean = filtered.iter().fold(T::zero(), |sum, value| sum + *value) / num!(9.0);
    let filtered_center = filtered[4];
    let variance_filtered = floor
        + filtered
            .iter()
            .map(|sample| square(*sample - mean))
            .fold(T::zero(), |sum, value| sum + value);
    for (filtered, raw) in filtered.iter_mut().zip(raw) {
        *filtered = *filtered - raw;
    }
    let variance_raw = floor
        + filtered
            .iter()
            .map(|sample| square(*sample))
            .fold(T::zero(), |sum, value| sum + value);
    let denom = variance_filtered + variance_raw;
    let value = if denom > T::zero() {
        filtered_center.mul_add(variance_raw, raw[4] * variance_filtered) / denom
    } else {
        filtered_center
    };
    let error_variance = if denom > T::zero() {
        variance_filtered * variance_raw / denom
    } else {
        T::zero()
    };
    (value, error_variance)
}

fn copy_cfa_samples<T>(
    qix: &mut [T],
    last_rr: usize,
    last_cc: usize,
    pattern: BayerPattern,
    tile_size: usize,
    tile_area: usize,
) where
    T: RawFloat,
{
    for rr in 0..last_rr {
        let in_mmse_rr = rr >= 10 && rr < last_rr - 10;
        for cc in 0..last_cc {
            let sample = q(qix, 5, rr, cc, tile_size, tile_area);
            let c = tile_channel(pattern, rr, cc);
            qix[tile_index(c, rr, cc, tile_size, tile_area)] = sample;
            if c != GREEN && in_mmse_rr && cc >= 10 && cc < last_cc - 10 {
                qix[tile_index(GREEN, rr, cc, tile_size, tile_area)] =
                    sample + q(qix, 4, rr, cc, tile_size, tile_area);
            }
        }
    }
}

fn interpolate_red_blue<T>(
    qix: &mut [T],
    last_rr: usize,
    last_cc: usize,
    pattern: BayerPattern,
    tile_size: usize,
    tile_area: usize,
) where
    T: RawFloat,
{
    for rr in 11..last_rr - 11 {
        let mut cc = 11 + (tile_channel(pattern, rr, 12) & 1);
        while cc < last_cc - 11 {
            let mut c = tile_channel(pattern, rr, cc + 1);
            let green = q(qix, GREEN, rr, cc, tile_size, tile_area);
            let value = num!(0.5).mul_add(
                q(qix, c, rr, cc - 1, tile_size, tile_area)
                    - q(qix, GREEN, rr, cc - 1, tile_size, tile_area)
                    + q(qix, c, rr, cc + 1, tile_size, tile_area)
                    - q(qix, GREEN, rr, cc + 1, tile_size, tile_area),
                green,
            );
            qix[tile_index(c, rr, cc, tile_size, tile_area)] = value;
            c = 2 - c;
            let value = num!(0.5).mul_add(
                q(qix, c, rr - 1, cc, tile_size, tile_area)
                    - q(qix, GREEN, rr - 1, cc, tile_size, tile_area)
                    + q(qix, c, rr + 1, cc, tile_size, tile_area)
                    - q(qix, GREEN, rr + 1, cc, tile_size, tile_area),
                green,
            );
            qix[tile_index(c, rr, cc, tile_size, tile_area)] = value;
            cc += 2;
        }
    }

    for rr in 11..last_rr - 11 {
        let mut cc = 11 + (tile_channel(pattern, rr, 11) & 1);
        while cc < last_cc - 11 {
            let c = 2 - tile_channel(pattern, rr, cc);
            let green = q(qix, GREEN, rr, cc, tile_size, tile_area);
            let value = num!(0.25).mul_add(
                q(qix, c, rr - 1, cc, tile_size, tile_area)
                    - q(qix, GREEN, rr - 1, cc, tile_size, tile_area)
                    + q(qix, c, rr, cc - 1, tile_size, tile_area)
                    - q(qix, GREEN, rr, cc - 1, tile_size, tile_area)
                    + q(qix, c, rr, cc + 1, tile_size, tile_area)
                    - q(qix, GREEN, rr, cc + 1, tile_size, tile_area)
                    + q(qix, c, rr + 1, cc, tile_size, tile_area)
                    - q(qix, GREEN, rr + 1, cc, tile_size, tile_area),
                green,
            );
            qix[tile_index(c, rr, cc, tile_size, tile_area)] = value;
            cc += 2;
        }
    }
}

fn median_pass<T>(
    qix: &mut [T],
    margin: usize,
    last_rr: usize,
    last_cc: usize,
    pattern: BayerPattern,
    tile_size: usize,
    tile_area: usize,
) where
    T: RawFloat,
{
    for rr in margin..last_rr - margin {
        for color in [RED, BLUE] {
            let correction_channel = if color == RED { 3 } else { 4 };
            for cc in margin..last_cc - margin {
                let mut samples = [T::zero(); 9];
                let mut slot = 0;
                for dy in -1_i32..=1 {
                    for dx in -1_i32..=1 {
                        let ny = (rr as isize + dy as isize) as usize;
                        let nx = (cc as isize + dx as isize) as usize;
                        samples[slot] = q(qix, color, ny, nx, tile_size, tile_area)
                            - q(qix, GREEN, ny, nx, tile_size, tile_area);
                        slot += 1;
                    }
                }
                qix[tile_index(correction_channel, rr, cc, tile_size, tile_area)] =
                    median9(&samples);
            }
        }
    }

    for rr in margin..last_rr - margin {
        for cc in margin..last_cc - margin {
            let c = tile_channel(pattern, rr, cc);
            if c == GREEN {
                let green = q(qix, GREEN, rr, cc, tile_size, tile_area);
                qix[tile_index(RED, rr, cc, tile_size, tile_area)] =
                    green + q(qix, 3, rr, cc, tile_size, tile_area);
                qix[tile_index(BLUE, rr, cc, tile_size, tile_area)] =
                    green + q(qix, 4, rr, cc, tile_size, tile_area);
            } else {
                let opposite = 2 - c;
                let correction_channel = if opposite == RED { 3 } else { 4 };
                qix[tile_index(opposite, rr, cc, tile_size, tile_area)] =
                    q(qix, GREEN, rr, cc, tile_size, tile_area)
                        + q(qix, correction_channel, rr, cc, tile_size, tile_area);
                qix[tile_index(GREEN, rr, cc, tile_size, tile_area)] = num!(0.5)
                    * (q(qix, RED, rr, cc, tile_size, tile_area)
                        - q(qix, 3, rr, cc, tile_size, tile_area)
                        + q(qix, BLUE, rr, cc, tile_size, tile_area)
                        - q(qix, 4, rr, cc, tile_size, tile_area));
            }
        }
    }
}

#[inline(always)]
const fn tile_index(
    channel: usize,
    rr: usize,
    cc: usize,
    tile_size: usize,
    tile_area: usize,
) -> usize {
    channel * tile_area + rr * tile_size + cc
}

#[inline(always)]
const fn q<T>(
    qix: &[T],
    channel: usize,
    rr: usize,
    cc: usize,
    tile_size: usize,
    tile_area: usize,
) -> T
where
    T: RawFloat,
{
    qix[tile_index(channel, rr, cc, tile_size, tile_area)]
}

#[inline(always)]
const fn tile_channel(pattern: BayerPattern, rr: usize, cc: usize) -> usize {
    channel(pattern, cc as u32, rr as u32)
}

#[inline]
#[allow(unused_assignments)]
fn median9<T>(pixels: &[T; 9]) -> T
where
    T: RawFloat,
{
    let [
        mut p0,
        mut p1,
        mut p2,
        mut p3,
        mut p4,
        mut p5,
        mut p6,
        mut p7,
        mut p8,
    ] = *pixels;
    macro_rules! cas {
        ($a:expr, $b:expr) => {
            let lo = $a.min($b);
            let hi = $a.max($b);
            $a = lo;
            $b = hi;
        };
    }
    cas!(p1, p2);
    cas!(p4, p5);
    cas!(p7, p8);
    cas!(p0, p1);
    cas!(p3, p4);
    cas!(p6, p7);
    cas!(p1, p2);
    cas!(p4, p5);
    cas!(p7, p8);
    cas!(p0, p3);
    cas!(p5, p8);
    cas!(p4, p7);
    cas!(p3, p6);
    cas!(p1, p4);
    cas!(p2, p5);
    cas!(p4, p7);
    cas!(p4, p2);
    cas!(p6, p4);
    cas!(p4, p2);
    p4
}

#[inline(always)]
fn square<T>(value: T) -> T
where
    T: RawFloat,
{
    value * value
}

mod lmmse_simd {
    use fearless_simd::{Level, Select, Simd, SimdBase, SimdFloat, dispatch};

    use super::{
        GREEN, RED, REFINE_EDGE_SCALE, VARIANCE_FLOOR, median9, reflect_index, tile_channel,
    };
    use crate::{BayerChannel, BayerPattern};

    #[inline(always)]
    fn mmse_value_vec<S: Simd>(
        filtered: [S::f32s; 9],
        raw: [S::f32s; 9],
        nine: S::f32s,
        floor: S::f32s,
        zero: S::f32s,
    ) -> (S::f32s, S::f32s) {
        let sum_f = filtered[0]
            + filtered[1]
            + filtered[2]
            + filtered[3]
            + filtered[4]
            + filtered[5]
            + filtered[6]
            + filtered[7]
            + filtered[8];
        let mean = sum_f / nine;
        let fc = filtered[4];

        let mut vf = floor;
        let mut vr = floor;
        let mut k = 0;
        while k < 9 {
            let df = filtered[k] - mean;
            vf += df * df;
            let dr = filtered[k] - raw[k];
            vr += dr * dr;
            k += 1;
        }
        let denom = vf + vr;
        let pos = denom.simd_gt(zero);
        let val_pos = fc.mul_add(vr, raw[4] * vf) / denom;
        let var_pos = (vf * vr) / denom;
        (pos.select(val_pos, fc), pos.select(var_pos, zero))
    }

    #[inline(always)]
    fn median9_vec<S: Simd>(mut p: [S::f32s; 9]) -> S::f32s {
        macro_rules! cas {
            ($i:literal, $j:literal) => {
                let a = p[$i];
                let b = p[$j];
                p[$i] = a.min(b);
                p[$j] = a.max(b);
            };
        }
        cas!(1, 2);
        cas!(4, 5);
        cas!(7, 8);
        cas!(0, 1);
        cas!(3, 4);
        cas!(6, 7);
        cas!(1, 2);
        cas!(4, 5);
        cas!(7, 8);
        cas!(0, 3);
        cas!(5, 8);
        cas!(4, 7);
        cas!(3, 6);
        cas!(1, 4);
        cas!(2, 5);
        cas!(4, 7);
        cas!(4, 2);
        cas!(6, 4);
        cas!(4, 2);
        p[4]
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn process_tile_f32_impl<S: Simd>(
        simd: S,
        qix: &mut [f32],
        input: &[f32],
        rx: &[usize],
        width: usize,
        height: usize,
        pattern: BayerPattern,
        ts: usize,
        tile_area: usize,
        row_start: usize,
        halo: usize,
        last_rr: usize,
        last_cc: usize,
        median_passes: usize,
        refinement_passes: usize,
        h: [f32; 5],
        inv_scale: f32,
    ) {
        let n = S::f32s::LEN;
        let zero = S::f32s::splat(simd, 0.0);
        let half = S::f32s::splat(simd, 0.5);
        let quarter = S::f32s::splat(simd, 0.25);
        let one = S::f32s::splat(simd, 1.0);
        let inv9 = S::f32s::splat(simd, 9.0);
        let floor = S::f32s::splat(simd, VARIANCE_FLOOR as f32);
        let edge_scale = S::f32s::splat(simd, REFINE_EDGE_SCALE as f32);

        let even_vals = [
            1.0_f32, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0,
        ];
        let mask_even = S::f32s::from_slice(simd, &even_vals[..n]).simd_gt(half);
        let mask_odd = !mask_even;

        let sign_even_pos = S::f32s::from_slice(
            simd,
            &[
                1.0_f32, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0,
                1.0, -1.0,
            ][..n],
        );
        let sign_even_neg = -sign_even_pos;

        let (p0, rest) = qix.split_at_mut(tile_area);
        let (p1, rest) = rest.split_at_mut(tile_area);
        let (p2, rest) = rest.split_at_mut(tile_area);
        let (p3, rest) = rest.split_at_mut(tile_area);
        let (p4, p5) = rest.split_at_mut(tile_area);

        // Pass 0: Load & scale into p5
        for rr in 0..last_rr {
            let row = reflect_index(row_start as isize + rr as isize - halo as isize, height);
            let row_in = &input[row * width..];
            let base = rr * ts;
            for (cc, &rx_col) in rx.iter().enumerate().take(last_cc) {
                p5[base + cc] = row_in[rx_col] * inv_scale;
            }
        }

        // Pass 1: color_differences (2..last_rr - 2)
        for rr in 2..last_rr - 2 {
            let base = rr * ts;
            let sign = if tile_channel(pattern, rr, 2) == GREEN {
                sign_even_neg
            } else {
                sign_even_pos
            };
            let cc_end = last_cc - 2;
            let mut cc = 2;
            while cc + n <= cc_end {
                let idx = base + cc;
                let c0 = S::f32s::from_slice(simd, &p5[idx..idx + n]);
                let hl1 = S::f32s::from_slice(simd, &p5[idx - 1..idx - 1 + n]);
                let hr1 = S::f32s::from_slice(simd, &p5[idx + 1..idx + 1 + n]);
                let hl2 = S::f32s::from_slice(simd, &p5[idx - 2..idx - 2 + n]);
                let hr2 = S::f32s::from_slice(simd, &p5[idx + 2..idx + 2 + n]);
                let vu1 = S::f32s::from_slice(simd, &p5[idx - ts..idx - ts + n]);
                let vd1 = S::f32s::from_slice(simd, &p5[idx + ts..idx + ts + n]);
                let vu2 = S::f32s::from_slice(simd, &p5[idx - 2 * ts..idx - 2 * ts + n]);
                let vd2 = S::f32s::from_slice(simd, &p5[idx + 2 * ts..idx + 2 * ts + n]);

                let dh = (half.mul_add(hl1 + hr1 - c0, -quarter * (hl2 + hr2))) * sign;
                let dv = (half.mul_add(vu1 + vd1 - c0, -quarter * (vu2 + vd2))) * sign;
                dh.store_slice(&mut p0[idx..idx + n]);
                dv.store_slice(&mut p1[idx..idx + n]);
                cc += n;
            }
            while cc < cc_end {
                let idx = base + cc;
                let c0 = p5[idx];
                let s = if tile_channel(pattern, rr, cc) == GREEN {
                    -1.0_f32
                } else {
                    1.0_f32
                };
                p0[idx] = 0.5_f32.mul_add(
                    p5[idx - 1] + p5[idx + 1] - c0,
                    -0.25 * (p5[idx - 2] + p5[idx + 2]),
                ) * s;
                p1[idx] = 0.5_f32.mul_add(
                    p5[idx - ts] + p5[idx + ts] - c0,
                    -0.25 * (p5[idx - 2 * ts] + p5[idx + 2 * ts]),
                ) * s;
                cc += 1;
            }
        }

        // Pass 2: low_pass (6..last_rr - 6)
        let vh0 = S::f32s::splat(simd, h[0]);
        let vh1 = S::f32s::splat(simd, h[1]);
        let vh2 = S::f32s::splat(simd, h[2]);
        let vh3 = S::f32s::splat(simd, h[3]);
        let vh4 = S::f32s::splat(simd, h[4]);
        for rr in 6..last_rr - 6 {
            let base = rr * ts;
            let cc_end = last_cc - 6;
            let mut cc = 6;
            while cc + n <= cc_end {
                let idx = base + cc;
                let ph = vh4.mul_add(
                    S::f32s::from_slice(simd, &p0[idx - 4..idx - 4 + n])
                        + S::f32s::from_slice(simd, &p0[idx + 4..idx + 4 + n]),
                    vh3.mul_add(
                        S::f32s::from_slice(simd, &p0[idx - 3..idx - 3 + n])
                            + S::f32s::from_slice(simd, &p0[idx + 3..idx + 3 + n]),
                        vh2.mul_add(
                            S::f32s::from_slice(simd, &p0[idx - 2..idx - 2 + n])
                                + S::f32s::from_slice(simd, &p0[idx + 2..idx + 2 + n]),
                            vh1.mul_add(
                                S::f32s::from_slice(simd, &p0[idx - 1..idx - 1 + n])
                                    + S::f32s::from_slice(simd, &p0[idx + 1..idx + 1 + n]),
                                vh0 * S::f32s::from_slice(simd, &p0[idx..idx + n]),
                            ),
                        ),
                    ),
                );
                let pv = vh4.mul_add(
                    S::f32s::from_slice(simd, &p1[idx - 4 * ts..idx - 4 * ts + n])
                        + S::f32s::from_slice(simd, &p1[idx + 4 * ts..idx + 4 * ts + n]),
                    vh3.mul_add(
                        S::f32s::from_slice(simd, &p1[idx - 3 * ts..idx - 3 * ts + n])
                            + S::f32s::from_slice(simd, &p1[idx + 3 * ts..idx + 3 * ts + n]),
                        vh2.mul_add(
                            S::f32s::from_slice(simd, &p1[idx - 2 * ts..idx - 2 * ts + n])
                                + S::f32s::from_slice(simd, &p1[idx + 2 * ts..idx + 2 * ts + n]),
                            vh1.mul_add(
                                S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n])
                                    + S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n]),
                                vh0 * S::f32s::from_slice(simd, &p1[idx..idx + n]),
                            ),
                        ),
                    ),
                );
                ph.store_slice(&mut p2[idx..idx + n]);
                pv.store_slice(&mut p3[idx..idx + n]);
                cc += n;
            }
            while cc < cc_end {
                let idx = base + cc;
                p2[idx] = h[4].mul_add(
                    p0[idx - 4] + p0[idx + 4],
                    h[3].mul_add(
                        p0[idx - 3] + p0[idx + 3],
                        h[2].mul_add(
                            p0[idx - 2] + p0[idx + 2],
                            h[1].mul_add(p0[idx - 1] + p0[idx + 1], h[0] * p0[idx]),
                        ),
                    ),
                );
                p3[idx] = h[4].mul_add(
                    p1[idx - 4 * ts] + p1[idx + 4 * ts],
                    h[3].mul_add(
                        p1[idx - 3 * ts] + p1[idx + 3 * ts],
                        h[2].mul_add(
                            p1[idx - 2 * ts] + p1[idx + 2 * ts],
                            h[1].mul_add(p1[idx - ts] + p1[idx + ts], h[0] * p1[idx]),
                        ),
                    ),
                );
                cc += 1;
            }
        }

        // Pass 3: mmse_interpolate (10..last_rr - 10)
        for rr in 10..last_rr - 10 {
            let base = rr * ts;
            let cc_end = last_cc - 10;
            let mut cc = 10;
            while cc + n <= cc_end {
                let idx = base + cc;
                let hf = [
                    S::f32s::from_slice(simd, &p2[idx - 4..idx - 4 + n]),
                    S::f32s::from_slice(simd, &p2[idx - 3..idx - 3 + n]),
                    S::f32s::from_slice(simd, &p2[idx - 2..idx - 2 + n]),
                    S::f32s::from_slice(simd, &p2[idx - 1..idx - 1 + n]),
                    S::f32s::from_slice(simd, &p2[idx..idx + n]),
                    S::f32s::from_slice(simd, &p2[idx + 1..idx + 1 + n]),
                    S::f32s::from_slice(simd, &p2[idx + 2..idx + 2 + n]),
                    S::f32s::from_slice(simd, &p2[idx + 3..idx + 3 + n]),
                    S::f32s::from_slice(simd, &p2[idx + 4..idx + 4 + n]),
                ];
                let hr = [
                    S::f32s::from_slice(simd, &p0[idx - 4..idx - 4 + n]),
                    S::f32s::from_slice(simd, &p0[idx - 3..idx - 3 + n]),
                    S::f32s::from_slice(simd, &p0[idx - 2..idx - 2 + n]),
                    S::f32s::from_slice(simd, &p0[idx - 1..idx - 1 + n]),
                    S::f32s::from_slice(simd, &p0[idx..idx + n]),
                    S::f32s::from_slice(simd, &p0[idx + 1..idx + 1 + n]),
                    S::f32s::from_slice(simd, &p0[idx + 2..idx + 2 + n]),
                    S::f32s::from_slice(simd, &p0[idx + 3..idx + 3 + n]),
                    S::f32s::from_slice(simd, &p0[idx + 4..idx + 4 + n]),
                ];
                let (xh, vh) = mmse_value_vec::<S>(hf, hr, inv9, floor, zero);

                let vf = [
                    S::f32s::from_slice(simd, &p3[idx - 4 * ts..idx - 4 * ts + n]),
                    S::f32s::from_slice(simd, &p3[idx - 3 * ts..idx - 3 * ts + n]),
                    S::f32s::from_slice(simd, &p3[idx - 2 * ts..idx - 2 * ts + n]),
                    S::f32s::from_slice(simd, &p3[idx - ts..idx - ts + n]),
                    S::f32s::from_slice(simd, &p3[idx..idx + n]),
                    S::f32s::from_slice(simd, &p3[idx + ts..idx + ts + n]),
                    S::f32s::from_slice(simd, &p3[idx + 2 * ts..idx + 2 * ts + n]),
                    S::f32s::from_slice(simd, &p3[idx + 3 * ts..idx + 3 * ts + n]),
                    S::f32s::from_slice(simd, &p3[idx + 4 * ts..idx + 4 * ts + n]),
                ];
                let vr = [
                    S::f32s::from_slice(simd, &p1[idx - 4 * ts..idx - 4 * ts + n]),
                    S::f32s::from_slice(simd, &p1[idx - 3 * ts..idx - 3 * ts + n]),
                    S::f32s::from_slice(simd, &p1[idx - 2 * ts..idx - 2 * ts + n]),
                    S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n]),
                    S::f32s::from_slice(simd, &p1[idx..idx + n]),
                    S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n]),
                    S::f32s::from_slice(simd, &p1[idx + 2 * ts..idx + 2 * ts + n]),
                    S::f32s::from_slice(simd, &p1[idx + 3 * ts..idx + 3 * ts + n]),
                    S::f32s::from_slice(simd, &p1[idx + 4 * ts..idx + 4 * ts + n]),
                ];
                let (xv, vv) = mmse_value_vec::<S>(vf, vr, inv9, floor, zero);

                let denom = vh + vv;
                let fused = denom
                    .simd_gt(zero)
                    .select(xv.mul_add(vh, xh * vv) / denom, (xh + xv) * half);
                fused.store_slice(&mut p4[idx..idx + n]);
                cc += n;
            }
            if cc < cc_end {
                let start = if tile_channel(pattern, rr, cc) != GREEN {
                    cc
                } else {
                    cc + 1
                };
                for c_col in (start..cc_end).step_by(2) {
                    let idx = base + c_col;
                    let hf = [
                        p2[idx - 4],
                        p2[idx - 3],
                        p2[idx - 2],
                        p2[idx - 1],
                        p2[idx],
                        p2[idx + 1],
                        p2[idx + 2],
                        p2[idx + 3],
                        p2[idx + 4],
                    ];
                    let hr = [
                        p0[idx - 4],
                        p0[idx - 3],
                        p0[idx - 2],
                        p0[idx - 1],
                        p0[idx],
                        p0[idx + 1],
                        p0[idx + 2],
                        p0[idx + 3],
                        p0[idx + 4],
                    ];
                    let (xh, vh) = super::mmse_value(hf, hr);
                    let vf = [
                        p3[idx - 4 * ts],
                        p3[idx - 3 * ts],
                        p3[idx - 2 * ts],
                        p3[idx - ts],
                        p3[idx],
                        p3[idx + ts],
                        p3[idx + 2 * ts],
                        p3[idx + 3 * ts],
                        p3[idx + 4 * ts],
                    ];
                    let vr = [
                        p1[idx - 4 * ts],
                        p1[idx - 3 * ts],
                        p1[idx - 2 * ts],
                        p1[idx - ts],
                        p1[idx],
                        p1[idx + ts],
                        p1[idx + 2 * ts],
                        p1[idx + 3 * ts],
                        p1[idx + 4 * ts],
                    ];
                    let (xv, vv) = super::mmse_value(vf, vr);
                    let denom = vh + vv;
                    p4[idx] = if denom > 0.0 {
                        xv.mul_add(vh, xh * vv) / denom
                    } else {
                        (xh + xv) * 0.5
                    };
                }
            }
        }

        // Pass 4: copy_cfa_samples
        // Note: p0=RED, p1=GREEN, p2=BLUE
        for rr in 0..last_rr {
            let base = rr * ts;
            let row_is_r = matches!(
                pattern.channel_at(0, rr as u32),
                BayerChannel::R | BayerChannel::GRedRow
            );
            let opp_plane = if row_is_r { &mut *p0 } else { &mut *p2 };
            let mut cc = 0;
            while cc + n <= last_cc {
                let idx = base + cc;
                let s = S::f32s::from_slice(simd, &p5[idx..idx + n]);
                s.store_slice(&mut opp_plane[idx..idx + n]);
                s.store_slice(&mut p1[idx..idx + n]);
                cc += n;
            }
            while cc < last_cc {
                let idx = base + cc;
                let sample = p5[idx];
                opp_plane[idx] = sample;
                p1[idx] = sample;
                cc += 1;
            }
            if rr >= 10 && rr < last_rr - 10 {
                let rb_is_even = tile_channel(pattern, rr, 10) != GREEN;
                let rb_mask = if rb_is_even { mask_even } else { mask_odd };
                let cc_end = last_cc - 10;
                let mut cc = 10;
                while cc + n <= cc_end {
                    let idx = base + cc;
                    let s = S::f32s::from_slice(simd, &p5[idx..idx + n]);
                    let g_est = s + S::f32s::from_slice(simd, &p4[idx..idx + n]);
                    rb_mask.select(g_est, s).store_slice(&mut p1[idx..idx + n]);
                    cc += n;
                }
                if cc < cc_end {
                    let start = if tile_channel(pattern, rr, cc) != GREEN {
                        cc
                    } else {
                        cc + 1
                    };
                    for c_col in (start..cc_end).step_by(2) {
                        let idx = base + c_col;
                        p1[idx] = p5[idx] + p4[idx];
                    }
                }
            }
        }

        // Pass 5: interpolate_red_blue (11..last_rr - 11)
        // Part A: R & B at Green sites
        for rr in 11..last_rr - 11 {
            let base = rr * ts;
            let row_is_r = matches!(
                pattern.channel_at(0, rr as u32),
                BayerChannel::R | BayerChannel::GRedRow
            );
            let g_is_even = tile_channel(pattern, rr, 11) == GREEN;
            let g_mask = if g_is_even { mask_even } else { mask_odd };
            let cc_end = last_cc - 11;
            let mut cc = 11;
            while cc + n <= cc_end {
                let idx = base + cc;
                let g = S::f32s::from_slice(simd, &p1[idx..idx + n]);
                let gl = S::f32s::from_slice(simd, &p1[idx - 1..idx - 1 + n]);
                let gr = S::f32s::from_slice(simd, &p1[idx + 1..idx + 1 + n]);
                let gu = S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n]);
                let gd = S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n]);

                let (h_plane, v_plane) = if row_is_r { (&*p0, &*p2) } else { (&*p2, &*p0) };
                let hl = S::f32s::from_slice(simd, &h_plane[idx - 1..idx - 1 + n]);
                let hr = S::f32s::from_slice(simd, &h_plane[idx + 1..idx + 1 + n]);
                let vu = S::f32s::from_slice(simd, &v_plane[idx - ts..idx - ts + n]);
                let vd = S::f32s::from_slice(simd, &v_plane[idx + ts..idx + ts + n]);

                let h_val = half.mul_add(hl - gl + hr - gr, g);
                let v_val = half.mul_add(vu - gu + vd - gd, g);
                let (r_new, b_new) = if row_is_r {
                    (h_val, v_val)
                } else {
                    (v_val, h_val)
                };
                let old_r = S::f32s::from_slice(simd, &p0[idx..idx + n]);
                let old_b = S::f32s::from_slice(simd, &p2[idx..idx + n]);
                g_mask
                    .select(r_new, old_r)
                    .store_slice(&mut p0[idx..idx + n]);
                g_mask
                    .select(b_new, old_b)
                    .store_slice(&mut p2[idx..idx + n]);
                cc += n;
            }
            if cc < cc_end {
                let start = if tile_channel(pattern, rr, cc) == GREEN {
                    cc
                } else {
                    cc + 1
                };
                for c_col in (start..cc_end).step_by(2) {
                    let idx = base + c_col;
                    let g = p1[idx];
                    let h_c = tile_channel(pattern, rr, c_col + 1);
                    let (h_val, v_val) = if h_c == RED {
                        (
                            0.5_f32
                                .mul_add(p0[idx - 1] - p1[idx - 1] + p0[idx + 1] - p1[idx + 1], g),
                            0.5_f32.mul_add(
                                p2[idx - ts] - p1[idx - ts] + p2[idx + ts] - p1[idx + ts],
                                g,
                            ),
                        )
                    } else {
                        (
                            0.5_f32
                                .mul_add(p2[idx - 1] - p1[idx - 1] + p2[idx + 1] - p1[idx + 1], g),
                            0.5_f32.mul_add(
                                p0[idx - ts] - p1[idx - ts] + p0[idx + ts] - p1[idx + ts],
                                g,
                            ),
                        )
                    };
                    if h_c == RED {
                        p0[idx] = h_val;
                        p2[idx] = v_val;
                    } else {
                        p2[idx] = h_val;
                        p0[idx] = v_val;
                    }
                }
            }
        }

        // Part B: R at B and B at R sites
        for rr in 11..last_rr - 11 {
            let base = rr * ts;
            let row_is_r = matches!(
                pattern.channel_at(0, rr as u32),
                BayerChannel::R | BayerChannel::GRedRow
            );
            let rb_is_even = tile_channel(pattern, rr, 11) != GREEN;
            let rb_mask = if rb_is_even { mask_even } else { mask_odd };
            let plane = if row_is_r { &mut *p2 } else { &mut *p0 };
            let cc_end = last_cc - 11;
            let mut cc = 11;
            while cc + n <= cc_end {
                let idx = base + cc;
                let g = S::f32s::from_slice(simd, &p1[idx..idx + n]);
                let cu = S::f32s::from_slice(simd, &plane[idx - ts..idx - ts + n])
                    - S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n]);
                let cl = S::f32s::from_slice(simd, &plane[idx - 1..idx - 1 + n])
                    - S::f32s::from_slice(simd, &p1[idx - 1..idx - 1 + n]);
                let cr = S::f32s::from_slice(simd, &plane[idx + 1..idx + 1 + n])
                    - S::f32s::from_slice(simd, &p1[idx + 1..idx + 1 + n]);
                let cd = S::f32s::from_slice(simd, &plane[idx + ts..idx + ts + n])
                    - S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n]);
                let val = quarter.mul_add(cu + cl + cr + cd, g);
                let old = S::f32s::from_slice(simd, &plane[idx..idx + n]);
                rb_mask
                    .select(val, old)
                    .store_slice(&mut plane[idx..idx + n]);
                cc += n;
            }
            if cc < cc_end {
                let start = if tile_channel(pattern, rr, cc) != GREEN {
                    cc
                } else {
                    cc + 1
                };
                for c_col in (start..cc_end).step_by(2) {
                    let idx = base + c_col;
                    let g = p1[idx];
                    plane[idx] = 0.25_f32.mul_add(
                        (plane[idx - ts] - p1[idx - ts])
                            + (plane[idx - 1] - p1[idx - 1])
                            + (plane[idx + 1] - p1[idx + 1])
                            + (plane[idx + ts] - p1[idx + ts]),
                        g,
                    );
                }
            }
        }

        // Pass 6: median_pass
        for pass in 0..median_passes {
            let margin = 12 + pass;
            for rr in margin..last_rr - margin {
                let base = rr * ts;
                let cc_end = last_cc - margin;
                for is_red in [true, false] {
                    let mut cc = margin;
                    while cc + n <= cc_end {
                        let idx = base + cc;
                        let src = if is_red { &*p0 } else { &*p2 };
                        let s = [
                            S::f32s::from_slice(simd, &src[idx - ts - 1..idx - ts - 1 + n])
                                - S::f32s::from_slice(simd, &p1[idx - ts - 1..idx - ts - 1 + n]),
                            S::f32s::from_slice(simd, &src[idx - ts..idx - ts + n])
                                - S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n]),
                            S::f32s::from_slice(simd, &src[idx - ts + 1..idx - ts + 1 + n])
                                - S::f32s::from_slice(simd, &p1[idx - ts + 1..idx - ts + 1 + n]),
                            S::f32s::from_slice(simd, &src[idx - 1..idx - 1 + n])
                                - S::f32s::from_slice(simd, &p1[idx - 1..idx - 1 + n]),
                            S::f32s::from_slice(simd, &src[idx..idx + n])
                                - S::f32s::from_slice(simd, &p1[idx..idx + n]),
                            S::f32s::from_slice(simd, &src[idx + 1..idx + 1 + n])
                                - S::f32s::from_slice(simd, &p1[idx + 1..idx + 1 + n]),
                            S::f32s::from_slice(simd, &src[idx + ts - 1..idx + ts - 1 + n])
                                - S::f32s::from_slice(simd, &p1[idx + ts - 1..idx + ts - 1 + n]),
                            S::f32s::from_slice(simd, &src[idx + ts..idx + ts + n])
                                - S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n]),
                            S::f32s::from_slice(simd, &src[idx + ts + 1..idx + ts + 1 + n])
                                - S::f32s::from_slice(simd, &p1[idx + ts + 1..idx + ts + 1 + n]),
                        ];
                        let med = median9_vec::<S>(s);
                        let dst = if is_red { &mut *p3 } else { &mut *p4 };
                        med.store_slice(&mut dst[idx..idx + n]);
                        cc += n;
                    }
                    while cc < cc_end {
                        let idx = base + cc;
                        let src = if is_red { &*p0 } else { &*p2 };
                        let samples = [
                            src[idx - ts - 1] - p1[idx - ts - 1],
                            src[idx - ts] - p1[idx - ts],
                            src[idx - ts + 1] - p1[idx - ts + 1],
                            src[idx - 1] - p1[idx - 1],
                            src[idx] - p1[idx],
                            src[idx + 1] - p1[idx + 1],
                            src[idx + ts - 1] - p1[idx + ts - 1],
                            src[idx + ts] - p1[idx + ts],
                            src[idx + ts + 1] - p1[idx + ts + 1],
                        ];
                        let dst = if is_red { &mut *p3 } else { &mut *p4 };
                        dst[idx] = median9(&samples);
                        cc += 1;
                    }
                }
            }

            for rr in margin..last_rr - margin {
                let base = rr * ts;
                let row_is_r = matches!(
                    pattern.channel_at(0, rr as u32),
                    BayerChannel::R | BayerChannel::GRedRow
                );
                let g_is_even = tile_channel(pattern, rr, margin) == GREEN;
                let g_mask = if g_is_even { mask_even } else { mask_odd };
                let cc_end = last_cc - margin;
                let mut cc = margin;
                while cc + n <= cc_end {
                    let idx = base + cc;
                    let r = S::f32s::from_slice(simd, &p0[idx..idx + n]);
                    let g = S::f32s::from_slice(simd, &p1[idx..idx + n]);
                    let b = S::f32s::from_slice(simd, &p2[idx..idx + n]);
                    let c3 = S::f32s::from_slice(simd, &p3[idx..idx + n]);
                    let c4 = S::f32s::from_slice(simd, &p4[idx..idx + n]);

                    let r_out = if row_is_r {
                        g_mask.select(g + c3, r)
                    } else {
                        g + c3
                    };
                    let b_out = if row_is_r {
                        g + c4
                    } else {
                        g_mask.select(g + c4, b)
                    };
                    let g_rb = half * (r_out - c3 + b_out - c4);
                    let g_out = g_mask.select(g, g_rb);
                    r_out.store_slice(&mut p0[idx..idx + n]);
                    g_out.store_slice(&mut p1[idx..idx + n]);
                    b_out.store_slice(&mut p2[idx..idx + n]);
                    cc += n;
                }
                while cc < cc_end {
                    let idx = base + cc;
                    let c = tile_channel(pattern, rr, cc);
                    if c == GREEN {
                        let g = p1[idx];
                        p0[idx] = g + p3[idx];
                        p2[idx] = g + p4[idx];
                    } else {
                        let g = p1[idx];
                        if c == RED {
                            p2[idx] = g + p4[idx];
                        } else {
                            p0[idx] = g + p3[idx];
                        }
                        p1[idx] = 0.5 * (p0[idx] - p3[idx] + p2[idx] - p4[idx]);
                    }
                    cc += 1;
                }
            }
        }

        // Pass 7: Restore measured CFA samples
        let restore_margin = if median_passes > 0 { 14 } else { 11 };
        for rr in restore_margin..last_rr - restore_margin {
            let base = rr * ts;
            let row_is_r = matches!(
                pattern.channel_at(0, rr as u32),
                BayerChannel::R | BayerChannel::GRedRow
            );
            let g_is_even = tile_channel(pattern, rr, restore_margin) == GREEN;
            let g_mask = if g_is_even { mask_even } else { mask_odd };
            let opp_plane = if row_is_r { &mut *p0 } else { &mut *p2 };
            let cc_end = last_cc - restore_margin;
            let mut cc = restore_margin;
            while cc + n <= cc_end {
                let idx = base + cc;
                let s = S::f32s::from_slice(simd, &p5[idx..idx + n]);
                let old_g = S::f32s::from_slice(simd, &p1[idx..idx + n]);
                let old_o = S::f32s::from_slice(simd, &opp_plane[idx..idx + n]);
                g_mask.select(s, old_g).store_slice(&mut p1[idx..idx + n]);
                g_mask
                    .select(old_o, s)
                    .store_slice(&mut opp_plane[idx..idx + n]);
                cc += n;
            }
            while cc < cc_end {
                let idx = base + cc;
                let c = tile_channel(pattern, rr, cc);
                match c {
                    RED => p0[idx] = p5[idx],
                    GREEN => p1[idx] = p5[idx],
                    _ => p2[idx] = p5[idx],
                }
                cc += 1;
            }
        }

        // Pass 8: refine_tile
        for pass in 0..refinement_passes {
            let base_m = 14 + 6 * pass;

            // m0: refine G at R/B sites
            let m0 = base_m + 2;
            for rr in m0..last_rr - m0 {
                let row_off = rr * ts;
                let row_is_r = matches!(
                    pattern.channel_at(0, rr as u32),
                    BayerChannel::R | BayerChannel::GRedRow
                );
                let rb_is_even = tile_channel(pattern, rr, m0) != GREEN;
                let rb_mask = if rb_is_even { mask_even } else { mask_odd };
                let c_plane = if row_is_r { &*p0 } else { &*p2 };
                let cc_end = last_cc - m0;
                let mut cc = m0;
                while cc + n <= cc_end {
                    let idx = row_off + cc;
                    let cc_val = S::f32s::from_slice(simd, &c_plane[idx..idx + n]);
                    let hg = (S::f32s::from_slice(simd, &p1[idx + 1..idx + 1 + n])
                        - S::f32s::from_slice(simd, &p1[idx - 1..idx - 1 + n]))
                    .abs();
                    let vg = (S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n])
                        - S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n]))
                    .abs();
                    let left = one
                        / (edge_scale
                            + (S::f32s::from_slice(simd, &c_plane[idx - 2..idx - 2 + n]) - cc_val)
                                .abs()
                            + hg);
                    let right = one
                        / (edge_scale
                            + (S::f32s::from_slice(simd, &c_plane[idx + 2..idx + 2 + n]) - cc_val)
                                .abs()
                            + hg);
                    let up = one
                        / (edge_scale
                            + (S::f32s::from_slice(
                                simd,
                                &c_plane[idx - 2 * ts..idx - 2 * ts + n],
                            ) - cc_val)
                                .abs()
                            + vg);
                    let down = one
                        / (edge_scale
                            + (S::f32s::from_slice(
                                simd,
                                &c_plane[idx + 2 * ts..idx + 2 * ts + n],
                            ) - cc_val)
                                .abs()
                            + vg);
                    let ld = S::f32s::from_slice(simd, &p1[idx - 1..idx - 1 + n])
                        - S::f32s::from_slice(simd, &c_plane[idx - 1..idx - 1 + n]);
                    let rd = S::f32s::from_slice(simd, &p1[idx + 1..idx + 1 + n])
                        - S::f32s::from_slice(simd, &c_plane[idx + 1..idx + 1 + n]);
                    let ud = S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n])
                        - S::f32s::from_slice(simd, &c_plane[idx - ts..idx - ts + n]);
                    let dd = S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n])
                        - S::f32s::from_slice(simd, &c_plane[idx + ts..idx + ts + n]);
                    let num = ld.mul_add(left, rd.mul_add(right, ud.mul_add(up, dd * down)));
                    let g_new = cc_val + num / (left + right + up + down);
                    let old_g = S::f32s::from_slice(simd, &p1[idx..idx + n]);
                    rb_mask
                        .select(g_new, old_g)
                        .store_slice(&mut p1[idx..idx + n]);
                    cc += n;
                }
                if cc < cc_end {
                    let start = if tile_channel(pattern, rr, cc) != GREEN {
                        cc
                    } else {
                        cc + 1
                    };
                    let es = REFINE_EDGE_SCALE as f32;
                    for c_col in (start..cc_end).step_by(2) {
                        let idx = row_off + c_col;
                        let cc_val = c_plane[idx];
                        let hg = (p1[idx + 1] - p1[idx - 1]).abs();
                        let vg = (p1[idx + ts] - p1[idx - ts]).abs();
                        let left = 1.0 / (es + (c_plane[idx - 2] - cc_val).abs() + hg);
                        let right = 1.0 / (es + (c_plane[idx + 2] - cc_val).abs() + hg);
                        let up = 1.0 / (es + (c_plane[idx - 2 * ts] - cc_val).abs() + vg);
                        let down = 1.0 / (es + (c_plane[idx + 2 * ts] - cc_val).abs() + vg);
                        let num = (p1[idx - 1] - c_plane[idx - 1]).mul_add(
                            left,
                            (p1[idx + 1] - c_plane[idx + 1]).mul_add(
                                right,
                                (p1[idx - ts] - c_plane[idx - ts])
                                    .mul_add(up, (p1[idx + ts] - c_plane[idx + ts]) * down),
                            ),
                        );
                        p1[idx] = cc_val + num / (left + right + up + down);
                    }
                }
            }

            // m1: refine R & B at Green sites
            let m1 = base_m + 4;
            for rr in m1..last_rr - m1 {
                let row_off = rr * ts;
                let g_is_even = tile_channel(pattern, rr, m1) == GREEN;
                let g_mask = if g_is_even { mask_even } else { mask_odd };
                let cc_end = last_cc - m1;
                let mut cc = m1;
                while cc + n <= cc_end {
                    let idx = row_off + cc;
                    let gc = S::f32s::from_slice(simd, &p1[idx..idx + n]);
                    let lg = (S::f32s::from_slice(simd, &p1[idx - 2..idx - 2 + n]) - gc).abs();
                    let rg = (S::f32s::from_slice(simd, &p1[idx + 2..idx + 2 + n]) - gc).abs();
                    let ug =
                        (S::f32s::from_slice(simd, &p1[idx - 2 * ts..idx - 2 * ts + n]) - gc).abs();
                    let dg =
                        (S::f32s::from_slice(simd, &p1[idx + 2 * ts..idx + 2 * ts + n]) - gc).abs();

                    // R plane
                    {
                        let hc = (S::f32s::from_slice(simd, &p0[idx + 1..idx + 1 + n])
                            - S::f32s::from_slice(simd, &p0[idx - 1..idx - 1 + n]))
                        .abs();
                        let vc = (S::f32s::from_slice(simd, &p0[idx + ts..idx + ts + n])
                            - S::f32s::from_slice(simd, &p0[idx - ts..idx - ts + n]))
                        .abs();
                        let l = one / (edge_scale + lg + hc);
                        let r = one / (edge_scale + rg + hc);
                        let u = one / (edge_scale + ug + vc);
                        let d = one / (edge_scale + dg + vc);
                        let ld = S::f32s::from_slice(simd, &p1[idx - 1..idx - 1 + n])
                            - S::f32s::from_slice(simd, &p0[idx - 1..idx - 1 + n]);
                        let rd = S::f32s::from_slice(simd, &p1[idx + 1..idx + 1 + n])
                            - S::f32s::from_slice(simd, &p0[idx + 1..idx + 1 + n]);
                        let ud = S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n])
                            - S::f32s::from_slice(simd, &p0[idx - ts..idx - ts + n]);
                        let dd = S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n])
                            - S::f32s::from_slice(simd, &p0[idx + ts..idx + ts + n]);
                        let num = ld.mul_add(l, rd.mul_add(r, ud.mul_add(u, dd * d)));
                        let new_r = gc - num / (l + r + u + d);
                        let old_r = S::f32s::from_slice(simd, &p0[idx..idx + n]);
                        g_mask
                            .select(new_r, old_r)
                            .store_slice(&mut p0[idx..idx + n]);
                    }
                    // B plane
                    {
                        let hc = (S::f32s::from_slice(simd, &p2[idx + 1..idx + 1 + n])
                            - S::f32s::from_slice(simd, &p2[idx - 1..idx - 1 + n]))
                        .abs();
                        let vc = (S::f32s::from_slice(simd, &p2[idx + ts..idx + ts + n])
                            - S::f32s::from_slice(simd, &p2[idx - ts..idx - ts + n]))
                        .abs();
                        let l = one / (edge_scale + lg + hc);
                        let r = one / (edge_scale + rg + hc);
                        let u = one / (edge_scale + ug + vc);
                        let d = one / (edge_scale + dg + vc);
                        let ld = S::f32s::from_slice(simd, &p1[idx - 1..idx - 1 + n])
                            - S::f32s::from_slice(simd, &p2[idx - 1..idx - 1 + n]);
                        let rd = S::f32s::from_slice(simd, &p1[idx + 1..idx + 1 + n])
                            - S::f32s::from_slice(simd, &p2[idx + 1..idx + 1 + n]);
                        let ud = S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n])
                            - S::f32s::from_slice(simd, &p2[idx - ts..idx - ts + n]);
                        let dd = S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n])
                            - S::f32s::from_slice(simd, &p2[idx + ts..idx + ts + n]);
                        let num = ld.mul_add(l, rd.mul_add(r, ud.mul_add(u, dd * d)));
                        let new_b = gc - num / (l + r + u + d);
                        let old_b = S::f32s::from_slice(simd, &p2[idx..idx + n]);
                        g_mask
                            .select(new_b, old_b)
                            .store_slice(&mut p2[idx..idx + n]);
                    }
                    cc += n;
                }
                if cc < cc_end {
                    let start = if tile_channel(pattern, rr, cc) == GREEN {
                        cc
                    } else {
                        cc + 1
                    };
                    let es = REFINE_EDGE_SCALE as f32;
                    for c_col in (start..cc_end).step_by(2) {
                        let idx = row_off + c_col;
                        let gc = p1[idx];
                        let lg = (p1[idx - 2] - gc).abs();
                        let rg = (p1[idx + 2] - gc).abs();
                        let ug = (p1[idx - 2 * ts] - gc).abs();
                        let dg = (p1[idx + 2 * ts] - gc).abs();
                        for plane in [&mut *p0, &mut *p2] {
                            let hc = (plane[idx + 1] - plane[idx - 1]).abs();
                            let vc = (plane[idx + ts] - plane[idx - ts]).abs();
                            let l = 1.0 / (es + lg + hc);
                            let r = 1.0 / (es + rg + hc);
                            let u = 1.0 / (es + ug + vc);
                            let d = 1.0 / (es + dg + vc);
                            let num = (p1[idx - 1] - plane[idx - 1]).mul_add(
                                l,
                                (p1[idx + 1] - plane[idx + 1]).mul_add(
                                    r,
                                    (p1[idx - ts] - plane[idx - ts])
                                        .mul_add(u, (p1[idx + ts] - plane[idx + ts]) * d),
                                ),
                            );
                            plane[idx] = gc - num / (l + r + u + d);
                        }
                    }
                }
            }

            // m2: refine R at B and B at R sites
            let m2 = base_m + 6;
            for rr in m2..last_rr - m2 {
                let row_off = rr * ts;
                let row_is_r = matches!(
                    pattern.channel_at(0, rr as u32),
                    BayerChannel::R | BayerChannel::GRedRow
                );
                let rb_is_even = tile_channel(pattern, rr, m2) != GREEN;
                let rb_mask = if rb_is_even { mask_even } else { mask_odd };
                let (c_plane, d_plane) = if row_is_r {
                    (&mut *p2, &*p0)
                } else {
                    (&mut *p0, &*p2)
                };
                let cc_end = last_cc - m2;
                let mut cc = m2;
                while cc + n <= cc_end {
                    let idx = row_off + cc;
                    let gc = S::f32s::from_slice(simd, &p1[idx..idx + n]);
                    let ci = S::f32s::from_slice(simd, &d_plane[idx..idx + n]);
                    let hg = (S::f32s::from_slice(simd, &p1[idx + 1..idx + 1 + n])
                        - S::f32s::from_slice(simd, &p1[idx - 1..idx - 1 + n]))
                    .abs();
                    let vg = (S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n])
                        - S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n]))
                    .abs();
                    let left = one
                        / (edge_scale
                            + (S::f32s::from_slice(simd, &d_plane[idx - 2..idx - 2 + n]) - ci)
                                .abs()
                            + hg);
                    let right = one
                        / (edge_scale
                            + (S::f32s::from_slice(simd, &d_plane[idx + 2..idx + 2 + n]) - ci)
                                .abs()
                            + hg);
                    let up = one
                        / (edge_scale
                            + (S::f32s::from_slice(
                                simd,
                                &d_plane[idx - 2 * ts..idx - 2 * ts + n],
                            ) - ci)
                                .abs()
                            + vg);
                    let down = one
                        / (edge_scale
                            + (S::f32s::from_slice(
                                simd,
                                &d_plane[idx + 2 * ts..idx + 2 * ts + n],
                            ) - ci)
                                .abs()
                            + vg);
                    let ld = S::f32s::from_slice(simd, &p1[idx - 1..idx - 1 + n])
                        - S::f32s::from_slice(simd, &c_plane[idx - 1..idx - 1 + n]);
                    let rd = S::f32s::from_slice(simd, &p1[idx + 1..idx + 1 + n])
                        - S::f32s::from_slice(simd, &c_plane[idx + 1..idx + 1 + n]);
                    let ud = S::f32s::from_slice(simd, &p1[idx - ts..idx - ts + n])
                        - S::f32s::from_slice(simd, &c_plane[idx - ts..idx - ts + n]);
                    let dd = S::f32s::from_slice(simd, &p1[idx + ts..idx + ts + n])
                        - S::f32s::from_slice(simd, &c_plane[idx + ts..idx + ts + n]);
                    let num = ld.mul_add(left, rd.mul_add(right, ud.mul_add(up, dd * down)));
                    let c_new = gc - num / (left + right + up + down);
                    let old_c = S::f32s::from_slice(simd, &c_plane[idx..idx + n]);
                    rb_mask
                        .select(c_new, old_c)
                        .store_slice(&mut c_plane[idx..idx + n]);
                    cc += n;
                }
                if cc < cc_end {
                    let start = if tile_channel(pattern, rr, cc) != GREEN {
                        cc
                    } else {
                        cc + 1
                    };
                    let es = REFINE_EDGE_SCALE as f32;
                    for c_col in (start..cc_end).step_by(2) {
                        let idx = row_off + c_col;
                        let gc = p1[idx];
                        let ci = d_plane[idx];
                        let hg = (p1[idx + 1] - p1[idx - 1]).abs();
                        let vg = (p1[idx + ts] - p1[idx - ts]).abs();
                        let left = 1.0 / (es + (d_plane[idx - 2] - ci).abs() + hg);
                        let right = 1.0 / (es + (d_plane[idx + 2] - ci).abs() + hg);
                        let up = 1.0 / (es + (d_plane[idx - 2 * ts] - ci).abs() + vg);
                        let down = 1.0 / (es + (d_plane[idx + 2 * ts] - ci).abs() + vg);
                        let num = (p1[idx - 1] - c_plane[idx - 1]).mul_add(
                            left,
                            (p1[idx + 1] - c_plane[idx + 1]).mul_add(
                                right,
                                (p1[idx - ts] - c_plane[idx - ts])
                                    .mul_add(up, (p1[idx + ts] - c_plane[idx + ts]) * down),
                            ),
                        );
                        c_plane[idx] = gc - num / (left + right + up + down);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_tile_f32(
        qix: &mut [f32],
        input: &[f32],
        rx: &[usize],
        width: usize,
        height: usize,
        pattern: BayerPattern,
        ts: usize,
        tile_area: usize,
        row_start: usize,
        halo: usize,
        last_rr: usize,
        last_cc: usize,
        median_passes: usize,
        refinement_passes: usize,
        h: [f32; 5],
        inv_scale: f32,
    ) {
        dispatch!(Level::new(), simd => process_tile_f32_impl(
            simd, qix, input, rx, width, height, pattern, ts, tile_area, row_start,
            halo, last_rr, last_cc, median_passes, refinement_passes, h, inv_scale,
        ));
    }

    #[inline(always)]
    fn write_lmmse_row_f32_impl<S: Simd>(
        simd: S,
        raw: &[f32],
        r_plane: &[f32],
        g_plane: &[f32],
        b_plane: &[f32],
        scale: f32,
        ch0: BayerChannel,
        out: &mut [f32],
    ) {
        let n = S::f32s::LEN;
        let len = raw.len();
        let v_scale = S::f32s::splat(simd, scale);
        let even_vals = [
            1.0_f32, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0,
        ];
        let mask_even =
            S::f32s::from_slice(simd, &even_vals[..n]).simd_gt(S::f32s::splat(simd, 0.5));

        let mut r_buf = [0.0_f32; 16];
        let mut g_buf = [0.0_f32; 16];
        let mut b_buf = [0.0_f32; 16];

        let mut k = 0;
        while k + n <= len {
            let raw_v = S::f32s::from_slice(simd, &raw[k..k + n]);
            let r_s = S::f32s::from_slice(simd, &r_plane[k..k + n]) * v_scale;
            let g_s = S::f32s::from_slice(simd, &g_plane[k..k + n]) * v_scale;
            let b_s = S::f32s::from_slice(simd, &b_plane[k..k + n]) * v_scale;
            let (r_out, g_out, b_out) = match ch0 {
                BayerChannel::R => (
                    mask_even.select(raw_v, r_s),
                    mask_even.select(g_s, raw_v),
                    b_s,
                ),
                BayerChannel::GRedRow => (
                    mask_even.select(r_s, raw_v),
                    mask_even.select(raw_v, g_s),
                    b_s,
                ),
                BayerChannel::B => (
                    r_s,
                    mask_even.select(g_s, raw_v),
                    mask_even.select(raw_v, b_s),
                ),
                BayerChannel::GBlueRow => (
                    r_s,
                    mask_even.select(raw_v, g_s),
                    mask_even.select(b_s, raw_v),
                ),
            };
            r_out.store_slice(&mut r_buf[..n]);
            g_out.store_slice(&mut g_buf[..n]);
            b_out.store_slice(&mut b_buf[..n]);
            let out_slice = &mut out[k * 3..(k + n) * 3];
            for (i, px) in out_slice.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                *px = [r_buf[i], g_buf[i], b_buf[i]];
            }
            k += n;
        }
        while k < len {
            let mut out_px = [r_plane[k] * scale, g_plane[k] * scale, b_plane[k] * scale];
            let measured = match (ch0, k & 1) {
                (BayerChannel::R, 0) | (BayerChannel::GRedRow, 1) => 0,
                (BayerChannel::B, 0) | (BayerChannel::GBlueRow, 1) => 2,
                _ => 1,
            };
            out_px[measured] = raw[k];
            let off = k * 3;
            out[off..off + 3].copy_from_slice(&out_px);
            k += 1;
        }
    }

    pub(super) fn write_lmmse_row_f32(
        raw: &[f32],
        r_plane: &[f32],
        g_plane: &[f32],
        b_plane: &[f32],
        scale: f32,
        ch0: BayerChannel,
        out: &mut [f32],
    ) {
        dispatch!(Level::new(), simd => write_lmmse_row_f32_impl(simd, raw, r_plane, g_plane, b_plane, scale, ch0, out));
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU8;

    use rstest::rstest;

    use super::*;
    use crate::demosaic::IDemosaicPlan;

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

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn fixed_16x16_rggb_mosaic_matches_snapshot() -> mischief::Result<()> {
        let image: MonoImage<f32> = seeded_mosaic(16, 16, -0.5, 2.5);
        let output = DemosaicLmmse.plan(&image, BayerPattern::RGGB)?.render()?;
        insta::assert_snapshot!(crate::demosaic::test_support::format_rgb_3dp(&output));
        Ok(())
    }

    #[rstest]
    #[case(BayerPattern::RGGB)]
    #[case(BayerPattern::BGGR)]
    #[case(BayerPattern::GRBG)]
    #[case(BayerPattern::GBRG)]
    fn uniform_and_colored_constants_are_preserved_everywhere(
        #[case] pattern: BayerPattern,
    ) -> mischief::Result<()> {
        for mode in [
            LmmseMode::Basic,
            LmmseMode::Median,
            LmmseMode::ThreeMedians,
            LmmseMode::Refine(NonZeroU8::new(1).unwrap()),
        ] {
            for value in [-0.25_f32, 0.0_f32, 0.25_f32, 4.0_f32] {
                let image = MonoImage::from_raw(32, 32, vec![value; 32 * 32]).unwrap();
                let output = DemosaicLmmse
                    .plan_with_options(
                        &image,
                        pattern,
                        LmmseOptions {
                            mode,
                            tile_size: LmmseOptions::DEFAULT_TILE_SIZE,
                        },
                    )?
                    .render()?;
                assert!(
                    output
                        .as_raw()
                        .iter()
                        .all(|sample| (*sample - value).abs() < 1.0e-5),
                    "{pattern} {mode:?} failed at {value}"
                );
            }
        }

        let colored = (0..32_u32)
            .flat_map(|y| {
                (0..32_u32).map(move |x| match channel(pattern, x, y) {
                    RED => -0.25_f64,
                    GREEN => 0.5_f64,
                    _ => 2.25_f64,
                })
            })
            .collect();
        let image = MonoImage::from_raw(32, 32, colored).unwrap();
        let output = DemosaicLmmse.plan(&image, pattern)?.render()?;
        for y in 0..32_u32 {
            for x in 0..32_u32 {
                let px = output.get_pixel(x, y).0;
                assert!((px[0] + 0.25).abs() < 1.0e-11, "{pattern} R at ({x},{y})");
                assert!((px[1] - 0.5).abs() < 1.0e-11, "{pattern} G at ({x},{y})");
                assert!((px[2] - 2.25).abs() < 1.0e-11, "{pattern} B at ({x},{y})");
            }
        }
        Ok(())
    }

    #[test]
    fn signed_zero_crossing_ramp_is_finite_and_accurate() -> mischief::Result<()> {
        let width = 32_u32;
        let height = 32_u32;
        let samples = (0..height)
            .flat_map(|y| {
                (0..width).map(move |x| {
                    let t = (x + y) as f64 / f64::from(width + height - 2);
                    0.5f64.mul_add(t, -0.25)
                })
            })
            .collect();
        let image = MonoImage::from_raw(width, height, samples).unwrap();
        let output = DemosaicLmmse.plan(&image, BayerPattern::RGGB)?.render()?;
        for y in 0..height {
            for x in 0..width {
                for ch in output.get_pixel(x, y).0 {
                    assert!(ch.is_finite());
                }
            }
        }
        for y in 10..height - 10 {
            for x in 10..width - 10 {
                let expected = -0.25 + 0.5 * (x + y) as f64 / f64::from(width + height - 2);
                for ch in output.get_pixel(x, y).0 {
                    assert!(
                        (ch - expected).abs() < 1.0e-10,
                        "zero-crossing ramp at ({x},{y}): {ch} vs {expected}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn positive_scale_and_shift_invariance_hold() -> mischief::Result<()> {
        let base_f32: MonoImage<f32> = seeded_mosaic(32, 32, -0.5, 2.5);
        let base_out_f32 = DemosaicLmmse
            .plan(&base_f32, BayerPattern::GBRG)?
            .render()?;
        for scale in [1.0e-4_f32, 1.0e-2, 1.0e2, 1.0e4, 1.0e12, 1.0e-12] {
            let scaled = MonoImage::from_raw(
                32,
                32,
                base_f32.as_raw().iter().map(|v| *v * scale).collect(),
            )
            .unwrap();
            let out = DemosaicLmmse.plan(&scaled, BayerPattern::GBRG)?.render()?;
            for (a, b) in out.as_raw().iter().zip(base_out_f32.as_raw()) {
                assert!(a.is_finite());
                let expected = *b * scale;
                let tol = 1.0e-4 * expected.abs().max(scale);
                assert!(
                    (*a - expected).abs() <= tol,
                    "f32 scale {scale}: {a} vs {expected}"
                );
            }
        }

        let base_f64: MonoImage<f64> = seeded_mosaic(32, 32, -0.25, 1.5);
        let base_out_f64 = DemosaicLmmse
            .plan(&base_f64, BayerPattern::BGGR)?
            .render()?;
        for shift in [-0.37_f64, 12.5_f64] {
            let shifted = MonoImage::from_raw(
                32,
                32,
                base_f64.as_raw().iter().map(|v| *v + shift).collect(),
            )
            .unwrap();
            let out = DemosaicLmmse.plan(&shifted, BayerPattern::BGGR)?.render()?;
            for (a, b) in out.as_raw().iter().zip(base_out_f64.as_raw()) {
                let expected = *b + shift;
                let tol = 1.0e-7 * expected.abs().max(1.0);
                assert!(
                    (*a - expected).abs() <= tol,
                    "f64 shift {shift}: {a} vs {expected}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn horizontal_and_vertical_flip_symmetry_hold() -> mischief::Result<()> {
        let width = 32_u32;
        let height = 32_u32;
        let base: MonoImage<f64> = seeded_mosaic(width, height, -0.5, 2.0);
        let mut h_samples = Vec::with_capacity((width * height) as usize);
        let mut v_samples = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in (0..width).rev() {
                h_samples.push(base.get_pixel(x, y)[0]);
            }
        }
        for y in (0..height).rev() {
            for x in 0..width {
                v_samples.push(base.get_pixel(x, y)[0]);
            }
        }
        let h_flip = MonoImage::from_raw(width, height, h_samples).unwrap();
        let v_flip = MonoImage::from_raw(width, height, v_samples).unwrap();

        for (pattern, h_pat, v_pat) in [
            (BayerPattern::RGGB, BayerPattern::GRBG, BayerPattern::GBRG),
            (BayerPattern::GRBG, BayerPattern::RGGB, BayerPattern::BGGR),
            (BayerPattern::BGGR, BayerPattern::GBRG, BayerPattern::GRBG),
            (BayerPattern::GBRG, BayerPattern::BGGR, BayerPattern::RGGB),
        ] {
            let out = DemosaicLmmse.plan(&base, pattern)?.render()?;
            let out_h = DemosaicLmmse.plan(&h_flip, h_pat)?.render()?;
            let out_v = DemosaicLmmse.plan(&v_flip, v_pat)?.render()?;
            for y in 0..height {
                for x in 0..width {
                    let a = out.get_pixel(x, y).0;
                    let bh = out_h.get_pixel(width - 1 - x, y).0;
                    let bv = out_v.get_pixel(x, height - 1 - y).0;
                    for c in 0..3 {
                        assert!(
                            (a[c] - bh[c]).abs() < 1.0e-11,
                            "h-flip {pattern} ({x},{y}) ch {c}"
                        );
                        assert!(
                            (a[c] - bv[c]).abs() < 1.0e-11,
                            "v-flip {pattern} ({x},{y}) ch {c}"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn tile_size_options_and_tiny_images_are_handled() -> mischief::Result<()> {
        let image: MonoImage<f32> = seeded_mosaic(180, 180, -0.25, 2.0);
        let default_out = DemosaicLmmse.plan(&image, BayerPattern::RGGB)?.render()?;
        for tile_size in [64_usize, 200] {
            let out = DemosaicLmmse
                .plan_with_options(
                    &image,
                    BayerPattern::RGGB,
                    LmmseOptions {
                        mode: LmmseMode::Median,
                        tile_size,
                    },
                )?
                .render()?;
            assert_eq!(
                out, default_out,
                "tile_size={tile_size} differed from default"
            );
        }

        for bad in [20_usize, 29, 137] {
            assert!(matches!(
                DemosaicLmmse.plan_with_options(
                    &image,
                    BayerPattern::RGGB,
                    LmmseOptions {
                        mode: LmmseMode::Median,
                        tile_size: bad,
                    },
                ),
                Err(DemosaicError::InvalidInput(_))
            ));
        }

        let tiny = MonoImage::from_raw(1, 2, vec![0.5_f32; 2]).unwrap();
        assert!(matches!(
            DemosaicLmmse.plan(&tiny, BayerPattern::RGGB),
            Err(DemosaicError::InvalidInput(_))
        ));

        let small = MonoImage::from_raw(4, 4, (0..16).map(|i| i as f64 / 15.0).collect()).unwrap();
        assert_eq!(
            DemosaicLmmse
                .plan(&small, BayerPattern::RGGB)?
                .render()?
                .dimensions(),
            (4, 4)
        );
        Ok(())
    }

    #[test]
    fn lmmse_modes_select_median_and_refinement_passes() -> mischief::Result<()> {
        let image: MonoImage<f64> = seeded_mosaic(64, 64, 0.0, 1.0);
        let run = |mode| -> mischief::Result<_> {
            Ok(DemosaicLmmse
                .plan_with_options(
                    &image,
                    BayerPattern::GBRG,
                    LmmseOptions {
                        mode,
                        tile_size: LmmseOptions::DEFAULT_TILE_SIZE,
                    },
                )?
                .render()?)
        };

        let legacy = DemosaicLmmse.plan(&image, BayerPattern::GBRG)?.render()?;
        let basic = run(LmmseMode::Basic)?;
        let median = run(LmmseMode::Median)?;
        let three_medians = run(LmmseMode::ThreeMedians)?;
        let refined = run(LmmseMode::Refine(NonZeroU8::new(1).unwrap()))?;

        assert_eq!(median, legacy);
        assert_ne!(median, basic);
        assert_ne!(median, three_medians);
        assert_ne!(three_medians, refined);
        Ok(())
    }

    #[test]
    fn measured_bayer_samples_are_preserved() -> mischief::Result<()> {
        let image: MonoImage<f64> = seeded_mosaic(32, 32, -0.5, 2.0);
        for pattern in BayerPattern::ALL {
            let output = DemosaicLmmse.plan(&image, pattern)?.render()?;
            for y in 0..image.height() {
                for x in 0..image.width() {
                    let c = channel(pattern, x, y);
                    assert_eq!(
                        output.get_pixel(x, y)[c],
                        image.get_pixel(x, y)[0],
                        "{pattern} at ({x},{y})"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    #[allow(
        clippy::suboptimal_flops,
        reason = "synthetic ramp uses explicit linear form"
    )]
    fn tile_boundaries_do_not_introduce_large_steps() -> mischief::Result<()> {
        let width = 260_u32;
        let height = 260_u32;
        let pattern = BayerPattern::GBRG;
        let samples = (0..height)
            .flat_map(|y| {
                (0..width).map(move |x| {
                    let base = match channel(pattern, x, y) {
                        0 => 12_000.0,
                        1 => 20_000.0,
                        _ => 28_000.0,
                    };
                    (base + 24.0 * (x + y) as f32) / f32::from(u16::MAX)
                })
            })
            .collect();
        let image = MonoImage::from_raw(width, height, samples).unwrap();
        let output = DemosaicLmmse.plan(&image, pattern)?.render()?;
        let code =
            |x: u32, y: u32, c: usize| (output.get_pixel(x, y)[c] * f32::from(u16::MAX)).round();

        for boundary in [108, 216] {
            for y in 16..244 {
                for c in 0..3 {
                    let seam = (code(boundary, y, c) - code(boundary - 1, y, c)).abs();
                    let before = (code(boundary - 1, y, c) - code(boundary - 2, y, c)).abs();
                    let after = (code(boundary + 1, y, c) - code(boundary, y, c)).abs();
                    assert!(
                        seam <= before.max(after) + 2.0,
                        "horizontal seam at ({boundary}, {y}, c{c}): {seam} vs {before}/{after}"
                    );
                }
            }
            for x in 16..244 {
                for c in 0..3 {
                    let seam = (code(x, boundary, c) - code(x, boundary - 1, c)).abs();
                    let before = (code(x, boundary - 1, c) - code(x, boundary - 2, c)).abs();
                    let after = (code(x, boundary + 1, c) - code(x, boundary, c)).abs();
                    assert!(
                        seam <= before.max(after) + 2.0,
                        "vertical seam at ({x}, {boundary}, c{c}): {seam} vs {before}/{after}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn median9_network_matches_sort_across_permutations_and_ties() {
        for seed in 0_u32..500 {
            let mut h = seed.wrapping_mul(0x9e37_79b9);
            let arr: [f32; 9] = std::array::from_fn(|_| {
                h = h.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((h >> 24) % 7) as f32 - 3.0
            });
            let mut sorted = arr;
            sorted.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(median9(&arr), sorted[4], "seed={seed} arr={arr:?}");
        }
    }
}
