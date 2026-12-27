//! Aliasing minimization and zipper elimination (AMaZE) Bayer demosaicing.
//!
//! Tiled directional green and color-difference reconstruction in sensor-linear
//! space, adapted for signed, unclamped, scale-equivariant 2x2 RGB Bayer
//! mosaics.

use generic_num::num;
use rayon::prelude::*;

use super::AmazeOptions;
use super::buffer::channel;
use super::numerics::normalization_scale_checked;
use super::protocol::{IDemosaicPlan, TileTarget, split_tile_targets, validate_rgb_dst_len};
use crate::error::DemosaicError;
use crate::{BayerChannel, BayerPattern, MonoImage, RawFloat};

const BORDER: usize = 16;
const MIN_TILE_SIZE: usize = 2 * BORDER + 4;

const EPS: f64 = 1.0e-12;
const EPS_SQUARED: f64 = 1.0e-24;
const ADAPTIVE_RATIO_MIN: f64 = 0.5;
const ADAPTIVE_RATIO_MAX: f64 = 2.0;
const CHROMA_TAP_CENTER: f64 = 1.325;
const CHROMA_TAP_FAR: f64 = 0.175;
const CHROMA_TAP_SIDE: f64 = 0.075;

const GAUSS_ODD: [f64; 4] = [0.1604755392, 0.1329807601, 0.0469952898, 0.0298925995];
const GAUSS_GRADIENT: [f64; 6] = [
    0.0876496215,
    0.0786557121,
    0.0705832265,
    0.0633391502,
    0.0568385704,
    0.0457706875,
];
const GAUSS_QUINCUNX: [f64; 4] = [0.17, 0.114, 0.046, 0.022];

pub struct AmazePlan<'a, T: RawFloat> {
    image: &'a MonoImage<T>,
    pattern: BayerPattern,
    options: AmazeOptions,
}

impl<T> IDemosaicPlan<T> for AmazePlan<'_, T>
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
        run(
            self.image.as_raw(),
            width,
            height,
            self.pattern,
            self.options.tile_size,
            dst,
            |row_buf, row_len, out| {
                let _ = (row_buf, row_len);
                post(out);
            },
            |row| Some(row),
        )
    }

    fn render_into_mapped<Out: Send>(
        self,
        dst: &mut [Out],
        write_segment: impl Fn(&mut [T], &mut [Out]) + Sync,
    ) -> Result<(), DemosaicError> {
        let width = self.image.width() as usize;
        let height = self.image.height() as usize;
        validate_rgb_dst_len(self.image.width(), self.image.height(), dst.len())?;
        run(
            self.image.as_raw(),
            width,
            height,
            self.pattern,
            self.options.tile_size,
            dst,
            |row_buf, row_len, out| write_segment(&mut row_buf[..row_len], out),
            |_| None,
        )
    }
}

/// AMaZE Bayer demosaicer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DemosaicAmaze;

impl DemosaicAmaze {
    /// Builds an AMaZE demosaic plan with default [`AmazeOptions`].
    #[cfg(test)]
    pub fn plan<'a, T>(
        &self,
        image: &'a MonoImage<T>,
        pattern: BayerPattern,
    ) -> Result<AmazePlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        self.plan_with_options(image, pattern, AmazeOptions::DEFAULT)
    }

    /// Builds an AMaZE demosaic plan with explicit [`AmazeOptions`] and
    /// validates inputs.
    pub fn plan_with_options<'a, T>(
        &self,
        image: &'a MonoImage<T>,
        pattern: BayerPattern,
        options: AmazeOptions,
    ) -> Result<AmazePlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        let width = image.width() as usize;
        let height = image.height() as usize;
        if width < 2 || height < 2 {
            return Err(DemosaicError::InvalidInput(
                "AMaZE requires an image at least 2x2".into(),
            ));
        }
        if options.tile_size < MIN_TILE_SIZE || !options.tile_size.is_multiple_of(2) {
            return Err(DemosaicError::InvalidInput(
                format!(
                    "AMaZE tile_size must be even and at least {MIN_TILE_SIZE}, got {}",
                    options.tile_size
                )
                .into(),
            ));
        }

        Ok(AmazePlan {
            image,
            pattern,
            options,
        })
    }
}

struct Workspace<T: RawFloat> {
    tile_stride: usize,
    eps: T,
    eps_squared: T,
    cfa: Vec<T>,
    green: Vec<T>,
    red_blue_interpolated: Vec<T>,
    vertical_difference: Vec<T>,
    horizontal_difference: Vec<T>,
    vertical_alternative: Vec<T>,
    horizontal_alternative: Vec<T>,
    vertical_green_delta: Vec<T>,
    horizontal_green_delta: Vec<T>,
    gradient_squared_sum: Vec<T>,
    difference_squared: Vec<T>,
    vertical_weights: Vec<T>,
    horizontal_weights: Vec<T>,
    horizontal_vertical_weight: Vec<T>,
    green_minus_red: Vec<T>,
    green_minus_blue: Vec<T>,
    diagonal_plus_variance: Vec<T>,
    diagonal_minus_variance: Vec<T>,
    plus_gradient: Vec<T>,
    minus_gradient: Vec<T>,
    red_blue_plus: Vec<T>,
    red_blue_minus: Vec<T>,
    plus_minus_weight: Vec<T>,
    nyquist_test: Vec<T>,
    weight_scratch: Vec<T>,
    green_curvature: Vec<[T; 2]>,
    nyquist: Vec<u8>,
    nyquist_refined: Vec<u8>,
    rx: Vec<usize>,
}

impl<T: RawFloat> Default for Workspace<T> {
    fn default() -> Self {
        Self {
            tile_stride: 0,
            eps: num!(EPS),
            eps_squared: num!(EPS_SQUARED),
            cfa: Vec::new(),
            green: Vec::new(),
            red_blue_interpolated: Vec::new(),
            vertical_difference: Vec::new(),
            horizontal_difference: Vec::new(),
            vertical_alternative: Vec::new(),
            horizontal_alternative: Vec::new(),
            vertical_green_delta: Vec::new(),
            horizontal_green_delta: Vec::new(),
            gradient_squared_sum: Vec::new(),
            difference_squared: Vec::new(),
            vertical_weights: Vec::new(),
            horizontal_weights: Vec::new(),
            horizontal_vertical_weight: Vec::new(),
            green_minus_red: Vec::new(),
            green_minus_blue: Vec::new(),
            diagonal_plus_variance: Vec::new(),
            diagonal_minus_variance: Vec::new(),
            plus_gradient: Vec::new(),
            minus_gradient: Vec::new(),
            red_blue_plus: Vec::new(),
            red_blue_minus: Vec::new(),
            plus_minus_weight: Vec::new(),
            nyquist_test: Vec::new(),
            weight_scratch: Vec::new(),
            green_curvature: Vec::new(),
            nyquist: Vec::new(),
            nyquist_refined: Vec::new(),
            rx: Vec::new(),
        }
    }
}

impl<T: RawFloat> Workspace<T> {
    fn prepare(&mut self, tile_height: usize, tile_width: usize) {
        self.tile_stride = tile_width;
        let len = tile_height * tile_width;
        let zero = num!(0.0);
        ensure_len(&mut self.cfa, len, zero);
        reset_vec(&mut self.green, len, zero);
        reset_vec(&mut self.red_blue_interpolated, len, zero);
        ensure_len(&mut self.vertical_difference, len, zero);
        ensure_len(&mut self.horizontal_difference, len, zero);
        ensure_len(&mut self.vertical_alternative, len, zero);
        ensure_len(&mut self.horizontal_alternative, len, zero);
        ensure_len(&mut self.vertical_green_delta, len, zero);
        ensure_len(&mut self.horizontal_green_delta, len, zero);
        ensure_len(&mut self.gradient_squared_sum, len, zero);
        reset_vec(&mut self.difference_squared, len, zero);
        ensure_len(&mut self.vertical_weights, len, zero);
        ensure_len(&mut self.horizontal_weights, len, zero);
        reset_vec(&mut self.horizontal_vertical_weight, len, zero);
        reset_vec(&mut self.green_minus_red, len, zero);
        reset_vec(&mut self.green_minus_blue, len, zero);
        reset_vec(&mut self.diagonal_plus_variance, len, zero);
        reset_vec(&mut self.diagonal_minus_variance, len, zero);
        reset_vec(&mut self.plus_gradient, len, zero);
        reset_vec(&mut self.minus_gradient, len, zero);
        reset_vec(&mut self.red_blue_plus, len, zero);
        reset_vec(&mut self.red_blue_minus, len, zero);
        reset_vec(&mut self.plus_minus_weight, len, zero);
        ensure_len(&mut self.nyquist_test, len, zero);
        ensure_len(&mut self.weight_scratch, len, zero);
        reset_vec(&mut self.green_curvature, len, [zero; 2]);
        reset_vec(&mut self.nyquist, len, 0_u8);
        reset_vec(&mut self.nyquist_refined, len, 0_u8);
        ensure_len(&mut self.rx, tile_width, 0_usize);
    }
}

fn ensure_len<V: Copy>(buf: &mut Vec<V>, len: usize, value: V) {
    if buf.len() < len {
        buf.resize(len, value);
    }
}

fn reset_vec<V>(buf: &mut Vec<V>, len: usize, value: V)
where
    V: Copy,
{
    if buf.len() < len {
        buf.resize(len, value);
    }
    buf[..len].fill(value);
}

fn run<T, Out: Send>(
    input: &[T],
    width: usize,
    height: usize,
    pattern: BayerPattern,
    tile_size: usize,
    dst: &mut [Out],
    emit_row: impl Fn(&mut [T], usize, &mut [Out]) + Sync,
    direct_row: impl Fn(&mut [Out]) -> Option<&mut [T]> + Sync,
) -> Result<(), DemosaicError>
where
    T: RawFloat + Send + Sync,
{
    let scale = normalization_scale_checked(input)?;
    let core_step = tile_size - 2 * BORDER;
    let row_ranges: Vec<(usize, usize)> = (0..height)
        .step_by(core_step)
        .map(|y| (y, (y + core_step).min(height)))
        .collect();
    let col_ranges: Vec<(usize, usize)> = (0..width)
        .step_by(core_step)
        .map(|x| (x, (x + core_step).min(width)))
        .collect();
    let targets = split_tile_targets(dst, width, &row_ranges, &col_ranges);

    targets.into_par_iter().for_each_init(
        || (Workspace::default(), Vec::new()),
        |(workspace, row_buf), target| {
            process_tile(
                input,
                width,
                height,
                pattern,
                target,
                core_step,
                scale,
                workspace,
                row_buf,
                &emit_row,
                &direct_row,
            );
        },
    );

    Ok(())
}

#[cfg(test)]
fn tile_origins(width: usize, height: usize, core_step: usize) -> Vec<(usize, usize)> {
    let mut origins = Vec::new();
    for row_start in (0..height).step_by(core_step) {
        for col_start in (0..width).step_by(core_step) {
            origins.push((row_start, col_start));
        }
    }
    origins
}

/// Reflects `idx` into `0..len` while preserving `idx.rem_euclid(2)` parity.
///
/// Every reflection step shifts `idx` by an even integer, keeping CFA phases
/// intact across image boundaries for any `len >= 2`.
const fn reflect_index(mut idx: isize, len: usize) -> usize {
    let limit = len as isize - 1;
    while idx < 0 || idx > limit {
        if idx < 0 {
            idx = -idx;
        }
        if idx > limit {
            idx = 2 * limit - idx;
        }
    }
    idx as usize
}

#[allow(clippy::too_many_arguments)]
fn process_tile<T, Out>(
    input: &[T],
    width: usize,
    height: usize,
    pattern: BayerPattern,
    mut target: TileTarget<'_, Out>,
    _core_step: usize,
    scale: T,
    workspace: &mut Workspace<T>,
    row_buf: &mut Vec<T>,
    emit_row: &impl Fn(&mut [T], usize, &mut [Out]),
    direct_row: &impl Fn(&mut [Out]) -> Option<&mut [T]>,
) where
    T: RawFloat,
{
    let row_start = target.row_start;
    let col_start = target.col_start;
    let core_h = target.rows.len();
    let core_w = target.col_end - col_start;

    let tile_height = (core_h + 2 * BORDER + (core_h & 1)).max(MIN_TILE_SIZE);
    let tile_width = (core_w + 2 * BORDER + (core_w & 1)).max(MIN_TILE_SIZE);
    workspace.prepare(tile_height, tile_width);

    let ts = workspace.tile_stride;
    let inv_scale = num!(1.0) / scale;
    for (tc, rx_slot) in workspace.rx.iter_mut().enumerate().take(tile_width) {
        let gx = col_start as isize + tc as isize - BORDER as isize;
        *rx_slot = reflect_index(gx, width);
    }
    let mut all_zero = true;
    for tr in 0..tile_height {
        let gy = row_start as isize + tr as isize - BORDER as isize;
        let sy = reflect_index(gy, height);
        let row_in = &input[sy * width..];
        let row_cfa = &mut workspace.cfa[tr * ts..tr * ts + tile_width];
        for (dst_s, &sx) in row_cfa.iter_mut().zip(&workspace.rx[..tile_width]) {
            let sample = row_in[sx];
            if sample != num!(0.0) {
                all_zero = false;
            }
            *dst_s = sample * inv_scale;
        }
    }

    let row_len = core_w * 3;
    if row_buf.len() < row_len {
        row_buf.resize(row_len, num!(0.0));
    }
    if all_zero {
        for dst_row in target.rows.iter_mut() {
            if let Some(out_t) = direct_row(dst_row) {
                out_t.fill(num!(0.0));
                emit_row(row_buf, row_len, dst_row);
            } else {
                row_buf[..row_len].fill(num!(0.0));
                emit_row(row_buf, row_len, dst_row);
            }
        }
        return;
    }

    calculate_gradients(workspace, tile_height, tile_width);
    interpolate_differences(workspace, tile_height, tile_width, pattern);
    select_color_differences(workspace, tile_height, tile_width, pattern);
    calculate_horizontal_vertical_weights(workspace, tile_height, tile_width, pattern);
    let nyquist_region = detect_nyquist_texture(workspace, tile_height, tile_width, pattern);
    if let Some(region) = nyquist_region {
        refine_nyquist_texture(workspace, region, pattern);
    }
    interpolate_green_at_red_blue(workspace, tile_height, tile_width, pattern);
    if let Some(region) = nyquist_region {
        refine_nyquist_green(workspace, region, pattern);
    }
    prepare_diagonal_interpolation(workspace, tile_height, tile_width, pattern);
    interpolate_diagonal_red_blue(workspace, tile_height, tile_width, pattern);
    refine_green_from_red_blue(workspace, tile_height, tile_width, pattern);
    split_green_differences(workspace, pattern, tile_height, tile_width);
    interpolate_chroma(workspace, tile_height, tile_width, pattern);

    for (ly, dst_row) in target.rows.iter_mut().enumerate() {
        let global_y = row_start + ly;
        let input_row = &input[global_y * width + col_start..global_y * width + col_start + core_w];
        if let Some(out_t) = direct_row(dst_row) {
            write_tile_rgb_row(
                out_t, workspace, ly, core_w, global_y, col_start, input_row, pattern, scale,
            );
            emit_row(row_buf, row_len, dst_row);
        } else {
            write_tile_rgb_row(
                &mut row_buf[..row_len],
                workspace,
                ly,
                core_w,
                global_y,
                col_start,
                input_row,
                pattern,
                scale,
            );
            emit_row(row_buf, row_len, dst_row);
        }
    }
}

fn calculate_gradients<T>(workspace: &mut Workspace<T>, tile_height: usize, tile_width: usize)
where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    if let (Some(cfa), Some(hw), Some(vw), Some(gss)) = (
        crate::simd::try_cast_slice::<T, f32>(&workspace.cfa),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.horizontal_weights),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.vertical_weights),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.gradient_squared_sum),
    ) {
        amaze_simd::calculate_gradients_f32(cfa, hw, vw, gss, ts, tile_height, tile_width);
        return;
    }
    for rr in 1..tile_height - 1 {
        for cc in 1..tile_width - 1 {
            let index = rr * ts + cc;
            let delh = (workspace.cfa[index + 1] - workspace.cfa[index - 1]).abs();
            let delv = (workspace.cfa[index + ts] - workspace.cfa[index - ts]).abs();
            workspace.horizontal_weights[index] = workspace.eps + delh;
            workspace.vertical_weights[index] = workspace.eps + delv;
            workspace.gradient_squared_sum[index] = square(delh) + square(delv);
        }
    }
}

fn interpolate_differences<T>(
    workspace: &mut Workspace<T>,
    tile_height: usize,
    tile_width: usize,
    pattern: BayerPattern,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    if let (
        Some(cfa),
        Some(hw),
        Some(vw),
        Some(vd),
        Some(hd),
        Some(va),
        Some(ha),
        Some(vgd),
        Some(hgd),
    ) = (
        crate::simd::try_cast_slice::<T, f32>(&workspace.cfa),
        crate::simd::try_cast_slice::<T, f32>(&workspace.horizontal_weights),
        crate::simd::try_cast_slice::<T, f32>(&workspace.vertical_weights),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.vertical_difference),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.horizontal_difference),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.vertical_alternative),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.horizontal_alternative),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.vertical_green_delta),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.horizontal_green_delta),
    ) {
        amaze_simd::interpolate_differences_f32(
            cfa,
            hw,
            vw,
            vd,
            hd,
            va,
            ha,
            vgd,
            hgd,
            ts,
            tile_height,
            tile_width,
            pattern,
        );
        return;
    }
    for rr in 3..tile_height - 3 {
        for cc in 3..tile_width - 3 {
            let index = rr * ts + cc;
            let center = workspace.cfa[index];
            let up = workspace.cfa[index - ts];
            let down = workspace.cfa[index + ts];
            let left = workspace.cfa[index - 1];
            let right = workspace.cfa[index + 1];

            let ratio_up = color_ratio(
                center,
                up,
                workspace.vertical_weights[index - 2 * ts],
                workspace.cfa[index - 2 * ts],
                workspace.vertical_weights[index],
                workspace.eps,
            );
            let ratio_down = color_ratio(
                center,
                down,
                workspace.vertical_weights[index + 2 * ts],
                workspace.cfa[index + 2 * ts],
                workspace.vertical_weights[index],
                workspace.eps,
            );
            let ratio_left = color_ratio(
                center,
                left,
                workspace.horizontal_weights[index - 2],
                workspace.cfa[index - 2],
                workspace.horizontal_weights[index],
                workspace.eps,
            );
            let ratio_right = color_ratio(
                center,
                right,
                workspace.horizontal_weights[index + 2],
                workspace.cfa[index + 2],
                workspace.horizontal_weights[index],
                workspace.eps,
            );

            let up_ha = up + half(center - workspace.cfa[index - 2 * ts]);
            let down_ha = down + half(center - workspace.cfa[index + 2 * ts]);
            let left_ha = left + half(center - workspace.cfa[index - 2]);
            let right_ha = right + half(center - workspace.cfa[index + 2]);

            let up_adaptive = adaptive_green(center, ratio_up, up_ha);
            let down_adaptive = adaptive_green(center, ratio_down, down_ha);
            let left_adaptive = adaptive_green(center, ratio_left, left_ha);
            let right_adaptive = adaptive_green(center, ratio_right, right_ha);

            let horizontal_weight = directional_weight(
                workspace.horizontal_weights[index - 1],
                workspace.horizontal_weights[index + 1],
            );
            let vertical_weight = directional_weight(
                workspace.vertical_weights[index - ts],
                workspace.vertical_weights[index + ts],
            );
            let vertical_ha = interpolate(vertical_weight, down_ha, up_ha);
            let horizontal_ha = interpolate(horizontal_weight, right_ha, left_ha);
            let vertical_adaptive = interpolate(vertical_weight, down_adaptive, up_adaptive);
            let horizontal_adaptive = interpolate(horizontal_weight, right_adaptive, left_adaptive);

            if is_green(pattern, cc, rr) {
                workspace.vertical_difference[index] = center - vertical_adaptive;
                workspace.horizontal_difference[index] = center - horizontal_adaptive;
                workspace.vertical_alternative[index] = center - vertical_ha;
                workspace.horizontal_alternative[index] = center - horizontal_ha;
            } else {
                workspace.vertical_difference[index] = vertical_adaptive - center;
                workspace.horizontal_difference[index] = horizontal_adaptive - center;
                workspace.vertical_alternative[index] = vertical_ha - center;
                workspace.horizontal_alternative[index] = horizontal_ha - center;
            }

            workspace.vertical_green_delta[index] =
                square(up_ha - down_ha).min(square(up_adaptive - down_adaptive));
            workspace.horizontal_green_delta[index] =
                square(left_ha - right_ha).min(square(left_adaptive - right_adaptive));
        }
    }
}

fn select_color_differences<T>(
    workspace: &mut Workspace<T>,
    tile_height: usize,
    tile_width: usize,
    pattern: BayerPattern,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    let len = tile_height * tile_width;

    if let (Some(hd), Some(ha), Some(ws)) = (
        crate::simd::try_cast_slice::<T, f32>(&workspace.horizontal_difference),
        crate::simd::try_cast_slice::<T, f32>(&workspace.horizontal_alternative),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.weight_scratch),
    ) {
        amaze_simd::select_h_diff_f32(hd, ha, ws, ts, tile_height, tile_width, len);
    } else {
        workspace.weight_scratch[..len].copy_from_slice(&workspace.horizontal_difference[..len]);
        for rr in 5..tile_height - 5 {
            for cc in 5..tile_width - 5 {
                let index = rr * ts + cc;
                let horizontal_variance = three_tap_variance(
                    workspace.horizontal_difference[index - 2],
                    workspace.horizontal_difference[index],
                    workspace.horizontal_difference[index + 2],
                );
                let horizontal_alternative_variance = three_tap_variance(
                    workspace.horizontal_alternative[index - 2],
                    workspace.horizontal_alternative[index],
                    workspace.horizontal_alternative[index + 2],
                );
                if horizontal_alternative_variance < horizontal_variance {
                    workspace.weight_scratch[index] = workspace.horizontal_alternative[index];
                }
            }
        }
    }
    std::mem::swap(
        &mut workspace.horizontal_difference,
        &mut workspace.weight_scratch,
    );

    if let (Some(vd), Some(va), Some(ws)) = (
        crate::simd::try_cast_slice::<T, f32>(&workspace.vertical_difference),
        crate::simd::try_cast_slice::<T, f32>(&workspace.vertical_alternative),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.weight_scratch),
    ) {
        amaze_simd::select_v_diff_f32(vd, va, ws, ts, tile_height, tile_width, len);
    } else {
        workspace.weight_scratch[..len].copy_from_slice(&workspace.vertical_difference[..len]);
        for rr in 5..tile_height - 5 {
            for cc in 5..tile_width - 5 {
                let index = rr * ts + cc;
                let vertical_variance = three_tap_variance(
                    workspace.vertical_difference[index - 2 * ts],
                    workspace.vertical_difference[index],
                    workspace.vertical_difference[index + 2 * ts],
                );
                let vertical_alternative_variance = three_tap_variance(
                    workspace.vertical_alternative[index - 2 * ts],
                    workspace.vertical_alternative[index],
                    workspace.vertical_alternative[index + 2 * ts],
                );
                if vertical_alternative_variance < vertical_variance {
                    workspace.weight_scratch[index] = workspace.vertical_alternative[index];
                }
            }
        }
    }
    std::mem::swap(
        &mut workspace.vertical_difference,
        &mut workspace.weight_scratch,
    );

    for rr in 4..tile_height - 4 {
        for cc in 4..tile_width - 4 {
            let index = rr * ts + cc;
            if !is_green(pattern, cc, rr) {
                workspace.difference_squared[index] = square(
                    workspace.vertical_difference[index] - workspace.horizontal_difference[index],
                );
            }
        }
    }
}

fn three_tap_variance<T>(prev: T, curr: T, next: T) -> T
where
    T: RawFloat,
{
    num!(3.0) * (square(prev) + square(curr) + square(next)) - square(prev + curr + next)
}

/// Sign-safe directional color ratio without zero-crossing poles.
///
/// Returns `0.0` outside same-sign regimes so `adaptive_green` falls back
/// to the Hamilton-Adams additive estimate.
fn color_ratio<T>(
    center: T,
    neighbor: T,
    neighbor_weight: T,
    two_away: T,
    center_weight: T,
    eps: T,
) -> T
where
    T: RawFloat,
{
    let same_endpoint_sign = (center > num!(0.0) && two_away > num!(0.0))
        || (center < num!(0.0) && two_away < num!(0.0));
    if !same_endpoint_sign {
        return num!(0.0);
    }
    let denom = neighbor_weight * center + center_weight * two_away;
    if denom.abs() <= eps || (denom * neighbor) <= num!(0.0) {
        return num!(0.0);
    }
    neighbor * (neighbor_weight + center_weight) / denom
}

fn diagonal_ratio<T>(neighbor: T, center: T, two_away: T, eps: T) -> T
where
    T: RawFloat,
{
    let same_endpoint_sign = (center > num!(0.0) && two_away > num!(0.0))
        || (center < num!(0.0) && two_away < num!(0.0));
    if !same_endpoint_sign {
        return num!(0.0);
    }
    let denom = center + two_away;
    if denom.abs() <= eps || (denom * neighbor) <= num!(0.0) {
        return num!(0.0);
    }
    mul_exponent(neighbor) / denom
}

#[inline(always)]
fn interpolate<T>(weight: T, first: T, second: T) -> T
where
    T: RawFloat,
{
    weight * (first - second) + second
}

#[inline(always)]
fn half<T>(value: T) -> T
where
    T: RawFloat,
{
    value * num!(0.5)
}

#[inline(always)]
fn div_exponent<T>(value: T, exponent: i32) -> T
where
    T: RawFloat,
{
    let factor = 0.5_f64.powi(exponent);
    value * num!(factor)
}

#[inline(always)]
fn mul_exponent<T>(value: T) -> T
where
    T: RawFloat,
{
    value * num!(2.0)
}

#[inline(always)]
fn ulim<T>(value: T, left: T, right: T) -> T
where
    T: RawFloat,
{
    let min = left.min(right);
    let max = left.max(right);
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

#[inline(always)]
fn square<T>(value: T) -> T
where
    T: RawFloat,
{
    value * value
}

const fn is_green(pattern: BayerPattern, col: usize, row: usize) -> bool {
    matches!(
        pattern.channel_at(col as u32, row as u32),
        BayerChannel::GRedRow | BayerChannel::GBlueRow
    )
}

#[derive(Clone, Copy)]
struct NyquistRegion {
    row_start: usize,
    row_end: usize,
    col_start: usize,
    col_end: usize,
}

fn calculate_horizontal_vertical_weights<T>(
    workspace: &mut Workspace<T>,
    tile_height: usize,
    tile_width: usize,
    pattern: BayerPattern,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    if let (Some(vd), Some(hd), Some(vw), Some(hw), Some(vgd), Some(hgd), Some(hvw)) = (
        crate::simd::try_cast_slice::<T, f32>(&workspace.vertical_difference),
        crate::simd::try_cast_slice::<T, f32>(&workspace.horizontal_difference),
        crate::simd::try_cast_slice::<T, f32>(&workspace.vertical_weights),
        crate::simd::try_cast_slice::<T, f32>(&workspace.horizontal_weights),
        crate::simd::try_cast_slice::<T, f32>(&workspace.vertical_green_delta),
        crate::simd::try_cast_slice::<T, f32>(&workspace.horizontal_green_delta),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.horizontal_vertical_weight),
    ) {
        amaze_simd::calc_hv_weights_f32(
            vd,
            hd,
            vw,
            hw,
            vgd,
            hgd,
            hvw,
            ts,
            tile_height,
            tile_width,
            pattern,
        );
        return;
    }
    for rr in 6..tile_height - 6 {
        let start = 6 + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..tile_width - 6).step_by(2) {
            let index = rr * ts + cc;
            let up_average = div_exponent(
                workspace.vertical_difference[index]
                    + workspace.vertical_difference[index - ts]
                    + workspace.vertical_difference[index - 2 * ts]
                    + workspace.vertical_difference[index - 3 * ts],
                2,
            );
            let down_average = div_exponent(
                workspace.vertical_difference[index]
                    + workspace.vertical_difference[index + ts]
                    + workspace.vertical_difference[index + 2 * ts]
                    + workspace.vertical_difference[index + 3 * ts],
                2,
            );
            let left_average = div_exponent(
                workspace.horizontal_difference[index]
                    + workspace.horizontal_difference[index - 1]
                    + workspace.horizontal_difference[index - 2]
                    + workspace.horizontal_difference[index - 3],
                2,
            );
            let right_average = div_exponent(
                workspace.horizontal_difference[index]
                    + workspace.horizontal_difference[index + 1]
                    + workspace.horizontal_difference[index + 2]
                    + workspace.horizontal_difference[index + 3],
                2,
            );

            let up_variance = square(workspace.vertical_difference[index] - up_average)
                + square(workspace.vertical_difference[index - ts] - up_average)
                + square(workspace.vertical_difference[index - 2 * ts] - up_average)
                + square(workspace.vertical_difference[index - 3 * ts] - up_average);
            let down_variance = square(workspace.vertical_difference[index] - down_average)
                + square(workspace.vertical_difference[index + ts] - down_average)
                + square(workspace.vertical_difference[index + 2 * ts] - down_average)
                + square(workspace.vertical_difference[index + 3 * ts] - down_average);
            let left_variance = square(workspace.horizontal_difference[index] - left_average)
                + square(workspace.horizontal_difference[index - 1] - left_average)
                + square(workspace.horizontal_difference[index - 2] - left_average)
                + square(workspace.horizontal_difference[index - 3] - left_average);
            let right_variance = square(workspace.horizontal_difference[index] - right_average)
                + square(workspace.horizontal_difference[index + 1] - right_average)
                + square(workspace.horizontal_difference[index + 2] - right_average)
                + square(workspace.horizontal_difference[index + 3] - right_average);

            let horizontal_weight = directional_weight(
                workspace.horizontal_weights[index - 1],
                workspace.horizontal_weights[index + 1],
            );
            let vertical_weight = directional_weight(
                workspace.vertical_weights[index - ts],
                workspace.vertical_weights[index + ts],
            );
            let vertical_color_variance = workspace.eps_squared
                + vertical_weight * down_variance
                + (num!(1.0) - vertical_weight) * up_variance;
            let horizontal_color_variance = workspace.eps_squared
                + horizontal_weight * right_variance
                + (num!(1.0) - horizontal_weight) * left_variance;

            let up_fluctuation = workspace.vertical_green_delta[index]
                + workspace.vertical_green_delta[index - ts]
                + workspace.vertical_green_delta[index - 2 * ts];
            let down_fluctuation = workspace.vertical_green_delta[index]
                + workspace.vertical_green_delta[index + ts]
                + workspace.vertical_green_delta[index + 2 * ts];
            let left_fluctuation = workspace.horizontal_green_delta[index]
                + workspace.horizontal_green_delta[index - 1]
                + workspace.horizontal_green_delta[index - 2];
            let right_fluctuation = workspace.horizontal_green_delta[index]
                + workspace.horizontal_green_delta[index + 1]
                + workspace.horizontal_green_delta[index + 2];
            let vertical_fluctuation = workspace.eps_squared
                + vertical_weight * down_fluctuation
                + (num!(1.0) - vertical_weight) * up_fluctuation;
            let horizontal_fluctuation = workspace.eps_squared
                + horizontal_weight * right_fluctuation
                + (num!(1.0) - horizontal_weight) * left_fluctuation;

            let variance_weight =
                horizontal_color_variance / (vertical_color_variance + horizontal_color_variance);
            let fluctuation_weight =
                horizontal_fluctuation / (vertical_fluctuation + horizontal_fluctuation);
            workspace.horizontal_vertical_weight[index] =
                if (num!(0.5) - variance_weight) * (num!(0.5) - fluctuation_weight) > num!(0.0)
                    && (num!(0.5) - fluctuation_weight).abs() < (num!(0.5) - variance_weight).abs()
                {
                    variance_weight
                } else {
                    fluctuation_weight
                };
        }
    }
}

fn detect_nyquist_texture<T>(
    workspace: &mut Workspace<T>,
    tile_height: usize,
    tile_width: usize,
    pattern: BayerPattern,
) -> Option<NyquistRegion>
where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    let m1 = ts + 1;
    let m2 = 2 * ts + 2;
    let p1 = 1_isize - ts as isize;
    let p2 = 2_isize - 2 * ts as isize;
    if let (Some(ds), Some(gss), Some(nt)) = (
        crate::simd::try_cast_slice::<T, f32>(&workspace.difference_squared),
        crate::simd::try_cast_slice::<T, f32>(&workspace.gradient_squared_sum),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut workspace.nyquist_test),
    ) {
        amaze_simd::detect_nyquist_test_f32(ds, gss, nt, ts, tile_height, tile_width);
    } else {
        for rr in 6..tile_height - 6 {
            let start = 6 + (channel(pattern, 2, rr as u32) & 1);
            for cc in (start..tile_width - 6).step_by(2) {
                let index = rr * ts + cc;
                let index_p1 = offset(index, p1);
                let index_p2 = offset(index, p2);
                let index_m1 = offset(index, -p1);
                let index_m2 = offset(index, -p2);
                workspace.nyquist_test[index] = num!(GAUSS_ODD[0])
                    * workspace.difference_squared[index]
                    + num!(GAUSS_ODD[1])
                        * (workspace.difference_squared[index - m1]
                            + workspace.difference_squared[index_p1]
                            + workspace.difference_squared[index_m1]
                            + workspace.difference_squared[index + m1])
                    + num!(GAUSS_ODD[2])
                        * (workspace.difference_squared[index - 2 * ts]
                            + workspace.difference_squared[index - 2]
                            + workspace.difference_squared[index + 2]
                            + workspace.difference_squared[index + 2 * ts])
                    + num!(GAUSS_ODD[3])
                        * (workspace.difference_squared[index - m2]
                            + workspace.difference_squared[index_p2]
                            + workspace.difference_squared[index_m2]
                            + workspace.difference_squared[index + m2])
                    - (num!(GAUSS_GRADIENT[0]) * workspace.gradient_squared_sum[index]
                        + num!(GAUSS_GRADIENT[1])
                            * (workspace.gradient_squared_sum[index - ts]
                                + workspace.gradient_squared_sum[index + 1]
                                + workspace.gradient_squared_sum[index - 1]
                                + workspace.gradient_squared_sum[index + ts])
                        + num!(GAUSS_GRADIENT[2])
                            * (workspace.gradient_squared_sum[index - m1]
                                + workspace.gradient_squared_sum[index_p1]
                                + workspace.gradient_squared_sum[index_m1]
                                + workspace.gradient_squared_sum[index + m1])
                        + num!(GAUSS_GRADIENT[3])
                            * (workspace.gradient_squared_sum[index - 2 * ts]
                                + workspace.gradient_squared_sum[index - 2]
                                + workspace.gradient_squared_sum[index + 2]
                                + workspace.gradient_squared_sum[index + 2 * ts])
                        + num!(GAUSS_GRADIENT[4])
                            * (workspace.gradient_squared_sum[index - 2 * ts - 1]
                                + workspace.gradient_squared_sum[index - 2 * ts + 1]
                                + workspace.gradient_squared_sum[index - ts - 2]
                                + workspace.gradient_squared_sum[index - ts + 2]
                                + workspace.gradient_squared_sum[index + ts - 2]
                                + workspace.gradient_squared_sum[index + ts + 2]
                                + workspace.gradient_squared_sum[index + 2 * ts - 1]
                                + workspace.gradient_squared_sum[index + 2 * ts + 1])
                        + num!(GAUSS_GRADIENT[5])
                            * (workspace.gradient_squared_sum[index - m2]
                                + workspace.gradient_squared_sum[index_p2]
                                + workspace.gradient_squared_sum[index_m2]
                                + workspace.gradient_squared_sum[index + m2]));
            }
        }
    }

    let mut start_row = 0;
    let mut end_row = 0;
    let mut start_col = ts + 1;
    let mut end_col = 0;
    for rr in 6..tile_height - 6 {
        let start = 6 + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..tile_width - 6).step_by(2) {
            let index = rr * ts + cc;
            if workspace.nyquist_test[index] > num!(0.0) {
                workspace.nyquist[index] = 1;
                if start_row == 0 {
                    start_row = rr;
                }
                end_row = rr;
                start_col = start_col.min(cc);
                end_col = end_col.max(cc);
            }
        }
    }

    if start_row == end_row || start_col == end_col {
        return None;
    }
    let row_start = start_row.max(8);
    let col_start = (start_col & !1).max(8);
    let row_end = (end_row + 1).min(tile_height - 8);
    let col_end = (end_col + 1).min(tile_width - 8);
    if row_start >= row_end || col_start >= col_end {
        return None;
    }
    Some(NyquistRegion {
        row_start,
        row_end,
        col_start,
        col_end,
    })
}

fn refine_nyquist_texture<T>(
    workspace: &mut Workspace<T>,
    region: NyquistRegion,
    pattern: BayerPattern,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    let m1 = ts + 1;
    let p1 = 1_isize - ts as isize;
    for rr in region.row_start..region.row_end {
        let start = region.col_start + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..region.col_end).step_by(2) {
            let index = rr * ts + cc;
            let count = workspace.nyquist[index - 2 * ts]
                + workspace.nyquist[index - m1]
                + workspace.nyquist[offset(index, p1)]
                + workspace.nyquist[index - 2]
                + workspace.nyquist[index + 2]
                + workspace.nyquist[offset(index, -p1)]
                + workspace.nyquist[index + m1]
                + workspace.nyquist[index + 2 * ts];
            workspace.nyquist_refined[index] = match count {
                0..=3 => 0,
                5..=u8::MAX => 1,
                _ => workspace.nyquist[index],
            };
        }
    }

    for rr in region.row_start..region.row_end {
        let start = region.col_start + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..region.col_end).step_by(2) {
            let index = rr * ts + cc;
            if workspace.nyquist_refined[index] == 0 {
                continue;
            }
            let mut cfa_sum = num!(0.0);
            let mut horizontal_sum = num!(0.0);
            let mut vertical_sum = num!(0.0);
            let mut horizontal_squared_sum = num!(0.0);
            let mut vertical_squared_sum = num!(0.0);
            let mut area_weight = num!(0.0);
            for dy in (-6_isize..=6).step_by(2) {
                for dx in (-6_isize..=6).step_by(2) {
                    let sample = offset(index, dy * ts as isize + dx);
                    if workspace.nyquist_refined[sample] == 0 {
                        continue;
                    }
                    let value = workspace.cfa[sample];
                    cfa_sum = cfa_sum + value;
                    horizontal_sum =
                        horizontal_sum + workspace.cfa[sample - 1] + workspace.cfa[sample + 1];
                    vertical_sum =
                        vertical_sum + workspace.cfa[sample - ts] + workspace.cfa[sample + ts];
                    horizontal_squared_sum = horizontal_squared_sum
                        + square(value - workspace.cfa[sample - 1])
                        + square(value - workspace.cfa[sample + 1]);
                    vertical_squared_sum = vertical_squared_sum
                        + square(value - workspace.cfa[sample - ts])
                        + square(value - workspace.cfa[sample + ts]);
                    area_weight = area_weight + num!(1.0);
                }
            }
            horizontal_sum = cfa_sum - half(horizontal_sum);
            vertical_sum = cfa_sum - half(vertical_sum);
            area_weight = half(area_weight);
            let horizontal_variance = workspace.eps_squared
                + (area_weight * horizontal_squared_sum - horizontal_sum * horizontal_sum).abs();
            let vertical_variance = workspace.eps_squared
                + (area_weight * vertical_squared_sum - vertical_sum * vertical_sum).abs();
            workspace.horizontal_vertical_weight[index] =
                horizontal_variance / (vertical_variance + horizontal_variance);
        }
    }
}

fn interpolate_green_at_red_blue<T>(
    workspace: &mut Workspace<T>,
    tile_height: usize,
    tile_width: usize,
    pattern: BayerPattern,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    let m1 = ts + 1;
    let p1 = 1_isize - ts as isize;
    let len = tile_height * tile_width;
    workspace.weight_scratch[..len].copy_from_slice(&workspace.horizontal_vertical_weight[..len]);
    for rr in 8..tile_height - 8 {
        let start = 8 + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..tile_width - 8).step_by(2) {
            let index = rr * ts + cc;
            let alternate = div_exponent(
                workspace.horizontal_vertical_weight[index - m1]
                    + workspace.horizontal_vertical_weight[offset(index, p1)]
                    + workspace.horizontal_vertical_weight[offset(index, -p1)]
                    + workspace.horizontal_vertical_weight[index + m1],
                2,
            );
            if (num!(0.5) - workspace.horizontal_vertical_weight[index]).abs()
                < (num!(0.5) - alternate).abs()
            {
                workspace.weight_scratch[index] = alternate;
            }
        }
    }
    std::mem::swap(
        &mut workspace.horizontal_vertical_weight,
        &mut workspace.weight_scratch,
    );

    for rr in 8..tile_height - 8 {
        let start = 8 + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..tile_width - 8).step_by(2) {
            let index = rr * ts + cc;
            workspace.green_minus_red[index] = interpolate(
                workspace.horizontal_vertical_weight[index],
                workspace.vertical_difference[index],
                workspace.horizontal_difference[index],
            );
            workspace.green[index] = workspace.cfa[index] + workspace.green_minus_red[index];
            if workspace.nyquist_refined[index] != 0 {
                workspace.green_curvature[index][0] = square(
                    workspace.green[index]
                        - half(workspace.green[index - 1] + workspace.green[index + 1]),
                );
                workspace.green_curvature[index][1] = square(
                    workspace.green[index]
                        - half(workspace.green[index - ts] + workspace.green[index + ts]),
                );
            } else {
                workspace.green_curvature[index] = [num!(0.0); 2];
            }
        }
    }
}

fn refine_nyquist_green<T>(
    workspace: &mut Workspace<T>,
    region: NyquistRegion,
    pattern: BayerPattern,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride as isize;
    let m1 = ts + 1;
    let m2 = 2 * ts + 2;
    for rr in region.row_start..region.row_end {
        let start = region.col_start + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..region.col_end).step_by(2) {
            let index = rr * ts as usize + cc;
            if workspace.nyquist_refined[index] == 0 {
                continue;
            }
            let mut horizontal_variance = workspace.eps_squared;
            let mut vertical_variance = workspace.eps_squared;
            horizontal_variance =
                horizontal_variance + num!(GAUSS_QUINCUNX[0]) * workspace.green_curvature[index][0];
            vertical_variance =
                vertical_variance + num!(GAUSS_QUINCUNX[0]) * workspace.green_curvature[index][1];
            for delta in [-m1, 1 - ts, ts - 1, m1] {
                let sample = offset(index, delta);
                horizontal_variance = horizontal_variance
                    + num!(GAUSS_QUINCUNX[1]) * workspace.green_curvature[sample][0];
                vertical_variance = vertical_variance
                    + num!(GAUSS_QUINCUNX[1]) * workspace.green_curvature[sample][1];
            }
            for delta in [-2 * ts, -2, 2, 2 * ts] {
                let sample = offset(index, delta);
                horizontal_variance = horizontal_variance
                    + num!(GAUSS_QUINCUNX[2]) * workspace.green_curvature[sample][0];
                vertical_variance = vertical_variance
                    + num!(GAUSS_QUINCUNX[2]) * workspace.green_curvature[sample][1];
            }
            for delta in [-m2, 2 - 2 * ts, 2 * ts - 2, m2] {
                let sample = offset(index, delta);
                horizontal_variance = horizontal_variance
                    + num!(GAUSS_QUINCUNX[3]) * workspace.green_curvature[sample][0];
                vertical_variance = vertical_variance
                    + num!(GAUSS_QUINCUNX[3]) * workspace.green_curvature[sample][1];
            }
            workspace.green_minus_red[index] = (workspace.horizontal_difference[index]
                * vertical_variance
                + workspace.vertical_difference[index] * horizontal_variance)
                / (vertical_variance + horizontal_variance);
            workspace.green[index] = workspace.cfa[index] + workspace.green_minus_red[index];
        }
    }
}

const fn offset(index: usize, delta: isize) -> usize { (index as isize + delta) as usize }

fn prepare_diagonal_interpolation<T>(
    workspace: &mut Workspace<T>,
    tile_height: usize,
    tile_width: usize,
    pattern: BayerPattern,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    let p1 = 1_isize - ts as isize;
    let m1 = ts as isize + 1;
    for rr in 6..tile_height - 6 {
        let green_start = 6 + usize::from(!is_green(pattern, 6, rr));
        for cc in (green_start..tile_width - 6).step_by(2) {
            let index = rr * ts + cc;
            workspace.diagonal_plus_variance[index] =
                square(workspace.cfa[index] - workspace.cfa[offset(index, -p1)])
                    + square(workspace.cfa[index] - workspace.cfa[offset(index, p1)]);
            workspace.diagonal_minus_variance[index] =
                square(workspace.cfa[index] - workspace.cfa[offset(index, -m1)])
                    + square(workspace.cfa[index] - workspace.cfa[offset(index, m1)]);
        }

        let chroma_start = 6 + usize::from(is_green(pattern, 6, rr));
        for cc in (chroma_start..tile_width - 6).step_by(2) {
            let index = rr * ts + cc;
            workspace.plus_gradient[index] =
                (workspace.cfa[offset(index, p1)] - workspace.cfa[offset(index, -p1)]).abs();
            workspace.minus_gradient[index] =
                (workspace.cfa[offset(index, m1)] - workspace.cfa[offset(index, -m1)]).abs();
        }
    }
}

fn interpolate_diagonal_red_blue<T>(
    workspace: &mut Workspace<T>,
    tile_height: usize,
    tile_width: usize,
    pattern: BayerPattern,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    let p1 = 1_isize - ts as isize;
    let p2 = 2_isize - 2 * ts as isize;
    let m1 = ts as isize + 1;
    let m2 = 2 * ts as isize + 2;
    for rr in 8..tile_height - 8 {
        let start = 8 + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..tile_width - 8).step_by(2) {
            let index = rr * ts + cc;
            let center = workspace.cfa[index];
            let ratio_se = diagonal_ratio(
                workspace.cfa[offset(index, m1)],
                center,
                workspace.cfa[offset(index, m2)],
                workspace.eps,
            );
            let ratio_nw = diagonal_ratio(
                workspace.cfa[offset(index, -m1)],
                center,
                workspace.cfa[offset(index, -m2)],
                workspace.eps,
            );
            let ratio_ne = diagonal_ratio(
                workspace.cfa[offset(index, p1)],
                center,
                workspace.cfa[offset(index, p2)],
                workspace.eps,
            );
            let ratio_sw = diagonal_ratio(
                workspace.cfa[offset(index, -p1)],
                center,
                workspace.cfa[offset(index, -p2)],
                workspace.eps,
            );

            let rb_se = adaptive_green(
                center,
                ratio_se,
                workspace.cfa[offset(index, m1)] + half(center - workspace.cfa[offset(index, m2)]),
            );
            let rb_nw = adaptive_green(
                center,
                ratio_nw,
                workspace.cfa[offset(index, -m1)]
                    + half(center - workspace.cfa[offset(index, -m2)]),
            );
            let rb_ne = adaptive_green(
                center,
                ratio_ne,
                workspace.cfa[offset(index, p1)] + half(center - workspace.cfa[offset(index, p2)]),
            );
            let rb_sw = adaptive_green(
                center,
                ratio_sw,
                workspace.cfa[offset(index, -p1)]
                    + half(center - workspace.cfa[offset(index, -p2)]),
            );

            let weight_se = workspace.eps
                + workspace.minus_gradient[index]
                + workspace.minus_gradient[offset(index, m1)]
                + workspace.minus_gradient[offset(index, m2)];
            let weight_nw = workspace.eps
                + workspace.minus_gradient[index]
                + workspace.minus_gradient[offset(index, -m1)]
                + workspace.minus_gradient[offset(index, -m2)];
            let weight_ne = workspace.eps
                + workspace.plus_gradient[index]
                + workspace.plus_gradient[offset(index, p1)]
                + workspace.plus_gradient[offset(index, p2)];
            let weight_sw = workspace.eps
                + workspace.plus_gradient[index]
                + workspace.plus_gradient[offset(index, -p1)]
                + workspace.plus_gradient[offset(index, -p2)];
            workspace.red_blue_minus[index] =
                (weight_se * rb_nw + weight_nw * rb_se) / (weight_se + weight_nw);
            workspace.red_blue_plus[index] =
                (weight_ne * rb_sw + weight_sw * rb_ne) / (weight_ne + weight_sw);

            let minus_variance = workspace.eps_squared
                + diagonal_variance(&workspace.diagonal_minus_variance, index, ts);
            let plus_variance = workspace.eps_squared
                + diagonal_variance(&workspace.diagonal_plus_variance, index, ts);

            clamp_diagonal(workspace, index, center, true);
            clamp_diagonal(workspace, index, center, false);

            let rb_variance_weight = minus_variance / (plus_variance + minus_variance);
            let gradient_weight = (num!(0.1) + square(weight_se - weight_nw))
                / (num!(0.2) + square(weight_se - weight_nw) + square(weight_ne - weight_sw));
            workspace.plus_minus_weight[index] =
                if (num!(0.5) - gradient_weight) * (num!(0.5) - rb_variance_weight) > num!(0.0)
                    && (num!(0.5) - gradient_weight).abs() < (num!(0.5) - rb_variance_weight).abs()
                {
                    rb_variance_weight
                } else {
                    gradient_weight
                };
        }
    }
}

fn diagonal_variance<T>(plane: &[T], index: usize, ts: usize) -> T
where
    T: RawFloat,
{
    plane[index - 1]
        + plane[index + 1]
        + plane[index - ts]
        + plane[index + ts]
        + plane[index - 2 * ts - 1]
        + plane[index - 2 * ts + 1]
        + plane[index - ts - 2]
        + plane[index - ts + 2]
        + plane[index + ts - 2]
        + plane[index + ts + 2]
        + plane[index + 2 * ts - 1]
        + plane[index + 2 * ts + 1]
}

/// Sign-safe, unclamped neighbor overshoot limiter shared by diagonal and
/// green refinement steps.
fn clamp_toward_neighbors<T>(value: T, reference: T, first: T, second: T, eps: T) -> T
where
    T: RawFloat,
{
    let same_sign = (value > num!(0.0) && reference > num!(0.0))
        || (value < num!(0.0) && reference < num!(0.0));
    if !same_sign || value.abs() >= reference.abs() {
        return value;
    }

    let bounded = ulim(value, first, second);
    if mul_exponent(value.abs()) < reference.abs() {
        return bounded;
    }
    let sum_abs = (value + reference).abs();
    if sum_abs <= eps {
        return bounded;
    }
    let weight = (mul_exponent((reference - value).abs()) / sum_abs).min(num!(1.0));
    weight * value + (num!(1.0) - weight) * bounded
}

fn clamp_diagonal<T>(workspace: &mut Workspace<T>, index: usize, center: T, plus: bool)
where
    T: RawFloat,
{
    let ts = workspace.tile_stride as isize;
    let p1 = 1 - ts;
    let m1 = ts + 1;
    let (value, first, second) = if plus {
        (
            workspace.red_blue_plus[index],
            workspace.cfa[offset(index, p1)],
            workspace.cfa[offset(index, -p1)],
        )
    } else {
        (
            workspace.red_blue_minus[index],
            workspace.cfa[offset(index, m1)],
            workspace.cfa[offset(index, -m1)],
        )
    };
    let result = clamp_toward_neighbors(value, center, first, second, workspace.eps);
    if plus {
        workspace.red_blue_plus[index] = result;
    } else {
        workspace.red_blue_minus[index] = result;
    }
}

fn refine_green_from_red_blue<T>(
    workspace: &mut Workspace<T>,
    tile_height: usize,
    tile_width: usize,
    pattern: BayerPattern,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    let p1 = 1_isize - ts as isize;
    let m1 = ts as isize + 1;
    let len = tile_height * tile_width;
    workspace.weight_scratch[..len].copy_from_slice(&workspace.plus_minus_weight[..len]);
    for rr in 10..tile_height - 10 {
        let start = 10 + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..tile_width - 10).step_by(2) {
            let index = rr * ts + cc;
            let alternate = div_exponent(
                workspace.plus_minus_weight[offset(index, -m1)]
                    + workspace.plus_minus_weight[offset(index, p1)]
                    + workspace.plus_minus_weight[offset(index, -p1)]
                    + workspace.plus_minus_weight[offset(index, m1)],
                2,
            );
            if (num!(0.5) - workspace.plus_minus_weight[index]).abs()
                < (num!(0.5) - alternate).abs()
            {
                workspace.weight_scratch[index] = alternate;
            }
        }
    }
    std::mem::swap(
        &mut workspace.plus_minus_weight,
        &mut workspace.weight_scratch,
    );

    for rr in 10..tile_height - 10 {
        let start = 10 + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..tile_width - 10).step_by(2) {
            let index = rr * ts + cc;
            workspace.red_blue_interpolated[index] = half(
                workspace.cfa[index]
                    + workspace.red_blue_minus[index]
                        * (num!(1.0) - workspace.plus_minus_weight[index])
                    + workspace.red_blue_plus[index] * workspace.plus_minus_weight[index],
            );
        }
    }

    for rr in 12..tile_height - 12 {
        let start = 12 + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..tile_width - 12).step_by(2) {
            let index = rr * ts + cc;
            if (num!(0.5) - workspace.plus_minus_weight[index]).abs()
                < (num!(0.5) - workspace.horizontal_vertical_weight[index]).abs()
            {
                continue;
            }
            let rb = workspace.red_blue_interpolated[index];
            let ratio_up = diagonal_ratio(
                workspace.cfa[index - ts],
                rb,
                workspace.red_blue_interpolated[index - 2 * ts],
                workspace.eps,
            );
            let ratio_down = diagonal_ratio(
                workspace.cfa[index + ts],
                rb,
                workspace.red_blue_interpolated[index + 2 * ts],
                workspace.eps,
            );
            let ratio_left = diagonal_ratio(
                workspace.cfa[index - 1],
                rb,
                workspace.red_blue_interpolated[index - 2],
                workspace.eps,
            );
            let ratio_right = diagonal_ratio(
                workspace.cfa[index + 1],
                rb,
                workspace.red_blue_interpolated[index + 2],
                workspace.eps,
            );

            let green_up = adaptive_green(
                rb,
                ratio_up,
                workspace.cfa[index - ts]
                    + half(rb - workspace.red_blue_interpolated[index - 2 * ts]),
            );
            let green_down = adaptive_green(
                rb,
                ratio_down,
                workspace.cfa[index + ts]
                    + half(rb - workspace.red_blue_interpolated[index + 2 * ts]),
            );
            let green_left = adaptive_green(
                rb,
                ratio_left,
                workspace.cfa[index - 1] + half(rb - workspace.red_blue_interpolated[index - 2]),
            );
            let green_right = adaptive_green(
                rb,
                ratio_right,
                workspace.cfa[index + 1] + half(rb - workspace.red_blue_interpolated[index + 2]),
            );

            let vertical_weight = directional_weight(
                workspace.vertical_weights[index - ts],
                workspace.vertical_weights[index + ts],
            );
            let horizontal_weight = directional_weight(
                workspace.horizontal_weights[index - 1],
                workspace.horizontal_weights[index + 1],
            );
            let green_vertical = interpolate(vertical_weight, green_down, green_up);
            let green_horizontal = interpolate(horizontal_weight, green_right, green_left);

            let green_vertical = clamp_toward_neighbors(
                green_vertical,
                rb,
                workspace.cfa[index - ts],
                workspace.cfa[index + ts],
                workspace.eps,
            );
            let green_horizontal = clamp_toward_neighbors(
                green_horizontal,
                rb,
                workspace.cfa[index - 1],
                workspace.cfa[index + 1],
                workspace.eps,
            );

            workspace.green_minus_red[index] = interpolate(
                workspace.horizontal_vertical_weight[index],
                green_vertical,
                green_horizontal,
            ) - workspace.cfa[index];
        }
    }
}

fn split_green_differences<T>(
    workspace: &mut Workspace<T>,
    pattern: BayerPattern,
    tile_height: usize,
    tile_width: usize,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    let (ex, ey) = red_phase(pattern);
    let blue_row = 1 - ey;
    let blue_col = 1 - ex;
    let start_row = 11 + ((11 ^ blue_row) & 1);
    let start_col = 11 + ((11 ^ blue_col) & 1);
    for rr in (start_row..tile_height - 11).step_by(2) {
        for cc in (start_col..tile_width - 11).step_by(2) {
            let index = rr * ts + cc;
            workspace.green_minus_blue[index] = workspace.green_minus_red[index];
            workspace.green_minus_red[index] = num!(0.0);
        }
    }
}

fn interpolate_chroma<T>(
    workspace: &mut Workspace<T>,
    tile_height: usize,
    tile_width: usize,
    pattern: BayerPattern,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    let p1 = 1_isize - ts as isize;
    let p3 = 3_isize - 3 * ts as isize;
    let m1 = ts as isize + 1;
    let m3 = 3 * ts as isize + 3;
    for rr in 14..tile_height - 14 {
        let start = 14 + (channel(pattern, 2, rr as u32) & 1);
        for cc in (start..tile_width - 14).step_by(2) {
            let index = rr * ts + cc;
            let c = 1 - channel(pattern, cc as u32, rr as u32) / 2;
            let values = if c == 0 {
                &workspace.green_minus_red
            } else {
                &workspace.green_minus_blue
            };
            let weight_nw = num!(1.0)
                / (workspace.eps
                    + (values[offset(index, -m1)] - values[offset(index, m1)]).abs()
                    + (values[offset(index, -m1)] - values[offset(index, -m3)]).abs()
                    + (values[offset(index, m1)] - values[offset(index, -m3)]).abs());
            let weight_ne = num!(1.0)
                / (workspace.eps
                    + (values[offset(index, p1)] - values[offset(index, -p1)]).abs()
                    + (values[offset(index, p1)] - values[offset(index, p3)]).abs()
                    + (values[offset(index, -p1)] - values[offset(index, p3)]).abs());
            let weight_sw = num!(1.0)
                / (workspace.eps
                    + (values[offset(index, -p1)] - values[offset(index, p1)]).abs()
                    + (values[offset(index, -p1)] - values[offset(index, -p3)]).abs()
                    + (values[offset(index, p1)] - values[offset(index, -p3)]).abs());
            let weight_se = num!(1.0)
                / (workspace.eps
                    + (values[offset(index, m1)] - values[offset(index, -m1)]).abs()
                    + (values[offset(index, m1)] - values[offset(index, m3)]).abs()
                    + (values[offset(index, -m1)] - values[offset(index, m3)]).abs());
            let value = (weight_nw
                * (num!(CHROMA_TAP_CENTER) * values[offset(index, -m1)]
                    - num!(CHROMA_TAP_FAR) * values[offset(index, -m3)]
                    - num!(CHROMA_TAP_SIDE) * values[offset(index, -m1 - 2)]
                    - num!(CHROMA_TAP_SIDE) * values[offset(index, -m1 - 2 * ts as isize)])
                + weight_ne
                    * (num!(CHROMA_TAP_CENTER) * values[offset(index, p1)]
                        - num!(CHROMA_TAP_FAR) * values[offset(index, p3)]
                        - num!(CHROMA_TAP_SIDE) * values[offset(index, p1 + 2)]
                        - num!(CHROMA_TAP_SIDE) * values[offset(index, p1 - 2 * ts as isize)])
                + weight_sw
                    * (num!(CHROMA_TAP_CENTER) * values[offset(index, -p1)]
                        - num!(CHROMA_TAP_FAR) * values[offset(index, -p3)]
                        - num!(CHROMA_TAP_SIDE) * values[offset(index, -p1 - 2)]
                        - num!(CHROMA_TAP_SIDE) * values[offset(index, -p1 + 2 * ts as isize)])
                + weight_se
                    * (num!(CHROMA_TAP_CENTER) * values[offset(index, m1)]
                        - num!(CHROMA_TAP_FAR) * values[offset(index, m3)]
                        - num!(CHROMA_TAP_SIDE) * values[offset(index, m1 + 2)]
                        - num!(CHROMA_TAP_SIDE) * values[offset(index, m1 + 2 * ts as isize)]))
                / (weight_nw + weight_ne + weight_sw + weight_se);
            if c == 0 {
                workspace.green_minus_red[index] = value;
            } else {
                workspace.green_minus_blue[index] = value;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn write_tile_rgb_row<T>(
    output: &mut [T],
    workspace: &Workspace<T>,
    ly: usize,
    core_w: usize,
    global_y: usize,
    col_start: usize,
    input_row: &[T],
    pattern: BayerPattern,
    scale: T,
) where
    T: RawFloat,
{
    let ts = workspace.tile_stride;
    let rr = BORDER + ly;
    for (lx, &measured) in input_row.iter().enumerate().take(core_w) {
        let cc = BORDER + lx;
        let index = rr * ts + cc;
        let pixel = lx * 3;
        if is_green(pattern, cc, rr) {
            let w_up = workspace.horizontal_vertical_weight[index - ts];
            let w_down = workspace.horizontal_vertical_weight[index + ts];
            let w_left = num!(1.0) - workspace.horizontal_vertical_weight[index - 1];
            let w_right = num!(1.0) - workspace.horizontal_vertical_weight[index + 1];
            let denom = w_up + w_down + w_left + w_right;

            let red_diff = if denom.abs() > workspace.eps {
                (w_up * workspace.green_minus_red[index - ts]
                    + w_right * workspace.green_minus_red[index + 1]
                    + w_left * workspace.green_minus_red[index - 1]
                    + w_down * workspace.green_minus_red[index + ts])
                    / denom
            } else {
                div_exponent(
                    workspace.green_minus_red[index - ts]
                        + workspace.green_minus_red[index + 1]
                        + workspace.green_minus_red[index - 1]
                        + workspace.green_minus_red[index + ts],
                    2,
                )
            };
            let blue_diff = if denom.abs() > workspace.eps {
                (w_up * workspace.green_minus_blue[index - ts]
                    + w_right * workspace.green_minus_blue[index + 1]
                    + w_left * workspace.green_minus_blue[index - 1]
                    + w_down * workspace.green_minus_blue[index + ts])
                    / denom
            } else {
                div_exponent(
                    workspace.green_minus_blue[index - ts]
                        + workspace.green_minus_blue[index + 1]
                        + workspace.green_minus_blue[index - 1]
                        + workspace.green_minus_blue[index + ts],
                    2,
                )
            };
            let green = workspace.cfa[index];
            output[pixel] = (green - red_diff) * scale;
            output[pixel + 1] = green * scale;
            output[pixel + 2] = (green - blue_diff) * scale;
        } else if matches!(pattern.channel_at(cc as u32, rr as u32), BayerChannel::R) {
            let red = workspace.cfa[index];
            let green = red + workspace.green_minus_red[index];
            let blue = green - workspace.green_minus_blue[index];
            output[pixel] = red * scale;
            output[pixel + 1] = green * scale;
            output[pixel + 2] = blue * scale;
        } else {
            let blue = workspace.cfa[index];
            let green = blue + workspace.green_minus_blue[index];
            let red = green - workspace.green_minus_red[index];
            output[pixel] = red * scale;
            output[pixel + 1] = green * scale;
            output[pixel + 2] = blue * scale;
        }
        let c = channel(pattern, (col_start + lx) as u32, global_y as u32);
        output[pixel + c] = measured;
    }
}

const fn red_phase(pattern: BayerPattern) -> (usize, usize) {
    match pattern {
        BayerPattern::RGGB => (0, 0),
        BayerPattern::GRBG => (1, 0),
        BayerPattern::GBRG => (0, 1),
        BayerPattern::BGGR => (1, 1),
    }
}

fn adaptive_green<T>(center: T, ratio: T, additive: T) -> T
where
    T: RawFloat,
{
    if ratio > num!(ADAPTIVE_RATIO_MIN) && ratio < num!(ADAPTIVE_RATIO_MAX) {
        center * ratio
    } else {
        additive
    }
}

fn directional_weight<T>(first: T, second: T) -> T
where
    T: RawFloat,
{
    first / (first + second)
}

mod amaze_simd {
    use fearless_simd::{Level, Select, Simd, SimdBase, dispatch};

    use super::{
        ADAPTIVE_RATIO_MAX, ADAPTIVE_RATIO_MIN, EPS, EPS_SQUARED, GAUSS_GRADIENT, GAUSS_ODD,
        is_green,
    };
    use crate::BayerPattern;

    #[inline(always)]
    fn calculate_gradients_f32_impl<S: Simd>(
        simd: S,
        cfa: &[f32],
        hw: &mut [f32],
        vw: &mut [f32],
        gss: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
    ) {
        let n = S::f32s::LEN;
        let eps_s = EPS as f32;
        let eps = S::f32s::splat(simd, eps_s);
        for rr in 1..tile_height - 1 {
            let base = rr * ts;
            let cc_end = tile_width - 1;
            let mut cc = 1;
            while cc + n <= cc_end {
                let idx = base + cc;
                let delh = (S::f32s::from_slice(simd, &cfa[idx + 1..idx + 1 + n])
                    - S::f32s::from_slice(simd, &cfa[idx - 1..idx - 1 + n]))
                .abs();
                let delv = (S::f32s::from_slice(simd, &cfa[idx + ts..idx + ts + n])
                    - S::f32s::from_slice(simd, &cfa[idx - ts..idx - ts + n]))
                .abs();
                (eps + delh).store_slice(&mut hw[idx..idx + n]);
                (eps + delv).store_slice(&mut vw[idx..idx + n]);
                (delh * delh + delv * delv).store_slice(&mut gss[idx..idx + n]);
                cc += n;
            }
            while cc < cc_end {
                let idx = base + cc;
                let delh = (cfa[idx + 1] - cfa[idx - 1]).abs();
                let delv = (cfa[idx + ts] - cfa[idx - ts]).abs();
                hw[idx] = eps_s + delh;
                vw[idx] = eps_s + delv;
                gss[idx] = delh * delh + delv * delv;
                cc += 1;
            }
        }
    }

    pub(super) fn calculate_gradients_f32(
        cfa: &[f32],
        hw: &mut [f32],
        vw: &mut [f32],
        gss: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
    ) {
        dispatch!(Level::new(), simd => calculate_gradients_f32_impl(simd, cfa, hw, vw, gss, ts, tile_height, tile_width));
    }

    #[inline(always)]
    fn color_ratio_vec<S: Simd>(
        center: S::f32s,
        neighbor: S::f32s,
        neighbor_weight: S::f32s,
        two_away: S::f32s,
        center_weight: S::f32s,
        eps: S::f32s,
        zero: S::f32s,
    ) -> S::f32s {
        let same_sign = (center.simd_gt(zero) & two_away.simd_gt(zero))
            | (center.simd_lt(zero) & two_away.simd_lt(zero));
        let denom = neighbor_weight * center + center_weight * two_away;
        let ok = same_sign & denom.abs().simd_gt(eps) & (denom * neighbor).simd_gt(zero);
        let r = neighbor * (neighbor_weight + center_weight) / denom;
        ok.select(r, zero)
    }

    #[inline(always)]
    fn adaptive_green_vec<S: Simd>(
        center: S::f32s,
        ratio: S::f32s,
        additive: S::f32s,
        rmin: S::f32s,
        rmax: S::f32s,
    ) -> S::f32s {
        let ok = ratio.simd_gt(rmin) & ratio.simd_lt(rmax);
        ok.select(center * ratio, additive)
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn interpolate_differences_f32_impl<S: Simd>(
        simd: S,
        cfa: &[f32],
        hw: &[f32],
        vw: &[f32],
        vd: &mut [f32],
        hd: &mut [f32],
        va: &mut [f32],
        ha: &mut [f32],
        vgd: &mut [f32],
        hgd: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
        pattern: BayerPattern,
    ) {
        let n = S::f32s::LEN;
        let eps_s = EPS as f32;
        let eps = S::f32s::splat(simd, eps_s);
        let zero = S::f32s::splat(simd, 0.0);
        let half = S::f32s::splat(simd, 0.5);
        let rmin = S::f32s::splat(simd, ADAPTIVE_RATIO_MIN as f32);
        let rmax = S::f32s::splat(simd, ADAPTIVE_RATIO_MAX as f32);
        let sign_even_pos = S::f32s::from_slice(
            simd,
            &[
                1.0_f32, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0,
                1.0, -1.0,
            ][..n],
        );
        let sign_even_neg = -sign_even_pos;

        for rr in 3..tile_height - 3 {
            let base = rr * ts;
            let sign = if is_green(pattern, 3, rr) {
                sign_even_pos
            } else {
                sign_even_neg
            };
            let cc_end = tile_width - 3;
            let mut cc = 3;
            while cc + n <= cc_end {
                let idx = base + cc;
                let c0 = S::f32s::from_slice(simd, &cfa[idx..idx + n]);
                let up = S::f32s::from_slice(simd, &cfa[idx - ts..idx - ts + n]);
                let dn = S::f32s::from_slice(simd, &cfa[idx + ts..idx + ts + n]);
                let lf = S::f32s::from_slice(simd, &cfa[idx - 1..idx - 1 + n]);
                let rt = S::f32s::from_slice(simd, &cfa[idx + 1..idx + 1 + n]);
                let u2 = S::f32s::from_slice(simd, &cfa[idx - 2 * ts..idx - 2 * ts + n]);
                let d2 = S::f32s::from_slice(simd, &cfa[idx + 2 * ts..idx + 2 * ts + n]);
                let l2 = S::f32s::from_slice(simd, &cfa[idx - 2..idx - 2 + n]);
                let r2 = S::f32s::from_slice(simd, &cfa[idx + 2..idx + 2 + n]);

                let vwc = S::f32s::from_slice(simd, &vw[idx..idx + n]);
                let hwc = S::f32s::from_slice(simd, &hw[idx..idx + n]);

                let ru = color_ratio_vec::<S>(
                    c0,
                    up,
                    S::f32s::from_slice(simd, &vw[idx - 2 * ts..idx - 2 * ts + n]),
                    u2,
                    vwc,
                    eps,
                    zero,
                );
                let rd = color_ratio_vec::<S>(
                    c0,
                    dn,
                    S::f32s::from_slice(simd, &vw[idx + 2 * ts..idx + 2 * ts + n]),
                    d2,
                    vwc,
                    eps,
                    zero,
                );
                let rl = color_ratio_vec::<S>(
                    c0,
                    lf,
                    S::f32s::from_slice(simd, &hw[idx - 2..idx - 2 + n]),
                    l2,
                    hwc,
                    eps,
                    zero,
                );
                let rr_w = color_ratio_vec::<S>(
                    c0,
                    rt,
                    S::f32s::from_slice(simd, &hw[idx + 2..idx + 2 + n]),
                    r2,
                    hwc,
                    eps,
                    zero,
                );

                let u_ha = up + (c0 - u2) * half;
                let d_ha = dn + (c0 - d2) * half;
                let l_ha = lf + (c0 - l2) * half;
                let r_ha = rt + (c0 - r2) * half;

                let u_ad = adaptive_green_vec::<S>(c0, ru, u_ha, rmin, rmax);
                let d_ad = adaptive_green_vec::<S>(c0, rd, d_ha, rmin, rmax);
                let l_ad = adaptive_green_vec::<S>(c0, rl, l_ha, rmin, rmax);
                let r_ad = adaptive_green_vec::<S>(c0, rr_w, r_ha, rmin, rmax);

                let hw_l = S::f32s::from_slice(simd, &hw[idx - 1..idx - 1 + n]);
                let hw_r = S::f32s::from_slice(simd, &hw[idx + 1..idx + 1 + n]);
                let h_wt = hw_l / (hw_l + hw_r);
                let vw_u = S::f32s::from_slice(simd, &vw[idx - ts..idx - ts + n]);
                let vw_d = S::f32s::from_slice(simd, &vw[idx + ts..idx + ts + n]);
                let v_wt = vw_u / (vw_u + vw_d);

                let v_ha = v_wt * (d_ha - u_ha) + u_ha;
                let h_ha = h_wt * (r_ha - l_ha) + l_ha;
                let v_ad = v_wt * (d_ad - u_ad) + u_ad;
                let h_ad = h_wt * (r_ad - l_ad) + l_ad;

                ((c0 - v_ad) * sign).store_slice(&mut vd[idx..idx + n]);
                ((c0 - h_ad) * sign).store_slice(&mut hd[idx..idx + n]);
                ((c0 - v_ha) * sign).store_slice(&mut va[idx..idx + n]);
                ((c0 - h_ha) * sign).store_slice(&mut ha[idx..idx + n]);

                let v_d1 = u_ha - d_ha;
                let v_d2 = u_ad - d_ad;
                (v_d1 * v_d1)
                    .min(v_d2 * v_d2)
                    .store_slice(&mut vgd[idx..idx + n]);
                let h_d1 = l_ha - r_ha;
                let h_d2 = l_ad - r_ad;
                (h_d1 * h_d1)
                    .min(h_d2 * h_d2)
                    .store_slice(&mut hgd[idx..idx + n]);
                cc += n;
            }
            while cc < cc_end {
                let idx = base + cc;
                let center = cfa[idx];
                let up = cfa[idx - ts];
                let down = cfa[idx + ts];
                let left = cfa[idx - 1];
                let right = cfa[idx + 1];
                let ru = super::color_ratio(
                    center,
                    up,
                    vw[idx - 2 * ts],
                    cfa[idx - 2 * ts],
                    vw[idx],
                    eps_s,
                );
                let rd = super::color_ratio(
                    center,
                    down,
                    vw[idx + 2 * ts],
                    cfa[idx + 2 * ts],
                    vw[idx],
                    eps_s,
                );
                let rl =
                    super::color_ratio(center, left, hw[idx - 2], cfa[idx - 2], hw[idx], eps_s);
                let rr_s =
                    super::color_ratio(center, right, hw[idx + 2], cfa[idx + 2], hw[idx], eps_s);
                let u_ha = up + (center - cfa[idx - 2 * ts]) * 0.5;
                let d_ha = down + (center - cfa[idx + 2 * ts]) * 0.5;
                let l_ha = left + (center - cfa[idx - 2]) * 0.5;
                let r_ha = right + (center - cfa[idx + 2]) * 0.5;
                let u_ad = super::adaptive_green(center, ru, u_ha);
                let d_ad = super::adaptive_green(center, rd, d_ha);
                let l_ad = super::adaptive_green(center, rl, l_ha);
                let r_ad = super::adaptive_green(center, rr_s, r_ha);
                let h_wt = hw[idx - 1] / (hw[idx - 1] + hw[idx + 1]);
                let v_wt = vw[idx - ts] / (vw[idx - ts] + vw[idx + ts]);
                let v_ha = v_wt * (d_ha - u_ha) + u_ha;
                let h_ha = h_wt * (r_ha - l_ha) + l_ha;
                let v_ad = v_wt * (d_ad - u_ad) + u_ad;
                let h_ad = h_wt * (r_ad - l_ad) + l_ad;
                if is_green(pattern, cc, rr) {
                    vd[idx] = center - v_ad;
                    hd[idx] = center - h_ad;
                    va[idx] = center - v_ha;
                    ha[idx] = center - h_ha;
                } else {
                    vd[idx] = v_ad - center;
                    hd[idx] = h_ad - center;
                    va[idx] = v_ha - center;
                    ha[idx] = h_ha - center;
                }
                vgd[idx] = (u_ha - d_ha).powi(2).min((u_ad - d_ad).powi(2));
                hgd[idx] = (l_ha - r_ha).powi(2).min((l_ad - r_ad).powi(2));
                cc += 1;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn interpolate_differences_f32(
        cfa: &[f32],
        hw: &[f32],
        vw: &[f32],
        vd: &mut [f32],
        hd: &mut [f32],
        va: &mut [f32],
        ha: &mut [f32],
        vgd: &mut [f32],
        hgd: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
        pattern: BayerPattern,
    ) {
        dispatch!(Level::new(), simd => interpolate_differences_f32_impl(
            simd, cfa, hw, vw, vd, hd, va, ha, vgd, hgd, ts, tile_height, tile_width, pattern
        ));
    }

    #[inline(always)]
    fn three_tap_var_vec<S: Simd>(
        prev: S::f32s,
        curr: S::f32s,
        next: S::f32s,
        three: S::f32s,
    ) -> S::f32s {
        let sum = prev + curr + next;
        three * (prev * prev + curr * curr + next * next) - sum * sum
    }

    #[inline(always)]
    fn select_h_diff_f32_impl<S: Simd>(
        simd: S,
        hd: &[f32],
        ha: &[f32],
        ws: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
    ) {
        let n = S::f32s::LEN;
        let three = S::f32s::splat(simd, 3.0);
        for rr in 5..tile_height - 5 {
            let base = rr * ts;
            let cc_end = tile_width - 5;
            let mut cc = 5;
            while cc + n <= cc_end {
                let idx = base + cc;
                let hc = S::f32s::from_slice(simd, &hd[idx..idx + n]);
                let hv = three_tap_var_vec::<S>(
                    S::f32s::from_slice(simd, &hd[idx - 2..idx - 2 + n]),
                    hc,
                    S::f32s::from_slice(simd, &hd[idx + 2..idx + 2 + n]),
                    three,
                );
                let ac = S::f32s::from_slice(simd, &ha[idx..idx + n]);
                let av = three_tap_var_vec::<S>(
                    S::f32s::from_slice(simd, &ha[idx - 2..idx - 2 + n]),
                    ac,
                    S::f32s::from_slice(simd, &ha[idx + 2..idx + 2 + n]),
                    three,
                );
                av.simd_lt(hv)
                    .select(ac, hc)
                    .store_slice(&mut ws[idx..idx + n]);
                cc += n;
            }
            while cc < cc_end {
                let idx = base + cc;
                let hv = super::three_tap_variance(hd[idx - 2], hd[idx], hd[idx + 2]);
                let av = super::three_tap_variance(ha[idx - 2], ha[idx], ha[idx + 2]);
                if av < hv {
                    ws[idx] = ha[idx];
                }
                cc += 1;
            }
        }
    }

    pub(super) fn select_h_diff_f32(
        hd: &[f32],
        ha: &[f32],
        ws: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
        len: usize,
    ) {
        ws[..len].copy_from_slice(&hd[..len]);
        dispatch!(Level::new(), simd => select_h_diff_f32_impl(simd, hd, ha, ws, ts, tile_height, tile_width));
    }

    #[inline(always)]
    fn select_v_diff_f32_impl<S: Simd>(
        simd: S,
        vd: &[f32],
        va: &[f32],
        ws: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
    ) {
        let n = S::f32s::LEN;
        let three = S::f32s::splat(simd, 3.0);
        for rr in 5..tile_height - 5 {
            let base = rr * ts;
            let cc_end = tile_width - 5;
            let mut cc = 5;
            while cc + n <= cc_end {
                let idx = base + cc;
                let vc = S::f32s::from_slice(simd, &vd[idx..idx + n]);
                let vv = three_tap_var_vec::<S>(
                    S::f32s::from_slice(simd, &vd[idx - 2 * ts..idx - 2 * ts + n]),
                    vc,
                    S::f32s::from_slice(simd, &vd[idx + 2 * ts..idx + 2 * ts + n]),
                    three,
                );
                let ac = S::f32s::from_slice(simd, &va[idx..idx + n]);
                let av = three_tap_var_vec::<S>(
                    S::f32s::from_slice(simd, &va[idx - 2 * ts..idx - 2 * ts + n]),
                    ac,
                    S::f32s::from_slice(simd, &va[idx + 2 * ts..idx + 2 * ts + n]),
                    three,
                );
                av.simd_lt(vv)
                    .select(ac, vc)
                    .store_slice(&mut ws[idx..idx + n]);
                cc += n;
            }
            while cc < cc_end {
                let idx = base + cc;
                let vv = super::three_tap_variance(vd[idx - 2 * ts], vd[idx], vd[idx + 2 * ts]);
                let av = super::three_tap_variance(va[idx - 2 * ts], va[idx], va[idx + 2 * ts]);
                if av < vv {
                    ws[idx] = va[idx];
                }
                cc += 1;
            }
        }
    }

    pub(super) fn select_v_diff_f32(
        vd: &[f32],
        va: &[f32],
        ws: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
        len: usize,
    ) {
        ws[..len].copy_from_slice(&vd[..len]);
        dispatch!(Level::new(), simd => select_v_diff_f32_impl(simd, vd, va, ws, ts, tile_height, tile_width));
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn calc_hv_weights_f32_impl<S: Simd>(
        simd: S,
        vd: &[f32],
        hd: &[f32],
        vw: &[f32],
        hw: &[f32],
        vgd: &[f32],
        hgd: &[f32],
        hvw: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
        pattern: BayerPattern,
    ) {
        let n = S::f32s::LEN;
        let eps_sq_s = EPS_SQUARED as f32;
        let eps_sq = S::f32s::splat(simd, eps_sq_s);
        let quarter = S::f32s::splat(simd, 0.25);
        let half = S::f32s::splat(simd, 0.5);
        let one = S::f32s::splat(simd, 1.0);
        let zero = S::f32s::splat(simd, 0.0);
        let even_vals = [
            1.0_f32, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0,
        ];
        let mask_even = S::f32s::from_slice(simd, &even_vals[..n]).simd_gt(half);
        let mask_odd = !mask_even;

        for rr in 6..tile_height - 6 {
            let base = rr * ts;
            let rb_even = !is_green(pattern, 6, rr);
            let rb_mask = if rb_even { mask_even } else { mask_odd };
            let cc_end = tile_width - 6;
            let mut cc = 6;
            while cc + n <= cc_end {
                let idx = base + cc;
                let v0 = S::f32s::from_slice(simd, &vd[idx..idx + n]);
                let vm1 = S::f32s::from_slice(simd, &vd[idx - ts..idx - ts + n]);
                let vm2 = S::f32s::from_slice(simd, &vd[idx - 2 * ts..idx - 2 * ts + n]);
                let vm3 = S::f32s::from_slice(simd, &vd[idx - 3 * ts..idx - 3 * ts + n]);
                let vp1 = S::f32s::from_slice(simd, &vd[idx + ts..idx + ts + n]);
                let vp2 = S::f32s::from_slice(simd, &vd[idx + 2 * ts..idx + 2 * ts + n]);
                let vp3 = S::f32s::from_slice(simd, &vd[idx + 3 * ts..idx + 3 * ts + n]);

                let h0 = S::f32s::from_slice(simd, &hd[idx..idx + n]);
                let hm1 = S::f32s::from_slice(simd, &hd[idx - 1..idx - 1 + n]);
                let hm2 = S::f32s::from_slice(simd, &hd[idx - 2..idx - 2 + n]);
                let hm3 = S::f32s::from_slice(simd, &hd[idx - 3..idx - 3 + n]);
                let hp1 = S::f32s::from_slice(simd, &hd[idx + 1..idx + 1 + n]);
                let hp2 = S::f32s::from_slice(simd, &hd[idx + 2..idx + 2 + n]);
                let hp3 = S::f32s::from_slice(simd, &hd[idx + 3..idx + 3 + n]);

                let u_avg = (v0 + vm1 + vm2 + vm3) * quarter;
                let d_avg = (v0 + vp1 + vp2 + vp3) * quarter;
                let l_avg = (h0 + hm1 + hm2 + hm3) * quarter;
                let r_avg = (h0 + hp1 + hp2 + hp3) * quarter;

                let du0 = v0 - u_avg;
                let du1 = vm1 - u_avg;
                let du2 = vm2 - u_avg;
                let du3 = vm3 - u_avg;
                let u_var = du0 * du0 + du1 * du1 + du2 * du2 + du3 * du3;

                let dd0 = v0 - d_avg;
                let dd1 = vp1 - d_avg;
                let dd2 = vp2 - d_avg;
                let dd3 = vp3 - d_avg;
                let d_var = dd0 * dd0 + dd1 * dd1 + dd2 * dd2 + dd3 * dd3;

                let dl0 = h0 - l_avg;
                let dl1 = hm1 - l_avg;
                let dl2 = hm2 - l_avg;
                let dl3 = hm3 - l_avg;
                let l_var = dl0 * dl0 + dl1 * dl1 + dl2 * dl2 + dl3 * dl3;

                let dr0 = h0 - r_avg;
                let dr1 = hp1 - r_avg;
                let dr2 = hp2 - r_avg;
                let dr3 = hp3 - r_avg;
                let r_var = dr0 * dr0 + dr1 * dr1 + dr2 * dr2 + dr3 * dr3;

                let hw_l = S::f32s::from_slice(simd, &hw[idx - 1..idx - 1 + n]);
                let hw_r = S::f32s::from_slice(simd, &hw[idx + 1..idx + 1 + n]);
                let h_wt = hw_l / (hw_l + hw_r);
                let vw_u = S::f32s::from_slice(simd, &vw[idx - ts..idx - ts + n]);
                let vw_d = S::f32s::from_slice(simd, &vw[idx + ts..idx + ts + n]);
                let v_wt = vw_u / (vw_u + vw_d);

                let v_cvar = eps_sq + v_wt * d_var + (one - v_wt) * u_var;
                let h_cvar = eps_sq + h_wt * r_var + (one - h_wt) * l_var;

                let vgd0 = S::f32s::from_slice(simd, &vgd[idx..idx + n]);
                let u_fluct = vgd0
                    + S::f32s::from_slice(simd, &vgd[idx - ts..idx - ts + n])
                    + S::f32s::from_slice(simd, &vgd[idx - 2 * ts..idx - 2 * ts + n]);
                let d_fluct = vgd0
                    + S::f32s::from_slice(simd, &vgd[idx + ts..idx + ts + n])
                    + S::f32s::from_slice(simd, &vgd[idx + 2 * ts..idx + 2 * ts + n]);

                let hgd0 = S::f32s::from_slice(simd, &hgd[idx..idx + n]);
                let l_fluct = hgd0
                    + S::f32s::from_slice(simd, &hgd[idx - 1..idx - 1 + n])
                    + S::f32s::from_slice(simd, &hgd[idx - 2..idx - 2 + n]);
                let r_fluct = hgd0
                    + S::f32s::from_slice(simd, &hgd[idx + 1..idx + 1 + n])
                    + S::f32s::from_slice(simd, &hgd[idx + 2..idx + 2 + n]);

                let v_fluct = eps_sq + v_wt * d_fluct + (one - v_wt) * u_fluct;
                let h_fluct = eps_sq + h_wt * r_fluct + (one - h_wt) * l_fluct;

                let var_w = h_cvar / (v_cvar + h_cvar);
                let fluct_w = h_fluct / (v_fluct + h_fluct);
                let dv_w = half - var_w;
                let df_w = half - fluct_w;
                let pick_var = (dv_w * df_w).simd_gt(zero) & df_w.abs().simd_lt(dv_w.abs());
                let new_w = pick_var.select(var_w, fluct_w);
                let old_w = S::f32s::from_slice(simd, &hvw[idx..idx + n]);
                rb_mask
                    .select(new_w, old_w)
                    .store_slice(&mut hvw[idx..idx + n]);
                cc += n;
            }
            if cc < cc_end {
                let start = if !is_green(pattern, cc, rr) {
                    cc
                } else {
                    cc + 1
                };
                for c_col in (start..cc_end).step_by(2) {
                    let idx = base + c_col;
                    let u_avg =
                        (vd[idx] + vd[idx - ts] + vd[idx - 2 * ts] + vd[idx - 3 * ts]) * 0.25;
                    let d_avg =
                        (vd[idx] + vd[idx + ts] + vd[idx + 2 * ts] + vd[idx + 3 * ts]) * 0.25;
                    let l_avg = (hd[idx] + hd[idx - 1] + hd[idx - 2] + hd[idx - 3]) * 0.25;
                    let r_avg = (hd[idx] + hd[idx + 1] + hd[idx + 2] + hd[idx + 3]) * 0.25;
                    let u_var = (vd[idx] - u_avg).powi(2)
                        + (vd[idx - ts] - u_avg).powi(2)
                        + (vd[idx - 2 * ts] - u_avg).powi(2)
                        + (vd[idx - 3 * ts] - u_avg).powi(2);
                    let d_var = (vd[idx] - d_avg).powi(2)
                        + (vd[idx + ts] - d_avg).powi(2)
                        + (vd[idx + 2 * ts] - d_avg).powi(2)
                        + (vd[idx + 3 * ts] - d_avg).powi(2);
                    let l_var = (hd[idx] - l_avg).powi(2)
                        + (hd[idx - 1] - l_avg).powi(2)
                        + (hd[idx - 2] - l_avg).powi(2)
                        + (hd[idx - 3] - l_avg).powi(2);
                    let r_var = (hd[idx] - r_avg).powi(2)
                        + (hd[idx + 1] - r_avg).powi(2)
                        + (hd[idx + 2] - r_avg).powi(2)
                        + (hd[idx + 3] - r_avg).powi(2);
                    let h_wt = hw[idx - 1] / (hw[idx - 1] + hw[idx + 1]);
                    let v_wt = vw[idx - ts] / (vw[idx - ts] + vw[idx + ts]);
                    let v_cvar = eps_sq_s + v_wt * d_var + (1.0 - v_wt) * u_var;
                    let h_cvar = eps_sq_s + h_wt * r_var + (1.0 - h_wt) * l_var;
                    let u_fl = vgd[idx] + vgd[idx - ts] + vgd[idx - 2 * ts];
                    let d_fl = vgd[idx] + vgd[idx + ts] + vgd[idx + 2 * ts];
                    let l_fl = hgd[idx] + hgd[idx - 1] + hgd[idx - 2];
                    let r_fl = hgd[idx] + hgd[idx + 1] + hgd[idx + 2];
                    let v_fl = eps_sq_s + v_wt * d_fl + (1.0 - v_wt) * u_fl;
                    let h_fl = eps_sq_s + h_wt * r_fl + (1.0 - h_wt) * l_fl;
                    let var_w = h_cvar / (v_cvar + h_cvar);
                    let fl_w = h_fl / (v_fl + h_fl);
                    hvw[idx] = if (0.5 - var_w) * (0.5 - fl_w) > 0.0
                        && (0.5 - fl_w).abs() < (0.5 - var_w).abs()
                    {
                        var_w
                    } else {
                        fl_w
                    };
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn calc_hv_weights_f32(
        vd: &[f32],
        hd: &[f32],
        vw: &[f32],
        hw: &[f32],
        vgd: &[f32],
        hgd: &[f32],
        hvw: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
        pattern: BayerPattern,
    ) {
        dispatch!(Level::new(), simd => calc_hv_weights_f32_impl(
            simd, vd, hd, vw, hw, vgd, hgd, hvw, ts, tile_height, tile_width, pattern
        ));
    }

    #[inline(always)]
    fn detect_nyquist_test_f32_impl<S: Simd>(
        simd: S,
        ds: &[f32],
        gss: &[f32],
        nt: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
    ) {
        let n = S::f32s::LEN;
        let go0 = S::f32s::splat(simd, GAUSS_ODD[0] as f32);
        let go1 = S::f32s::splat(simd, GAUSS_ODD[1] as f32);
        let go2 = S::f32s::splat(simd, GAUSS_ODD[2] as f32);
        let go3 = S::f32s::splat(simd, GAUSS_ODD[3] as f32);
        let gg0 = S::f32s::splat(simd, GAUSS_GRADIENT[0] as f32);
        let gg1 = S::f32s::splat(simd, GAUSS_GRADIENT[1] as f32);
        let gg2 = S::f32s::splat(simd, GAUSS_GRADIENT[2] as f32);
        let gg3 = S::f32s::splat(simd, GAUSS_GRADIENT[3] as f32);
        let gg4 = S::f32s::splat(simd, GAUSS_GRADIENT[4] as f32);
        let gg5 = S::f32s::splat(simd, GAUSS_GRADIENT[5] as f32);

        let m1 = ts + 1;
        let m2 = 2 * ts + 2;
        let p1 = 1_isize - ts as isize;
        let p2 = 2_isize - 2 * ts as isize;

        for rr in 6..tile_height - 6 {
            let base = rr * ts;
            let cc_end = tile_width - 6;
            let mut cc = 6;
            while cc + n <= cc_end {
                let idx = base + cc;
                let ip1 = super::offset(idx, p1);
                let ip2 = super::offset(idx, p2);
                let im1 = super::offset(idx, -p1);
                let im2 = super::offset(idx, -p2);

                let d_term = go0 * S::f32s::from_slice(simd, &ds[idx..idx + n])
                    + go1
                        * (S::f32s::from_slice(simd, &ds[idx - m1..idx - m1 + n])
                            + S::f32s::from_slice(simd, &ds[ip1..ip1 + n])
                            + S::f32s::from_slice(simd, &ds[im1..im1 + n])
                            + S::f32s::from_slice(simd, &ds[idx + m1..idx + m1 + n]))
                    + go2
                        * (S::f32s::from_slice(simd, &ds[idx - 2 * ts..idx - 2 * ts + n])
                            + S::f32s::from_slice(simd, &ds[idx - 2..idx - 2 + n])
                            + S::f32s::from_slice(simd, &ds[idx + 2..idx + 2 + n])
                            + S::f32s::from_slice(simd, &ds[idx + 2 * ts..idx + 2 * ts + n]))
                    + go3
                        * (S::f32s::from_slice(simd, &ds[idx - m2..idx - m2 + n])
                            + S::f32s::from_slice(simd, &ds[ip2..ip2 + n])
                            + S::f32s::from_slice(simd, &ds[im2..im2 + n])
                            + S::f32s::from_slice(simd, &ds[idx + m2..idx + m2 + n]));

                let g_term = gg0 * S::f32s::from_slice(simd, &gss[idx..idx + n])
                    + gg1
                        * (S::f32s::from_slice(simd, &gss[idx - ts..idx - ts + n])
                            + S::f32s::from_slice(simd, &gss[idx + 1..idx + 1 + n])
                            + S::f32s::from_slice(simd, &gss[idx - 1..idx - 1 + n])
                            + S::f32s::from_slice(simd, &gss[idx + ts..idx + ts + n]))
                    + gg2
                        * (S::f32s::from_slice(simd, &gss[idx - m1..idx - m1 + n])
                            + S::f32s::from_slice(simd, &gss[ip1..ip1 + n])
                            + S::f32s::from_slice(simd, &gss[im1..im1 + n])
                            + S::f32s::from_slice(simd, &gss[idx + m1..idx + m1 + n]))
                    + gg3
                        * (S::f32s::from_slice(simd, &gss[idx - 2 * ts..idx - 2 * ts + n])
                            + S::f32s::from_slice(simd, &gss[idx - 2..idx - 2 + n])
                            + S::f32s::from_slice(simd, &gss[idx + 2..idx + 2 + n])
                            + S::f32s::from_slice(simd, &gss[idx + 2 * ts..idx + 2 * ts + n]))
                    + gg4
                        * (S::f32s::from_slice(simd, &gss[idx - 2 * ts - 1..idx - 2 * ts - 1 + n])
                            + S::f32s::from_slice(
                                simd,
                                &gss[idx - 2 * ts + 1..idx - 2 * ts + 1 + n],
                            )
                            + S::f32s::from_slice(simd, &gss[idx - ts - 2..idx - ts - 2 + n])
                            + S::f32s::from_slice(simd, &gss[idx - ts + 2..idx - ts + 2 + n])
                            + S::f32s::from_slice(simd, &gss[idx + ts - 2..idx + ts - 2 + n])
                            + S::f32s::from_slice(simd, &gss[idx + ts + 2..idx + ts + 2 + n])
                            + S::f32s::from_slice(
                                simd,
                                &gss[idx + 2 * ts - 1..idx + 2 * ts - 1 + n],
                            )
                            + S::f32s::from_slice(
                                simd,
                                &gss[idx + 2 * ts + 1..idx + 2 * ts + 1 + n],
                            ))
                    + gg5
                        * (S::f32s::from_slice(simd, &gss[idx - m2..idx - m2 + n])
                            + S::f32s::from_slice(simd, &gss[ip2..ip2 + n])
                            + S::f32s::from_slice(simd, &gss[im2..im2 + n])
                            + S::f32s::from_slice(simd, &gss[idx + m2..idx + m2 + n]));

                (d_term - g_term).store_slice(&mut nt[idx..idx + n]);
                cc += n;
            }
            while cc < cc_end {
                let idx = base + cc;
                let ip1 = super::offset(idx, p1);
                let ip2 = super::offset(idx, p2);
                let im1 = super::offset(idx, -p1);
                let im2 = super::offset(idx, -p2);
                nt[idx] = (GAUSS_ODD[0] as f32) * ds[idx]
                    + (GAUSS_ODD[1] as f32) * (ds[idx - m1] + ds[ip1] + ds[im1] + ds[idx + m1])
                    + (GAUSS_ODD[2] as f32)
                        * (ds[idx - 2 * ts] + ds[idx - 2] + ds[idx + 2] + ds[idx + 2 * ts])
                    + (GAUSS_ODD[3] as f32) * (ds[idx - m2] + ds[ip2] + ds[im2] + ds[idx + m2])
                    - ((GAUSS_GRADIENT[0] as f32) * gss[idx]
                        + (GAUSS_GRADIENT[1] as f32)
                            * (gss[idx - ts] + gss[idx + 1] + gss[idx - 1] + gss[idx + ts])
                        + (GAUSS_GRADIENT[2] as f32)
                            * (gss[idx - m1] + gss[ip1] + gss[im1] + gss[idx + m1])
                        + (GAUSS_GRADIENT[3] as f32)
                            * (gss[idx - 2 * ts]
                                + gss[idx - 2]
                                + gss[idx + 2]
                                + gss[idx + 2 * ts])
                        + (GAUSS_GRADIENT[4] as f32)
                            * (gss[idx - 2 * ts - 1]
                                + gss[idx - 2 * ts + 1]
                                + gss[idx - ts - 2]
                                + gss[idx - ts + 2]
                                + gss[idx + ts - 2]
                                + gss[idx + ts + 2]
                                + gss[idx + 2 * ts - 1]
                                + gss[idx + 2 * ts + 1])
                        + (GAUSS_GRADIENT[5] as f32)
                            * (gss[idx - m2] + gss[ip2] + gss[im2] + gss[idx + m2]));
                cc += 1;
            }
        }
    }

    pub(super) fn detect_nyquist_test_f32(
        ds: &[f32],
        gss: &[f32],
        nt: &mut [f32],
        ts: usize,
        tile_height: usize,
        tile_width: usize,
    ) {
        dispatch!(Level::new(), simd => detect_nyquist_test_f32_impl(simd, ds, gss, nt, ts, tile_height, tile_width));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demosaic::IDemosaicPlan;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    use crate::demosaic::test_support::format_rgb_3dp;

    fn make_test_bayer(
        width: u32,
        height: u32,
        pattern: BayerPattern,
        scale: f32,
    ) -> MonoImage<f32> {
        let mut data = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let fx = x as f32 / width as f32;
                let fy = y as f32 / height as f32;
                let base =
                    0.15f32.mul_add((fy * 7.0).cos(), 0.25f32.mul_add((fx * 11.0).sin(), 0.35));
                let chroma = match pattern.channel_at(x, y) {
                    BayerChannel::R => 0.25 * fy.mul_add(3.0, fx * 5.0).cos(),
                    BayerChannel::GRedRow | BayerChannel::GBlueRow => 0.05 * (fx * 13.0).sin(),
                    BayerChannel::B => -0.2 * fy.mul_add(-6.0, fx * 4.0).sin(),
                };
                data.push((base + chroma) * scale);
            }
        }
        MonoImage::from_raw(width, height, data).unwrap()
    }

    #[test]
    fn tile_origins_use_the_expected_stride() {
        assert_eq!(
            tile_origins(200, 140, 128),
            vec![(0, 0), (0, 128), (128, 0), (128, 128)]
        );
    }

    #[test]
    fn adaptive_green_uses_ratio_only_inside_threshold() {
        assert!((adaptive_green(0.5_f64, 1.2, 0.9) - 0.6).abs() < 1e-12);
        assert!((adaptive_green(0.5_f64, 2.5, 0.9) - 0.9).abs() < 1e-12);
        assert!((adaptive_green(0.5_f64, 0.0, 0.9) - 0.9).abs() < 1e-12);
    }

    #[test]
    fn directional_weight_prefers_smaller_gradient_neighbor() {
        assert!((directional_weight(0.25_f64, 0.75) - 0.25).abs() < 1e-12);
    }

    #[test]
    fn measured_sites_are_preserved_for_every_bayer_phase() {
        for pattern in [
            BayerPattern::RGGB,
            BayerPattern::BGGR,
            BayerPattern::GRBG,
            BayerPattern::GBRG,
        ] {
            let input = make_test_bayer(48, 48, pattern, 1.0);
            let output = DemosaicAmaze
                .plan(&input, pattern)
                .unwrap()
                .render()
                .unwrap();
            for y in 0..input.height() {
                for x in 0..input.width() {
                    let c = channel(pattern, x, y);
                    assert_eq!(
                        output.get_pixel(x, y).0[c],
                        input.get_pixel(x, y).0[0],
                        "measured sample changed at ({x}, {y}) for {pattern:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn amaze_accepts_signed_unclamped_and_hdr_inputs() {
        let (w, h) = (48_u32, 48_u32);
        let mut data = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let fx = x as f32 / w as f32 - 0.5;
                let fy = y as f32 / h as f32 - 0.5;
                let v = 1.8f32.mul_add((fy * 8.0).cos(), 3.5 * (fx * 6.0).sin()) - 0.4;
                data.push(v);
            }
        }
        let bayer = MonoImage::from_raw(w, h, data).unwrap();
        let rgb = DemosaicAmaze
            .plan(&bayer, BayerPattern::RGGB)
            .unwrap()
            .render()
            .unwrap();
        let has_negative = rgb.as_raw().iter().any(|&v| v < -0.2);
        let has_hdr = rgb.as_raw().iter().any(|&v| v > 1.5);
        assert!(
            has_negative,
            "expected negative outputs to remain unclamped"
        );
        assert!(has_hdr, "expected HDR outputs > 1.0 to remain unclamped");
        assert!(rgb.as_raw().iter().all(|v| v.is_finite()));
    }

    #[test]
    fn amaze_is_positive_scale_equivariant() {
        let base = make_test_bayer(64, 64, BayerPattern::RGGB, 1.0);
        let scale = 17.25_f32;
        let scaled = MonoImage::from_raw(
            base.width(),
            base.height(),
            base.as_raw().iter().map(|&v| v * scale).collect(),
        )
        .unwrap();

        let out_base = DemosaicAmaze
            .plan(&base, BayerPattern::RGGB)
            .unwrap()
            .render()
            .unwrap();
        let out_scaled = DemosaicAmaze
            .plan(&scaled, BayerPattern::RGGB)
            .unwrap()
            .render()
            .unwrap();

        for (i, (&a, &b)) in out_base
            .as_raw()
            .iter()
            .zip(out_scaled.as_raw().iter())
            .enumerate()
        {
            let diff = f32::mul_add(a, scale, -b).abs();
            assert!(
                diff <= 1e-4 * scale,
                "scale equivariance mismatch at index {i}: {} vs {}",
                a * scale,
                b
            );
        }
    }

    #[test]
    fn amaze_is_sign_symmetric() {
        let mut data = Vec::with_capacity(64 * 64);
        for y in 0..64 {
            for x in 0..64 {
                let fx = x as f32 / 64.0 - 0.5;
                let fy = y as f32 / 64.0 - 0.5;
                data.push(0.6f32.mul_add(-(fy * 7.0).cos(), (fx * 9.0).sin()));
            }
        }
        let pos = MonoImage::from_raw(64, 64, data.clone()).unwrap();
        let neg = MonoImage::from_raw(64, 64, data.iter().map(|&v| -v).collect()).unwrap();

        let out_pos = DemosaicAmaze
            .plan(&pos, BayerPattern::RGGB)
            .unwrap()
            .render()
            .unwrap();
        let out_neg = DemosaicAmaze
            .plan(&neg, BayerPattern::RGGB)
            .unwrap()
            .render()
            .unwrap();

        for (i, (&p, &n)) in out_pos
            .as_raw()
            .iter()
            .zip(out_neg.as_raw().iter())
            .enumerate()
        {
            assert!(
                (p + n).abs() <= 1e-5,
                "sign symmetry mismatch at index {i}: {p} vs {n}"
            );
        }
    }

    #[test]
    fn amaze_hv_flip_equivariance() {
        let (w, h) = (48_usize, 48_usize);
        let img = make_test_bayer(w as u32, h as u32, BayerPattern::RGGB, 1.0);
        let flipped_raw: Vec<f32> = img.as_raw().iter().copied().rev().collect();
        let flipped = MonoImage::from_raw(w as u32, h as u32, flipped_raw).unwrap();

        let out = DemosaicAmaze
            .plan(&img, BayerPattern::RGGB)
            .unwrap()
            .render()
            .unwrap();
        let out_flipped = DemosaicAmaze
            .plan(&flipped, BayerPattern::BGGR)
            .unwrap()
            .render()
            .unwrap();

        for y in 4..h - 4 {
            for x in 4..w - 4 {
                let p1 = out.get_pixel(x as u32, y as u32).0;
                let p2 = out_flipped
                    .get_pixel((w - 1 - x) as u32, (h - 1 - y) as u32)
                    .0;
                for c in 0..3 {
                    assert!(
                        (p1[c] - p2[c]).abs() <= 1e-4,
                        "HV flip mismatch at ({x}, {y}) channel {c}: {} vs {}",
                        p1[c],
                        p2[c]
                    );
                }
            }
        }
    }

    #[test]
    fn amaze_tile_size_consistency() {
        let img = make_test_bayer(96, 96, BayerPattern::RGGB, 1.0);
        let out_small = DemosaicAmaze
            .plan_with_options(&img, BayerPattern::RGGB, AmazeOptions { tile_size: 36 })
            .unwrap()
            .render()
            .unwrap();
        let out_default = DemosaicAmaze
            .plan_with_options(&img, BayerPattern::RGGB, AmazeOptions::DEFAULT)
            .unwrap()
            .render()
            .unwrap();

        for (i, (&a, &b)) in out_small
            .as_raw()
            .iter()
            .zip(out_default.as_raw().iter())
            .enumerate()
        {
            assert!(
                (a - b).abs() <= 1e-4,
                "tile_size mismatch at index {i}: {a} vs {b}"
            );
        }
    }

    #[test]
    fn amaze_supports_f64() {
        let data: Vec<f64> = (0..40 * 40)
            .map(|i| {
                let x = (i % 40) as f64 / 40.0;
                let y = (i / 40) as f64 / 40.0;
                (0.3 * (x * 10.0).sin()).mul_add((y * 8.0).cos(), 0.5)
            })
            .collect();
        let img = MonoImage::from_raw(40, 40, data).unwrap();
        let rgb = DemosaicAmaze
            .plan(&img, BayerPattern::GRBG)
            .unwrap()
            .render()
            .unwrap();
        assert_eq!(rgb.dimensions(), (40, 40));
        assert!(rgb.as_raw().iter().all(|v| v.is_finite()));
    }

    #[test]
    fn amaze_rejects_invalid_options_and_dimensions() {
        let tiny = MonoImage::from_raw(1, 4, vec![0.5_f32; 4]).unwrap();
        assert!(DemosaicAmaze.plan(&tiny, BayerPattern::RGGB).is_err());

        let img = MonoImage::from_raw(16, 16, vec![0.5_f32; 256]).unwrap();
        assert!(
            DemosaicAmaze
                .plan_with_options(&img, BayerPattern::RGGB, AmazeOptions { tile_size: 34 })
                .is_err()
        );
        assert!(
            DemosaicAmaze
                .plan_with_options(&img, BayerPattern::RGGB, AmazeOptions { tile_size: 37 })
                .is_err()
        );

        let mut bad = vec![0.5_f32; 256];
        bad[17] = f32::NAN;
        let bad_img = MonoImage::from_raw(16, 16, bad).unwrap();
        assert!(
            DemosaicAmaze
                .plan(&bad_img, BayerPattern::RGGB)
                .unwrap()
                .render()
                .is_err()
        );
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn amaze_matches_24x24_snapshot() {
        let bayer = make_test_bayer(24, 24, BayerPattern::RGGB, 1.0);
        let rgb = DemosaicAmaze
            .plan(&bayer, BayerPattern::RGGB)
            .unwrap()
            .render()
            .unwrap();
        insta::assert_snapshot!(format_rgb_3dp(&rgb));
    }
}
