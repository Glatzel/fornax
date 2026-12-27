//! Ratio-corrected demosaicing (RCD) in sensor-linear space.
//!
//! Independently structured implementation following Luis Sanz Rodriguez's
//! RCD 2.3 directional discrimination and color-difference formulation, adapted
//! for signed, unclamped, scale-equivariant linear Bayer mosaics.

use generic_num::num;
use rayon::prelude::*;

use super::RcdOptions;
use super::numerics::normalization_scale;
use super::ppg::{DemosaicPpg, PpgPlan};
use super::protocol::{IDemosaicPlan, TileTarget, split_tile_targets, validate_rgb_dst_len};
use crate::error::DemosaicError;
use crate::{BayerPattern, MonoImage, RawFloat};

const BORDER: usize = 10;
const MARGIN: usize = 9;
const MIN_TILE_SIZE: usize = 2 * BORDER + 2;

pub struct RcdPlan<'a, T: RawFloat> {
    bayer: &'a MonoImage<T>,
    pattern: BayerPattern,
    options: RcdOptions,
}

impl<T> IDemosaicPlan<T> for RcdPlan<'_, T>
where
    T: RawFloat + Send + Sync,
{
    fn dimensions(&self) -> (u32, u32) { self.bayer.dimensions() }

    fn render_into(
        self,
        dst: &mut [T],
        post: impl Fn(&mut [T]) + Sync,
    ) -> Result<(), DemosaicError> {
        let (width, height) = self.bayer.dimensions();
        validate_rgb_dst_len(width, height, dst.len())?;
        let w = width as usize;
        let h = height as usize;
        if w < 2 * BORDER || h < 2 * BORDER {
            return DemosaicPpg
                .plan(self.bayer, self.pattern)?
                .render_into(dst, post);
        }
        process_image(
            self.bayer,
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
        let (width, height) = self.bayer.dimensions();
        validate_rgb_dst_len(width, height, dst.len())?;
        let w = width as usize;
        let h = height as usize;
        if w < 2 * BORDER || h < 2 * BORDER {
            return DemosaicPpg
                .plan(self.bayer, self.pattern)?
                .render_into_mapped(dst, write_segment);
        }
        process_image(
            self.bayer,
            self.pattern,
            self.options.tile_size,
            dst,
            |row_buf, row_len, out| write_segment(&mut row_buf[..row_len], out),
            |_| None,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DemosaicRcd;

impl DemosaicRcd {
    #[cfg(test)]
    pub fn plan<'a, T>(
        &self,
        bayer: &'a MonoImage<T>,
        pattern: BayerPattern,
    ) -> Result<RcdPlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        self.plan_with_options(bayer, pattern, RcdOptions::DEFAULT)
    }

    pub fn plan_with_options<'a, T>(
        &self,
        bayer: &'a MonoImage<T>,
        pattern: BayerPattern,
        options: RcdOptions,
    ) -> Result<RcdPlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        if options.tile_size < MIN_TILE_SIZE || !options.tile_size.is_multiple_of(2) {
            return Err(DemosaicError::InvalidInput(
                format!(
                    "RCD tile_size must be even and at least {MIN_TILE_SIZE}, got {}",
                    options.tile_size
                )
                .into(),
            ));
        }
        Ok(RcdPlan {
            bayer,
            pattern,
            options,
        })
    }
}

struct RcdScratch<T> {
    cfa: Vec<T>,
    vh: Vec<T>,
    lpf: Vec<T>,
    pq: Vec<T>,
    p_hpf: Vec<T>,
    q_hpf: Vec<T>,
    r: Vec<T>,
    g: Vec<T>,
    b: Vec<T>,
    vertical_hp: Vec<T>,
    horizontal_hp: Vec<T>,
    row_buf: Vec<T>,
}

impl<T: RawFloat> RcdScratch<T> {
    fn new(tile_size: usize) -> Self {
        let tile_area = tile_size * tile_size;
        Self {
            cfa: vec![T::zero(); tile_area],
            vh: vec![T::zero(); tile_area],
            lpf: vec![T::zero(); tile_area],
            pq: vec![T::zero(); tile_area],
            p_hpf: vec![T::zero(); tile_area],
            q_hpf: vec![T::zero(); tile_area],
            r: vec![T::zero(); tile_area],
            g: vec![T::zero(); tile_area],
            b: vec![T::zero(); tile_area],
            vertical_hp: vec![T::zero(); 3 * (tile_size - 8)],
            horizontal_hp: vec![T::zero(); tile_size],
            row_buf: vec![T::zero(); tile_size * 3],
        }
    }

    fn clear_borders(&mut self, tile_size: usize, tile_rows: usize, tile_cols: usize) {
        let zero = T::zero();
        if tile_rows < 8 || tile_cols < 8 {
            return;
        }
        let c_start = 3;
        let c_end = tile_cols - 3;
        let top = 3 * tile_size;
        let bot = (tile_rows - 4) * tile_size;
        self.vh[top + c_start..top + c_end].fill(zero);
        self.vh[bot + c_start..bot + c_end].fill(zero);
        self.pq[top + c_start..top + c_end].fill(zero);
        self.pq[bot + c_start..bot + c_end].fill(zero);
        for row in 4..tile_rows - 4 {
            let off = row * tile_size;
            self.vh[off + 3] = zero;
            self.vh[off + tile_cols - 4] = zero;
            self.pq[off + 3] = zero;
            self.pq[off + tile_cols - 4] = zero;
        }
    }
}

fn process_image<T, Out: Send>(
    bayer: &MonoImage<T>,
    pattern: BayerPattern,
    tile_size: usize,
    dst: &mut [Out],
    emit_row: impl Fn(&mut [T], usize, &mut [Out]) + Sync,
    direct_row: impl Fn(&mut [Out]) -> Option<&mut [T]> + Sync,
) -> Result<(), DemosaicError>
where
    T: RawFloat + Send + Sync,
{
    let width = bayer.width() as usize;
    let height = bayer.height() as usize;
    let raw = bayer.as_raw();
    let ppg = DemosaicPpg.plan(bayer, pattern)?;

    let tile_core = tile_size - 2 * BORDER;
    let vertical_tiles = 1 + height.saturating_sub(2 * BORDER + 1) / tile_core;
    let horizontal_tiles = 1 + width.saturating_sub(2 * BORDER + 1) / tile_core;

    let signal_scale = normalization_scale(raw);
    let inv_scale = T::one() / signal_scale;

    let row_ranges: Vec<(usize, usize)> = (0..vertical_tiles)
        .map(|ty| {
            let r0 = if ty == 0 { 0 } else { ty * tile_core + BORDER };
            let r1 = if ty + 1 == vertical_tiles {
                height
            } else {
                (ty + 1) * tile_core + BORDER
            };
            (r0, r1)
        })
        .collect();
    let col_ranges: Vec<(usize, usize)> = (0..horizontal_tiles)
        .map(|tx| {
            let c0 = if tx == 0 { 0 } else { tx * tile_core + BORDER };
            let c1 = if tx + 1 == horizontal_tiles {
                width
            } else {
                (tx + 1) * tile_core + BORDER
            };
            (c0, c1)
        })
        .collect();

    let targets = split_tile_targets(dst, width, &row_ranges, &col_ranges);
    targets.into_par_iter().for_each_init(
        || RcdScratch::new(tile_size),
        |scratch, target| {
            process_tile(
                scratch,
                raw,
                &ppg,
                width,
                height,
                pattern,
                tile_size,
                tile_core,
                vertical_tiles,
                horizontal_tiles,
                target,
                signal_scale,
                inv_scale,
                &emit_row,
                &direct_row,
            );
        },
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn process_tile<T, Out>(
    scratch: &mut RcdScratch<T>,
    raw: &[T],
    ppg: &PpgPlan<'_, T>,
    width: usize,
    height: usize,
    pattern: BayerPattern,
    tile_size: usize,
    tile_core: usize,
    vertical_tiles: usize,
    horizontal_tiles: usize,
    mut target: TileTarget<'_, Out>,
    signal_scale: T,
    inv_scale: T,
    emit_row: &impl Fn(&mut [T], usize, &mut [Out]),
    direct_row: &impl Fn(&mut [Out]) -> Option<&mut [T]>,
) where
    T: RawFloat + Send + Sync,
{
    let tile_y = target.tile_y;
    let tile_x = target.tile_x;
    let band_r0 = target.row_start;
    let band_r1 = band_r0 + target.rows.len();
    let band_c0 = target.col_start;
    let band_c1 = target.col_end;
    let band_cols = band_c1 - band_c0;

    let row_start = tile_y * tile_core;
    let col_start = tile_x * tile_core;
    let row_end = (row_start + tile_size).min(height);
    let col_end = (col_start + tile_size).min(width);
    let tile_rows = row_end - row_start;
    let tile_cols = col_end - col_start;

    scratch.clear_borders(tile_size, tile_rows, tile_cols);

    if let (
        Some(raw_f32),
        Some(inv_f32),
        Some(cfa_f32),
        Some(vh_f32),
        Some(lpf_f32),
        Some(pq_f32),
        Some(p_hpf_f32),
        Some(q_hpf_f32),
        Some(r_f32),
        Some(g_f32),
        Some(b_f32),
        Some(vhp_f32),
        Some(hhp_f32),
    ) = (
        crate::simd::try_cast_slice::<T, f32>(raw),
        crate::simd::try_cast_slice::<T, f32>(std::slice::from_ref(&inv_scale)),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.cfa),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.vh),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.lpf),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.pq),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.p_hpf),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.q_hpf),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.r),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.g),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.b),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.vertical_hp),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.horizontal_hp),
    ) {
        rcd_simd::process_tile_body_f32(
            raw_f32, width, pattern, tile_size, row_start, col_start, tile_rows, tile_cols,
            inv_f32[0], cfa_f32, vh_f32, lpf_f32, pq_f32, p_hpf_f32, q_hpf_f32, r_f32, g_f32,
            b_f32, vhp_f32, hhp_f32,
        );
    } else if let (
        Some(raw_f64),
        Some(inv_f64),
        Some(cfa_f64),
        Some(vh_f64),
        Some(lpf_f64),
        Some(pq_f64),
        Some(p_hpf_f64),
        Some(q_hpf_f64),
        Some(r_f64),
        Some(g_f64),
        Some(b_f64),
        Some(vhp_f64),
        Some(hhp_f64),
    ) = (
        crate::simd::try_cast_slice::<T, f64>(raw),
        crate::simd::try_cast_slice::<T, f64>(std::slice::from_ref(&inv_scale)),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.cfa),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.vh),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.lpf),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.pq),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.p_hpf),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.q_hpf),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.r),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.g),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.b),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.vertical_hp),
        crate::simd::try_cast_slice_mut::<T, f64>(&mut scratch.horizontal_hp),
    ) {
        rcd_simd::process_tile_body_f64(
            raw_f64, width, pattern, tile_size, row_start, col_start, tile_rows, tile_cols,
            inv_f64[0], cfa_f64, vh_f64, lpf_f64, pq_f64, p_hpf_f64, q_hpf_f64, r_f64, g_f64,
            b_f64, vhp_f64, hhp_f64,
        );
    } else {
        let cfa = &mut scratch.cfa;
        let vh = &mut scratch.vh;
        let lpf = &mut scratch.lpf;
        let pq = &mut scratch.pq;
        let p_hpf = &mut scratch.p_hpf;
        let q_hpf = &mut scratch.q_hpf;
        let r_plane = &mut scratch.r;
        let g_plane = &mut scratch.g;
        let b_plane = &mut scratch.b;
        let vertical_hp = &mut scratch.vertical_hp;
        let horizontal_hp = &mut scratch.horizontal_hp;

        let eps = T::epsilon();
        let epssq = eps * eps;
        let half: T = num!(0.5);
        let quarter: T = num!(0.25);
        let three: T = num!(3);
        let six: T = num!(6);

        for row in 0..tile_rows {
            let global_y = row_start + row;
            let row_is_r = matches!(
                pattern.channel_at(col_start as u32, global_y as u32),
                crate::BayerChannel::R | crate::BayerChannel::GRedRow
            );
            for col in 0..tile_cols {
                let index = row * tile_size + col;
                let value = raw[global_y * width + col_start + col] * inv_scale;
                cfa[index] = value;
                g_plane[index] = value;
                if row_is_r {
                    r_plane[index] = value;
                } else {
                    b_plane[index] = value;
                }
            }
        }

        let vhp_stride = tile_size - 8;
        for row in 3..tile_rows.saturating_sub(3).min(5) {
            let base = (row - 3) * vhp_stride;
            for col in 4..tile_cols.saturating_sub(4) {
                let index = row * tile_size + col;
                vertical_hp[base + col - 4] = square(
                    (cfa[index - 3 * tile_size] - cfa[index - tile_size] - cfa[index + tile_size]
                        + cfa[index + 3 * tile_size])
                        - three * (cfa[index - 2 * tile_size] + cfa[index + 2 * tile_size])
                        + six * cfa[index],
                );
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            for col in 3..tile_cols.saturating_sub(3) {
                let index = row * tile_size + col;
                horizontal_hp[col - 3] = square(
                    (cfa[index - 3] - cfa[index - 1] - cfa[index + 1] + cfa[index + 3])
                        - three * (cfa[index - 2] + cfa[index + 2])
                        + six * cfa[index],
                );
            }
            for col in 4..tile_cols.saturating_sub(4) {
                let index = (row + 1) * tile_size + col;
                let slot = (row + 1 - 3) % 3;
                vertical_hp[slot * vhp_stride + col - 4] = square(
                    (cfa[index - 3 * tile_size] - cfa[index - tile_size] - cfa[index + tile_size]
                        + cfa[index + 3 * tile_size])
                        - three * (cfa[index - 2 * tile_size] + cfa[index + 2 * tile_size])
                        + six * cfa[index],
                );
            }
            let v0 = (row - 4) % 3 * vhp_stride;
            let v1 = (row - 3) % 3 * vhp_stride;
            let v2 = (row - 2) % 3 * vhp_stride;
            for col in 4..tile_cols.saturating_sub(4) {
                let index = row * tile_size + col;
                let vertical = epssq.max(
                    vertical_hp[v0 + col - 4]
                        + vertical_hp[v1 + col - 4]
                        + vertical_hp[v2 + col - 4],
                );
                let horizontal = epssq
                    .max(horizontal_hp[col - 4] + horizontal_hp[col - 3] + horizontal_hp[col - 2]);
                vh[index] = vertical / (vertical + horizontal);
            }
        }

        for row in 2..tile_rows.saturating_sub(2) {
            let global_y = row_start + row;
            let start = 2
                + (pattern
                    .channel_at(col_start as u32, global_y as u32)
                    .index()
                    & 1);
            for col in (start..tile_cols.saturating_sub(2)).step_by(2) {
                let index = row * tile_size + col;
                lpf[index] = cfa[index]
                    + half
                        * (cfa[index - tile_size]
                            + cfa[index + tile_size]
                            + cfa[index - 1]
                            + cfa[index + 1])
                    + quarter
                        * (cfa[index - tile_size - 1]
                            + cfa[index - tile_size + 1]
                            + cfa[index + tile_size - 1]
                            + cfa[index + tile_size + 1]);
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            let global_y = row_start + row;
            let start = 4
                + (pattern
                    .channel_at(col_start as u32, global_y as u32)
                    .index()
                    & 1);
            for col in (start..tile_cols.saturating_sub(4)).step_by(2) {
                let index = row * tile_size + col;
                let center = cfa[index];
                let north_gradient = eps
                    + (cfa[index - tile_size] - cfa[index + tile_size]).abs()
                    + (center - cfa[index - 2 * tile_size]).abs()
                    + (cfa[index - tile_size] - cfa[index - 3 * tile_size]).abs()
                    + (cfa[index - 2 * tile_size] - cfa[index - 4 * tile_size]).abs();
                let south_gradient = eps
                    + (cfa[index + tile_size] - cfa[index - tile_size]).abs()
                    + (center - cfa[index + 2 * tile_size]).abs()
                    + (cfa[index + tile_size] - cfa[index + 3 * tile_size]).abs()
                    + (cfa[index + 2 * tile_size] - cfa[index + 4 * tile_size]).abs();
                let west_gradient = eps
                    + (cfa[index - 1] - cfa[index + 1]).abs()
                    + (center - cfa[index - 2]).abs()
                    + (cfa[index - 1] - cfa[index - 3]).abs()
                    + (cfa[index - 2] - cfa[index - 4]).abs();
                let east_gradient = eps
                    + (cfa[index + 1] - cfa[index - 1]).abs()
                    + (center - cfa[index + 2]).abs()
                    + (cfa[index + 1] - cfa[index + 3]).abs()
                    + (cfa[index + 2] - cfa[index + 4]).abs();

                let local_low = lpf[index];
                let north = ratio_corrected_green(
                    cfa[index - tile_size],
                    local_low,
                    lpf[index - 2 * tile_size],
                    eps,
                );
                let south = ratio_corrected_green(
                    cfa[index + tile_size],
                    local_low,
                    lpf[index + 2 * tile_size],
                    eps,
                );
                let west = ratio_corrected_green(cfa[index - 1], local_low, lpf[index - 2], eps);
                let east = ratio_corrected_green(cfa[index + 1], local_low, lpf[index + 2], eps);

                let vertical = (south_gradient * north + north_gradient * south)
                    / (north_gradient + south_gradient);
                let horizontal =
                    (west_gradient * east + east_gradient * west) / (east_gradient + west_gradient);
                let central = vh[index];
                let neighbours = quarter
                    * (vh[index - tile_size - 1]
                        + vh[index - tile_size + 1]
                        + vh[index + tile_size - 1]
                        + vh[index + tile_size + 1]);
                let discrimination = if (half - central).abs() < (half - neighbours).abs() {
                    neighbours
                } else {
                    central
                };
                g_plane[index] = interpolate(
                    discrimination.max(T::zero()).min(T::one()),
                    horizontal,
                    vertical,
                );
            }
        }

        for row in 3..tile_rows.saturating_sub(3) {
            let global_y = row_start + row;
            let start = 3
                + (pattern
                    .channel_at((col_start + 3) as u32, global_y as u32)
                    .index()
                    & 1);
            for col in (start..tile_cols.saturating_sub(3)).step_by(2) {
                let index = row * tile_size + col;
                p_hpf[index] = square(
                    (cfa[index - 3 * tile_size - 3]
                        - cfa[index - tile_size - 1]
                        - cfa[index + tile_size + 1]
                        + cfa[index + 3 * tile_size + 3])
                        - three * (cfa[index - 2 * tile_size - 2] + cfa[index + 2 * tile_size + 2])
                        + six * cfa[index],
                );
                q_hpf[index] = square(
                    (cfa[index - 3 * tile_size + 3]
                        - cfa[index - tile_size + 1]
                        - cfa[index + tile_size - 1]
                        + cfa[index + 3 * tile_size - 3])
                        - three * (cfa[index - 2 * tile_size + 2] + cfa[index + 2 * tile_size - 2])
                        + six * cfa[index],
                );
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            let global_y = row_start + row;
            let start = 4
                + (pattern
                    .channel_at(col_start as u32, global_y as u32)
                    .index()
                    & 1);
            for col in (start..tile_cols.saturating_sub(4)).step_by(2) {
                let index = row * tile_size + col;
                let p_stat = epssq.max(
                    p_hpf[index - tile_size - 1] + p_hpf[index] + p_hpf[index + tile_size + 1],
                );
                let q_stat = epssq.max(
                    q_hpf[index - tile_size + 1] + q_hpf[index] + q_hpf[index + tile_size - 1],
                );
                pq[index] = p_stat / (p_stat + q_stat);
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            let global_y = row_start + row;
            let start = 4
                + (pattern
                    .channel_at(col_start as u32, global_y as u32)
                    .index()
                    & 1);
            let row_is_r = matches!(
                pattern.channel_at(col_start as u32, global_y as u32),
                crate::BayerChannel::R | crate::BayerChannel::GRedRow
            );
            let plane = if row_is_r {
                &mut *b_plane
            } else {
                &mut *r_plane
            };
            for col in (start..tile_cols.saturating_sub(4)).step_by(2) {
                let index = row * tile_size + col;
                let northwest = index - tile_size - 1;
                let northeast = index - tile_size + 1;
                let southwest = index + tile_size - 1;
                let southeast = index + tile_size + 1;
                let pq_central = pq[index];
                let pq_neighbours =
                    quarter * (pq[northwest] + pq[northeast] + pq[southwest] + pq[southeast]);
                let discrimination = if (half - pq_central).abs() < (half - pq_neighbours).abs() {
                    pq_neighbours
                } else {
                    pq_central
                };

                let nw_gradient = eps
                    + (plane[northwest] - plane[southeast]).abs()
                    + (plane[northwest] - plane[index - 3 * tile_size - 3]).abs()
                    + (g_plane[index] - g_plane[index - 2 * tile_size - 2]).abs();
                let ne_gradient = eps
                    + (plane[northeast] - plane[southwest]).abs()
                    + (plane[northeast] - plane[index - 3 * tile_size + 3]).abs()
                    + (g_plane[index] - g_plane[index - 2 * tile_size + 2]).abs();
                let sw_gradient = eps
                    + (plane[northeast] - plane[southwest]).abs()
                    + (plane[southwest] - plane[index + 3 * tile_size - 3]).abs()
                    + (g_plane[index] - g_plane[index + 2 * tile_size - 2]).abs();
                let se_gradient = eps
                    + (plane[northwest] - plane[southeast]).abs()
                    + (plane[southeast] - plane[index + 3 * tile_size + 3]).abs()
                    + (g_plane[index] - g_plane[index + 2 * tile_size + 2]).abs();
                let nw_estimate = plane[northwest] - g_plane[northwest];
                let ne_estimate = plane[northeast] - g_plane[northeast];
                let sw_estimate = plane[southwest] - g_plane[southwest];
                let se_estimate = plane[southeast] - g_plane[southeast];
                let p_estimate = (nw_gradient * se_estimate + se_gradient * nw_estimate)
                    / (nw_gradient + se_gradient);
                let q_estimate = (ne_gradient * sw_estimate + sw_gradient * ne_estimate)
                    / (ne_gradient + sw_gradient);
                plane[index] = g_plane[index]
                    + interpolate(
                        discrimination.max(T::zero()).min(T::one()),
                        q_estimate,
                        p_estimate,
                    );
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            let global_y = row_start + row;
            let start = 4
                + (pattern
                    .channel_at((col_start + 1) as u32, global_y as u32)
                    .index()
                    & 1);
            for col in (start..tile_cols.saturating_sub(4)).step_by(2) {
                let index = row * tile_size + col;
                let central = vh[index];
                let neighbours = quarter
                    * (vh[index - tile_size - 1]
                        + vh[index - tile_size + 1]
                        + vh[index + tile_size - 1]
                        + vh[index + tile_size + 1]);
                let discrimination = if (half - central).abs() < (half - neighbours).abs() {
                    neighbours
                } else {
                    central
                }
                .max(T::zero())
                .min(T::one());
                let green = g_plane[index];
                let north = eps + (green - g_plane[index - 2 * tile_size]).abs();
                let south = eps + (green - g_plane[index + 2 * tile_size]).abs();
                let west = eps + (green - g_plane[index - 2]).abs();
                let east = eps + (green - g_plane[index + 2]).abs();
                for plane in [&mut *r_plane, &mut *b_plane] {
                    let north_south = (plane[index - tile_size] - plane[index + tile_size]).abs();
                    let east_west = (plane[index - 1] - plane[index + 1]).abs();
                    let north_gradient = north
                        + north_south
                        + (plane[index - tile_size] - plane[index - 3 * tile_size]).abs();
                    let south_gradient = south
                        + north_south
                        + (plane[index + tile_size] - plane[index + 3 * tile_size]).abs();
                    let west_gradient =
                        west + east_west + (plane[index - 1] - plane[index - 3]).abs();
                    let east_gradient =
                        east + east_west + (plane[index + 1] - plane[index + 3]).abs();
                    let north_estimate = plane[index - tile_size] - g_plane[index - tile_size];
                    let south_estimate = plane[index + tile_size] - g_plane[index + tile_size];
                    let west_estimate = plane[index - 1] - g_plane[index - 1];
                    let east_estimate = plane[index + 1] - g_plane[index + 1];
                    let vertical = (north_gradient * south_estimate
                        + south_gradient * north_estimate)
                        / (north_gradient + south_gradient);
                    let horizontal = (east_gradient * west_estimate
                        + west_gradient * east_estimate)
                        / (east_gradient + west_gradient);
                    plane[index] = green + interpolate(discrimination, horizontal, vertical);
                }
            }
        }
    }

    let rcd_r0 = if tile_y == 0 { MARGIN } else { band_r0 };
    let rcd_r1 = if tile_y + 1 == vertical_tiles {
        height - MARGIN
    } else {
        band_r1
    };
    let rcd_c0 = if tile_x == 0 { MARGIN } else { band_c0 };
    let rcd_c1 = if tile_x + 1 == horizontal_tiles {
        width - MARGIN
    } else {
        band_c1
    };

    let r_plane = &scratch.r;
    let g_plane = &scratch.g;
    let b_plane = &scratch.b;
    let row_buf = &mut scratch.row_buf;
    let row_len = band_cols * 3;
    for (dy, dst_row) in target.rows.iter_mut().enumerate() {
        let row = band_r0 + dy;
        if let Some(out_t) = direct_row(dst_row) {
            fill_rcd_row(
                row,
                band_c0,
                band_c1,
                rcd_r0,
                rcd_r1,
                rcd_c0,
                rcd_c1,
                row_start,
                col_start,
                tile_size,
                width,
                pattern,
                raw,
                r_plane,
                g_plane,
                b_plane,
                ppg,
                signal_scale,
                out_t,
            );
            emit_row(row_buf, row_len, dst_row);
        } else {
            fill_rcd_row(
                row,
                band_c0,
                band_c1,
                rcd_r0,
                rcd_r1,
                rcd_c0,
                rcd_c1,
                row_start,
                col_start,
                tile_size,
                width,
                pattern,
                raw,
                r_plane,
                g_plane,
                b_plane,
                ppg,
                signal_scale,
                &mut row_buf[..row_len],
            );
            emit_row(row_buf, row_len, dst_row);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rcd_row<T: RawFloat + Send + Sync>(
    row: usize,
    band_c0: usize,
    band_c1: usize,
    rcd_r0: usize,
    rcd_r1: usize,
    rcd_c0: usize,
    rcd_c1: usize,
    row_start: usize,
    col_start: usize,
    tile_size: usize,
    width: usize,
    pattern: BayerPattern,
    raw: &[T],
    r_plane: &[T],
    g_plane: &[T],
    b_plane: &[T],
    ppg: &PpgPlan<'_, T>,
    signal_scale: T,
    out: &mut [T],
) {
    if row < rcd_r0 || row >= rcd_r1 {
        ppg.fill_row_range(row, band_c0, band_c1, out);
        return;
    }
    if band_c0 < rcd_c0 {
        ppg.fill_row_range(row, band_c0, rcd_c0, &mut out[..(rcd_c0 - band_c0) * 3]);
    }

    let mut col = rcd_c0;
    if rcd_c1 > rcd_c0 {
        let tile_off = (row - row_start) * tile_size + rcd_c0 - col_start;
        let raw_off = row * width + rcd_c0;
        let out_off = (rcd_c0 - band_c0) * 3;
        let count = rcd_c1 - rcd_c0;
        let ch0 = pattern.channel_at(rcd_c0 as u32, row as u32);
        if let (
            Some(raw_f32),
            Some(r_f32),
            Some(g_f32),
            Some(b_f32),
            Some(scale_f32),
            Some(out_f32),
        ) = (
            crate::simd::try_cast_slice::<T, f32>(&raw[raw_off..raw_off + count]),
            crate::simd::try_cast_slice::<T, f32>(&r_plane[tile_off..tile_off + count]),
            crate::simd::try_cast_slice::<T, f32>(&g_plane[tile_off..tile_off + count]),
            crate::simd::try_cast_slice::<T, f32>(&b_plane[tile_off..tile_off + count]),
            crate::simd::try_cast_slice::<T, f32>(std::slice::from_ref(&signal_scale)),
            crate::simd::try_cast_slice_mut::<T, f32>(&mut out[out_off..out_off + count * 3]),
        ) {
            col += rcd_simd::fill_rcd_row_f32(
                raw_f32,
                r_f32,
                g_f32,
                b_f32,
                scale_f32[0],
                ch0,
                out_f32,
            );
        } else if let (
            Some(raw_f64),
            Some(r_f64),
            Some(g_f64),
            Some(b_f64),
            Some(scale_f64),
            Some(out_f64),
        ) = (
            crate::simd::try_cast_slice::<T, f64>(&raw[raw_off..raw_off + count]),
            crate::simd::try_cast_slice::<T, f64>(&r_plane[tile_off..tile_off + count]),
            crate::simd::try_cast_slice::<T, f64>(&g_plane[tile_off..tile_off + count]),
            crate::simd::try_cast_slice::<T, f64>(&b_plane[tile_off..tile_off + count]),
            crate::simd::try_cast_slice::<T, f64>(std::slice::from_ref(&signal_scale)),
            crate::simd::try_cast_slice_mut::<T, f64>(&mut out[out_off..out_off + count * 3]),
        ) {
            col += rcd_simd::fill_rcd_row_f64(
                raw_f64,
                r_f64,
                g_f64,
                b_f64,
                scale_f64[0],
                ch0,
                out_f64,
            );
        }
    }

    while col < rcd_c1 {
        let index = (row - row_start) * tile_size + col - col_start;
        let mut out_rgb = [
            r_plane[index] * signal_scale,
            g_plane[index] * signal_scale,
            b_plane[index] * signal_scale,
        ];
        out_rgb[color_index(pattern.channel_at(col as u32, row as u32))] = raw[row * width + col];
        let off = (col - band_c0) * 3;
        out[off..off + 3].copy_from_slice(&out_rgb);
        col += 1;
    }
    if rcd_c1 < band_c1 {
        ppg.fill_row_range(row, rcd_c1, band_c1, &mut out[(rcd_c1 - band_c0) * 3..]);
    }
}

/// Sign-safe ratio correction for green at a red/blue site.
///
/// When `l0` and `l2` have the same sign (`l0 * l2 > 0`), uses the bounded
/// multiplicative ratio `2 * |l0| / (|l0| + |l2| + eps)` (identical to
/// classic RCD for positive data and symmetric for negative fields). When `l0`
/// and `l2` cross or touch zero (`l0 * l2 <= 0`), falls back to the
/// first-order additive color difference `green_neighbor + (l0 - l2) / 8`
/// (`lpf` weights sum to 4, so `1 / 8` corresponds to `(L_0 - L_2) / 2`).
#[inline(always)]
fn ratio_corrected_green<T>(green_neighbor: T, l0: T, l2: T, eps: T) -> T
where
    T: RawFloat,
{
    if l0 * l2 > T::zero() {
        let a0 = l0.abs();
        let a2 = l2.abs();
        green_neighbor * (a0 + a0) / (a0 + a2 + eps)
    } else {
        green_neighbor + (l0 - l2) * num!(0.125)
    }
}

#[inline(always)]
fn square<T>(value: T) -> T
where
    T: RawFloat,
{
    value * value
}

const fn color_index(channel: crate::BayerChannel) -> usize {
    match channel {
        crate::BayerChannel::R => 0,
        crate::BayerChannel::GRedRow | crate::BayerChannel::GBlueRow => 1,
        crate::BayerChannel::B => 2,
    }
}

#[inline(always)]
fn interpolate<T>(weight: T, first: T, second: T) -> T
where
    T: RawFloat,
{
    weight * (first - second) + second
}

mod rcd_simd {
    use fearless_simd::{Level, Select, Simd, SimdBase, dispatch};

    use crate::{BayerChannel, BayerPattern};

    #[inline(always)]
    fn ratio_corrected_green_f32<S: Simd>(
        green_neighbor: S::f32s,
        l0: S::f32s,
        l2: S::f32s,
        eps: S::f32s,
        zero: S::f32s,
        eighth: S::f32s,
    ) -> S::f32s {
        let same_sign = (l0 * l2).simd_gt(zero);
        let a0 = l0.abs();
        let a2 = l2.abs();
        let ratio = green_neighbor * (a0 + a0) / (a0 + a2 + eps);
        let diff = green_neighbor + (l0 - l2) * eighth;
        same_sign.select(ratio, diff)
    }

    #[inline(always)]
    fn ratio_corrected_green_f32_scalar(green_neighbor: f32, l0: f32, l2: f32, eps: f32) -> f32 {
        if l0 * l2 > 0.0 {
            let a0 = l0.abs();
            let a2 = l2.abs();
            green_neighbor * (a0 + a0) / (a0 + a2 + eps)
        } else {
            green_neighbor + (l0 - l2) * 0.125
        }
    }

    #[inline(always)]
    fn ratio_corrected_green_f64<S: Simd>(
        green_neighbor: S::f64s,
        l0: S::f64s,
        l2: S::f64s,
        eps: S::f64s,
        zero: S::f64s,
        eighth: S::f64s,
    ) -> S::f64s {
        let same_sign = (l0 * l2).simd_gt(zero);
        let a0 = l0.abs();
        let a2 = l2.abs();
        let ratio = green_neighbor * (a0 + a0) / (a0 + a2 + eps);
        let diff = green_neighbor + (l0 - l2) * eighth;
        same_sign.select(ratio, diff)
    }

    #[inline(always)]
    fn ratio_corrected_green_f64_scalar(green_neighbor: f64, l0: f64, l2: f64, eps: f64) -> f64 {
        if l0 * l2 > 0.0 {
            let a0 = l0.abs();
            let a2 = l2.abs();
            green_neighbor * (a0 + a0) / (a0 + a2 + eps)
        } else {
            green_neighbor + (l0 - l2) * 0.125
        }
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn process_tile_body_f32_impl<S: Simd>(
        simd: S,
        raw: &[f32],
        width: usize,
        pattern: BayerPattern,
        tile_size: usize,
        row_start: usize,
        col_start: usize,
        tile_rows: usize,
        tile_cols: usize,
        inv_scale: f32,
        cfa: &mut [f32],
        vh: &mut [f32],
        lpf: &mut [f32],
        pq: &mut [f32],
        p_hpf: &mut [f32],
        q_hpf: &mut [f32],
        r_plane: &mut [f32],
        g_plane: &mut [f32],
        b_plane: &mut [f32],
        vertical_hp: &mut [f32],
        horizontal_hp: &mut [f32],
    ) {
        let n = S::f32s::LEN;
        let eps_s = f32::EPSILON;
        let epssq_s = eps_s * eps_s;
        let eps = S::f32s::splat(simd, eps_s);
        let epssq = S::f32s::splat(simd, epssq_s);
        let half = S::f32s::splat(simd, 0.5);
        let quarter = S::f32s::splat(simd, 0.25);
        let eighth = S::f32s::splat(simd, 0.125);
        let three = S::f32s::splat(simd, 3.0);
        let six = S::f32s::splat(simd, 6.0);
        let zero = S::f32s::splat(simd, 0.0);
        let one = S::f32s::splat(simd, 1.0);
        let v_inv = S::f32s::splat(simd, inv_scale);

        let even_vals = [
            1.0_f32, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0,
        ];
        let mask_even = S::f32s::from_slice(simd, &even_vals[..n]).simd_gt(half);
        let mask_odd = !mask_even;

        // Pass 0: scale tile & populate measured planes
        for row in 0..tile_rows {
            let global_y = row_start + row;
            let raw_row =
                &raw[global_y * width + col_start..global_y * width + col_start + tile_cols];
            let off = row * tile_size;
            let row_is_r = matches!(
                pattern.channel_at(col_start as u32, global_y as u32),
                BayerChannel::R | BayerChannel::GRedRow
            );
            let chroma = if row_is_r {
                &mut *r_plane
            } else {
                &mut *b_plane
            };
            let mut col = 0;
            while col + n <= tile_cols {
                let v = S::f32s::from_slice(simd, &raw_row[col..col + n]) * v_inv;
                v.store_slice(&mut cfa[off + col..off + col + n]);
                v.store_slice(&mut g_plane[off + col..off + col + n]);
                v.store_slice(&mut chroma[off + col..off + col + n]);
                col += n;
            }
            while col < tile_cols {
                let v = raw_row[col] * inv_scale;
                cfa[off + col] = v;
                g_plane[off + col] = v;
                chroma[off + col] = v;
                col += 1;
            }
        }

        // Pass 1: V/H high-pass + vh
        let vhp_stride = tile_size - 8;
        let t2 = 2 * tile_size;
        let t3 = 3 * tile_size;
        let t4 = 4 * tile_size;

        for row in 3..tile_rows.saturating_sub(3).min(5) {
            let base = (row - 3) * vhp_stride;
            let off = row * tile_size;
            let mut col = 4;
            let col_end = tile_cols.saturating_sub(4);
            while col + n <= col_end {
                let idx = off + col;
                let c0 = S::f32s::from_slice(simd, &cfa[idx..idx + n]);
                let m1 = S::f32s::from_slice(simd, &cfa[idx - tile_size..idx - tile_size + n]);
                let p1 = S::f32s::from_slice(simd, &cfa[idx + tile_size..idx + tile_size + n]);
                let m2 = S::f32s::from_slice(simd, &cfa[idx - t2..idx - t2 + n]);
                let p2 = S::f32s::from_slice(simd, &cfa[idx + t2..idx + t2 + n]);
                let m3 = S::f32s::from_slice(simd, &cfa[idx - t3..idx - t3 + n]);
                let p3 = S::f32s::from_slice(simd, &cfa[idx + t3..idx + t3 + n]);
                let hp = (m3 - m1 - p1 + p3) - three * (m2 + p2) + six * c0;
                (hp * hp).store_slice(&mut vertical_hp[base + col - 4..base + col - 4 + n]);
                col += n;
            }
            while col < col_end {
                let idx = off + col;
                let hp = (cfa[idx - t3] - cfa[idx - tile_size] - cfa[idx + tile_size]
                    + cfa[idx + t3])
                    - 3.0 * (cfa[idx - t2] + cfa[idx + t2])
                    + 6.0 * cfa[idx];
                vertical_hp[base + col - 4] = hp * hp;
                col += 1;
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            let off = row * tile_size;
            let h_end = tile_cols.saturating_sub(3);
            let mut col = 3;
            while col + n <= h_end {
                let idx = off + col;
                let c0 = S::f32s::from_slice(simd, &cfa[idx..idx + n]);
                let m1 = S::f32s::from_slice(simd, &cfa[idx - 1..idx - 1 + n]);
                let p1 = S::f32s::from_slice(simd, &cfa[idx + 1..idx + 1 + n]);
                let m2 = S::f32s::from_slice(simd, &cfa[idx - 2..idx - 2 + n]);
                let p2 = S::f32s::from_slice(simd, &cfa[idx + 2..idx + 2 + n]);
                let m3 = S::f32s::from_slice(simd, &cfa[idx - 3..idx - 3 + n]);
                let p3 = S::f32s::from_slice(simd, &cfa[idx + 3..idx + 3 + n]);
                let hp = (m3 - m1 - p1 + p3) - three * (m2 + p2) + six * c0;
                (hp * hp).store_slice(&mut horizontal_hp[col - 3..col - 3 + n]);
                col += n;
            }
            while col < h_end {
                let idx = off + col;
                let hp = (cfa[idx - 3] - cfa[idx - 1] - cfa[idx + 1] + cfa[idx + 3])
                    - 3.0 * (cfa[idx - 2] + cfa[idx + 2])
                    + 6.0 * cfa[idx];
                horizontal_hp[col - 3] = hp * hp;
                col += 1;
            }

            let col_end = tile_cols.saturating_sub(4);
            let next_off = (row + 1) * tile_size;
            let slot = (row + 1 - 3) % 3 * vhp_stride;
            col = 4;
            while col + n <= col_end {
                let idx = next_off + col;
                let c0 = S::f32s::from_slice(simd, &cfa[idx..idx + n]);
                let m1 = S::f32s::from_slice(simd, &cfa[idx - tile_size..idx - tile_size + n]);
                let p1 = S::f32s::from_slice(simd, &cfa[idx + tile_size..idx + tile_size + n]);
                let m2 = S::f32s::from_slice(simd, &cfa[idx - t2..idx - t2 + n]);
                let p2 = S::f32s::from_slice(simd, &cfa[idx + t2..idx + t2 + n]);
                let m3 = S::f32s::from_slice(simd, &cfa[idx - t3..idx - t3 + n]);
                let p3 = S::f32s::from_slice(simd, &cfa[idx + t3..idx + t3 + n]);
                let hp = (m3 - m1 - p1 + p3) - three * (m2 + p2) + six * c0;
                (hp * hp).store_slice(&mut vertical_hp[slot + col - 4..slot + col - 4 + n]);
                col += n;
            }
            while col < col_end {
                let idx = next_off + col;
                let hp = (cfa[idx - t3] - cfa[idx - tile_size] - cfa[idx + tile_size]
                    + cfa[idx + t3])
                    - 3.0 * (cfa[idx - t2] + cfa[idx + t2])
                    + 6.0 * cfa[idx];
                vertical_hp[slot + col - 4] = hp * hp;
                col += 1;
            }

            let v0 = (row - 4) % 3 * vhp_stride;
            let v1 = (row - 3) % 3 * vhp_stride;
            let v2 = (row - 2) % 3 * vhp_stride;
            col = 4;
            while col + n <= col_end {
                let c_off = col - 4;
                let sv = S::f32s::from_slice(simd, &vertical_hp[v0 + c_off..v0 + c_off + n])
                    + S::f32s::from_slice(simd, &vertical_hp[v1 + c_off..v1 + c_off + n])
                    + S::f32s::from_slice(simd, &vertical_hp[v2 + c_off..v2 + c_off + n]);
                let sh = S::f32s::from_slice(simd, &horizontal_hp[c_off..c_off + n])
                    + S::f32s::from_slice(simd, &horizontal_hp[c_off + 1..c_off + 1 + n])
                    + S::f32s::from_slice(simd, &horizontal_hp[c_off + 2..c_off + 2 + n]);
                let vertical = epssq.max(sv);
                let horizontal = epssq.max(sh);
                (vertical / (vertical + horizontal)).store_slice(&mut vh[off + col..off + col + n]);
                col += n;
            }
            while col < col_end {
                let c_off = col - 4;
                let vertical = epssq_s.max(
                    vertical_hp[v0 + c_off] + vertical_hp[v1 + c_off] + vertical_hp[v2 + c_off],
                );
                let horizontal = epssq_s.max(
                    horizontal_hp[c_off] + horizontal_hp[c_off + 1] + horizontal_hp[c_off + 2],
                );
                vh[off + col] = vertical / (vertical + horizontal);
                col += 1;
            }
        }

        // Pass 2: low-pass filter
        for row in 2..tile_rows.saturating_sub(2) {
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(2);
            let mut col = 2;
            while col + n <= col_end {
                let idx = off + col;
                let c0 = S::f32s::from_slice(simd, &cfa[idx..idx + n]);
                let n1 = S::f32s::from_slice(simd, &cfa[idx - tile_size..idx - tile_size + n]);
                let s1 = S::f32s::from_slice(simd, &cfa[idx + tile_size..idx + tile_size + n]);
                let w1 = S::f32s::from_slice(simd, &cfa[idx - 1..idx - 1 + n]);
                let e1 = S::f32s::from_slice(simd, &cfa[idx + 1..idx + 1 + n]);
                let nw =
                    S::f32s::from_slice(simd, &cfa[idx - tile_size - 1..idx - tile_size - 1 + n]);
                let ne =
                    S::f32s::from_slice(simd, &cfa[idx - tile_size + 1..idx - tile_size + 1 + n]);
                let sw =
                    S::f32s::from_slice(simd, &cfa[idx + tile_size - 1..idx + tile_size - 1 + n]);
                let se =
                    S::f32s::from_slice(simd, &cfa[idx + tile_size + 1..idx + tile_size + 1 + n]);
                (c0 + half * (n1 + s1 + w1 + e1) + quarter * (nw + ne + sw + se))
                    .store_slice(&mut lpf[idx..idx + n]);
                col += n;
            }
            while col < col_end {
                let idx = off + col;
                lpf[idx] = cfa[idx]
                    + 0.5
                        * (cfa[idx - tile_size]
                            + cfa[idx + tile_size]
                            + cfa[idx - 1]
                            + cfa[idx + 1])
                    + 0.25
                        * (cfa[idx - tile_size - 1]
                            + cfa[idx - tile_size + 1]
                            + cfa[idx + tile_size - 1]
                            + cfa[idx + tile_size + 1]);
                col += 1;
            }
        }

        // Pass 3: Green at R/B sites
        for row in 4..tile_rows.saturating_sub(4) {
            let global_y = row_start + row;
            let rb_odd = (pattern
                .channel_at(col_start as u32, global_y as u32)
                .index()
                & 1)
                != 0;
            let rb_mask = if rb_odd { mask_odd } else { mask_even };
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(4);
            let mut col = 4;
            while col + n <= col_end {
                let idx = off + col;
                let center = S::f32s::from_slice(simd, &cfa[idx..idx + n]);
                let c_n1 = S::f32s::from_slice(simd, &cfa[idx - tile_size..idx - tile_size + n]);
                let c_s1 = S::f32s::from_slice(simd, &cfa[idx + tile_size..idx + tile_size + n]);
                let c_n2 = S::f32s::from_slice(simd, &cfa[idx - t2..idx - t2 + n]);
                let c_s2 = S::f32s::from_slice(simd, &cfa[idx + t2..idx + t2 + n]);
                let c_n3 = S::f32s::from_slice(simd, &cfa[idx - t3..idx - t3 + n]);
                let c_s3 = S::f32s::from_slice(simd, &cfa[idx + t3..idx + t3 + n]);
                let c_n4 = S::f32s::from_slice(simd, &cfa[idx - t4..idx - t4 + n]);
                let c_s4 = S::f32s::from_slice(simd, &cfa[idx + t4..idx + t4 + n]);

                let c_w1 = S::f32s::from_slice(simd, &cfa[idx - 1..idx - 1 + n]);
                let c_e1 = S::f32s::from_slice(simd, &cfa[idx + 1..idx + 1 + n]);
                let c_w2 = S::f32s::from_slice(simd, &cfa[idx - 2..idx - 2 + n]);
                let c_e2 = S::f32s::from_slice(simd, &cfa[idx + 2..idx + 2 + n]);
                let c_w3 = S::f32s::from_slice(simd, &cfa[idx - 3..idx - 3 + n]);
                let c_e3 = S::f32s::from_slice(simd, &cfa[idx + 3..idx + 3 + n]);
                let c_w4 = S::f32s::from_slice(simd, &cfa[idx - 4..idx - 4 + n]);
                let c_e4 = S::f32s::from_slice(simd, &cfa[idx + 4..idx + 4 + n]);

                let ns = (c_n1 - c_s1).abs();
                let ew = (c_w1 - c_e1).abs();
                let n_grad =
                    eps + ns + (center - c_n2).abs() + (c_n1 - c_n3).abs() + (c_n2 - c_n4).abs();
                let s_grad =
                    eps + ns + (center - c_s2).abs() + (c_s1 - c_s3).abs() + (c_s2 - c_s4).abs();
                let w_grad =
                    eps + ew + (center - c_w2).abs() + (c_w1 - c_w3).abs() + (c_w2 - c_w4).abs();
                let e_grad =
                    eps + ew + (center - c_e2).abs() + (c_e1 - c_e3).abs() + (c_e2 - c_e4).abs();

                let local_low = S::f32s::from_slice(simd, &lpf[idx..idx + n]);
                let l_n2 = S::f32s::from_slice(simd, &lpf[idx - t2..idx - t2 + n]);
                let l_s2 = S::f32s::from_slice(simd, &lpf[idx + t2..idx + t2 + n]);
                let l_w2 = S::f32s::from_slice(simd, &lpf[idx - 2..idx - 2 + n]);
                let l_e2 = S::f32s::from_slice(simd, &lpf[idx + 2..idx + 2 + n]);

                let north =
                    ratio_corrected_green_f32::<S>(c_n1, local_low, l_n2, eps, zero, eighth);
                let south =
                    ratio_corrected_green_f32::<S>(c_s1, local_low, l_s2, eps, zero, eighth);
                let west = ratio_corrected_green_f32::<S>(c_w1, local_low, l_w2, eps, zero, eighth);
                let east = ratio_corrected_green_f32::<S>(c_e1, local_low, l_e2, eps, zero, eighth);

                let vertical = (s_grad * north + n_grad * south) / (n_grad + s_grad);
                let horizontal = (w_grad * east + e_grad * west) / (e_grad + w_grad);

                let central = S::f32s::from_slice(simd, &vh[idx..idx + n]);
                let neighbours = quarter
                    * (S::f32s::from_slice(
                        simd,
                        &vh[idx - tile_size - 1..idx - tile_size - 1 + n],
                    ) + S::f32s::from_slice(
                        simd,
                        &vh[idx - tile_size + 1..idx - tile_size + 1 + n],
                    ) + S::f32s::from_slice(
                        simd,
                        &vh[idx + tile_size - 1..idx + tile_size - 1 + n],
                    ) + S::f32s::from_slice(
                        simd,
                        &vh[idx + tile_size + 1..idx + tile_size + 1 + n],
                    ));
                let use_n = (half - central).abs().simd_lt((half - neighbours).abs());
                let disc = use_n.select(neighbours, central).max(zero).min(one);
                let new_g = disc * (horizontal - vertical) + vertical;
                let old_g = S::f32s::from_slice(simd, &g_plane[idx..idx + n]);
                rb_mask
                    .select(new_g, old_g)
                    .store_slice(&mut g_plane[idx..idx + n]);
                col += n;
            }
            if col < col_end {
                let start_col = if ((col & 1) != 0) == rb_odd {
                    col
                } else {
                    col + 1
                };
                for c in (start_col..col_end).step_by(2) {
                    let idx = off + c;
                    let center = cfa[idx];
                    let n_grad = eps_s
                        + (cfa[idx - tile_size] - cfa[idx + tile_size]).abs()
                        + (center - cfa[idx - t2]).abs()
                        + (cfa[idx - tile_size] - cfa[idx - t3]).abs()
                        + (cfa[idx - t2] - cfa[idx - t4]).abs();
                    let s_grad = eps_s
                        + (cfa[idx + tile_size] - cfa[idx - tile_size]).abs()
                        + (center - cfa[idx + t2]).abs()
                        + (cfa[idx + tile_size] - cfa[idx + t3]).abs()
                        + (cfa[idx + t2] - cfa[idx + t4]).abs();
                    let w_grad = eps_s
                        + (cfa[idx - 1] - cfa[idx + 1]).abs()
                        + (center - cfa[idx - 2]).abs()
                        + (cfa[idx - 1] - cfa[idx - 3]).abs()
                        + (cfa[idx - 2] - cfa[idx - 4]).abs();
                    let e_grad = eps_s
                        + (cfa[idx + 1] - cfa[idx - 1]).abs()
                        + (center - cfa[idx + 2]).abs()
                        + (cfa[idx + 1] - cfa[idx + 3]).abs()
                        + (cfa[idx + 2] - cfa[idx + 4]).abs();

                    let local_low = lpf[idx];
                    let north = ratio_corrected_green_f32_scalar(
                        cfa[idx - tile_size],
                        local_low,
                        lpf[idx - t2],
                        eps_s,
                    );
                    let south = ratio_corrected_green_f32_scalar(
                        cfa[idx + tile_size],
                        local_low,
                        lpf[idx + t2],
                        eps_s,
                    );
                    let west = ratio_corrected_green_f32_scalar(
                        cfa[idx - 1],
                        local_low,
                        lpf[idx - 2],
                        eps_s,
                    );
                    let east = ratio_corrected_green_f32_scalar(
                        cfa[idx + 1],
                        local_low,
                        lpf[idx + 2],
                        eps_s,
                    );

                    let vertical = (s_grad * north + n_grad * south) / (n_grad + s_grad);
                    let horizontal = (w_grad * east + e_grad * west) / (e_grad + w_grad);
                    let central = vh[idx];
                    let neighbours = 0.25
                        * (vh[idx - tile_size - 1]
                            + vh[idx - tile_size + 1]
                            + vh[idx + tile_size - 1]
                            + vh[idx + tile_size + 1]);
                    let disc = if (0.5 - central).abs() < (0.5 - neighbours).abs() {
                        neighbours
                    } else {
                        central
                    }
                    .clamp(0.0, 1.0);
                    g_plane[idx] = disc * (horizontal - vertical) + vertical;
                }
            }
        }

        // Pass 4: diagonal high-pass p_hpf, q_hpf
        for row in 3..tile_rows.saturating_sub(3) {
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(3);
            let mut col = 3;
            while col + n <= col_end {
                let idx = off + col;
                let c0 = S::f32s::from_slice(simd, &cfa[idx..idx + n]);
                let nw1 =
                    S::f32s::from_slice(simd, &cfa[idx - tile_size - 1..idx - tile_size - 1 + n]);
                let se1 =
                    S::f32s::from_slice(simd, &cfa[idx + tile_size + 1..idx + tile_size + 1 + n]);
                let nw2 = S::f32s::from_slice(simd, &cfa[idx - t2 - 2..idx - t2 - 2 + n]);
                let se2 = S::f32s::from_slice(simd, &cfa[idx + t2 + 2..idx + t2 + 2 + n]);
                let nw3 = S::f32s::from_slice(simd, &cfa[idx - t3 - 3..idx - t3 - 3 + n]);
                let se3 = S::f32s::from_slice(simd, &cfa[idx + t3 + 3..idx + t3 + 3 + n]);
                let p = (nw3 - nw1 - se1 + se3) - three * (nw2 + se2) + six * c0;
                (p * p).store_slice(&mut p_hpf[idx..idx + n]);

                let ne1 =
                    S::f32s::from_slice(simd, &cfa[idx - tile_size + 1..idx - tile_size + 1 + n]);
                let sw1 =
                    S::f32s::from_slice(simd, &cfa[idx + tile_size - 1..idx + tile_size - 1 + n]);
                let ne2 = S::f32s::from_slice(simd, &cfa[idx - t2 + 2..idx - t2 + 2 + n]);
                let sw2 = S::f32s::from_slice(simd, &cfa[idx + t2 - 2..idx + t2 - 2 + n]);
                let ne3 = S::f32s::from_slice(simd, &cfa[idx - t3 + 3..idx - t3 + 3 + n]);
                let sw3 = S::f32s::from_slice(simd, &cfa[idx + t3 - 3..idx + t3 - 3 + n]);
                let q = (ne3 - ne1 - sw1 + sw3) - three * (ne2 + sw2) + six * c0;
                (q * q).store_slice(&mut q_hpf[idx..idx + n]);
                col += n;
            }
            while col < col_end {
                let idx = off + col;
                let p = (cfa[idx - t3 - 3] - cfa[idx - tile_size - 1] - cfa[idx + tile_size + 1]
                    + cfa[idx + t3 + 3])
                    - 3.0 * (cfa[idx - t2 - 2] + cfa[idx + t2 + 2])
                    + 6.0 * cfa[idx];
                p_hpf[idx] = p * p;
                let q = (cfa[idx - t3 + 3] - cfa[idx - tile_size + 1] - cfa[idx + tile_size - 1]
                    + cfa[idx + t3 - 3])
                    - 3.0 * (cfa[idx - t2 + 2] + cfa[idx + t2 - 2])
                    + 6.0 * cfa[idx];
                q_hpf[idx] = q * q;
                col += 1;
            }
        }

        // Pass 5: pq directional weights
        for row in 4..tile_rows.saturating_sub(4) {
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(4);
            let mut col = 4;
            while col + n <= col_end {
                let idx = off + col;
                let p_stat = epssq.max(
                    S::f32s::from_slice(simd, &p_hpf[idx - tile_size - 1..idx - tile_size - 1 + n])
                        + S::f32s::from_slice(simd, &p_hpf[idx..idx + n])
                        + S::f32s::from_slice(
                            simd,
                            &p_hpf[idx + tile_size + 1..idx + tile_size + 1 + n],
                        ),
                );
                let q_stat = epssq.max(
                    S::f32s::from_slice(simd, &q_hpf[idx - tile_size + 1..idx - tile_size + 1 + n])
                        + S::f32s::from_slice(simd, &q_hpf[idx..idx + n])
                        + S::f32s::from_slice(
                            simd,
                            &q_hpf[idx + tile_size - 1..idx + tile_size - 1 + n],
                        ),
                );
                (p_stat / (p_stat + q_stat)).store_slice(&mut pq[idx..idx + n]);
                col += n;
            }
            while col < col_end {
                let idx = off + col;
                let p_stat = epssq_s
                    .max(p_hpf[idx - tile_size - 1] + p_hpf[idx] + p_hpf[idx + tile_size + 1]);
                let q_stat = epssq_s
                    .max(q_hpf[idx - tile_size + 1] + q_hpf[idx] + q_hpf[idx + tile_size - 1]);
                pq[idx] = p_stat / (p_stat + q_stat);
                col += 1;
            }
        }

        // Pass 6: R/B at opposite sites
        for row in 4..tile_rows.saturating_sub(4) {
            let global_y = row_start + row;
            let ch_start = pattern.channel_at(col_start as u32, global_y as u32);
            let rb_odd = (ch_start.index() & 1) != 0;
            let rb_mask = if rb_odd { mask_odd } else { mask_even };
            let row_is_r = matches!(ch_start, BayerChannel::R | BayerChannel::GRedRow);
            let plane = if row_is_r {
                &mut *b_plane
            } else {
                &mut *r_plane
            };
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(4);
            let mut col = 4;
            while col + n <= col_end {
                let idx = off + col;
                let nw_i = idx - tile_size - 1;
                let ne_i = idx - tile_size + 1;
                let sw_i = idx + tile_size - 1;
                let se_i = idx + tile_size + 1;

                let pq_c = S::f32s::from_slice(simd, &pq[idx..idx + n]);
                let pq_n = quarter
                    * (S::f32s::from_slice(simd, &pq[nw_i..nw_i + n])
                        + S::f32s::from_slice(simd, &pq[ne_i..ne_i + n])
                        + S::f32s::from_slice(simd, &pq[sw_i..sw_i + n])
                        + S::f32s::from_slice(simd, &pq[se_i..se_i + n]));
                let use_n = (half - pq_c).abs().simd_lt((half - pq_n).abs());
                let disc = use_n.select(pq_n, pq_c).max(zero).min(one);

                let c_nw = S::f32s::from_slice(simd, &plane[nw_i..nw_i + n]);
                let c_ne = S::f32s::from_slice(simd, &plane[ne_i..ne_i + n]);
                let c_sw = S::f32s::from_slice(simd, &plane[sw_i..sw_i + n]);
                let c_se = S::f32s::from_slice(simd, &plane[se_i..se_i + n]);

                let g_c = S::f32s::from_slice(simd, &g_plane[idx..idx + n]);
                let g_nw = S::f32s::from_slice(simd, &g_plane[nw_i..nw_i + n]);
                let g_ne = S::f32s::from_slice(simd, &g_plane[ne_i..ne_i + n]);
                let g_sw = S::f32s::from_slice(simd, &g_plane[sw_i..sw_i + n]);
                let g_se = S::f32s::from_slice(simd, &g_plane[se_i..se_i + n]);

                let nw_se = (c_nw - c_se).abs();
                let ne_sw = (c_ne - c_sw).abs();
                let nw_grad = eps
                    + nw_se
                    + (c_nw - S::f32s::from_slice(simd, &plane[idx - t3 - 3..idx - t3 - 3 + n]))
                        .abs()
                    + (g_c - S::f32s::from_slice(simd, &g_plane[idx - t2 - 2..idx - t2 - 2 + n]))
                        .abs();
                let ne_grad = eps
                    + ne_sw
                    + (c_ne - S::f32s::from_slice(simd, &plane[idx - t3 + 3..idx - t3 + 3 + n]))
                        .abs()
                    + (g_c - S::f32s::from_slice(simd, &g_plane[idx - t2 + 2..idx - t2 + 2 + n]))
                        .abs();
                let sw_grad = eps
                    + ne_sw
                    + (c_sw - S::f32s::from_slice(simd, &plane[idx + t3 - 3..idx + t3 - 3 + n]))
                        .abs()
                    + (g_c - S::f32s::from_slice(simd, &g_plane[idx + t2 - 2..idx + t2 - 2 + n]))
                        .abs();
                let se_grad = eps
                    + nw_se
                    + (c_se - S::f32s::from_slice(simd, &plane[idx + t3 + 3..idx + t3 + 3 + n]))
                        .abs()
                    + (g_c - S::f32s::from_slice(simd, &g_plane[idx + t2 + 2..idx + t2 + 2 + n]))
                        .abs();

                let nw_est = c_nw - g_nw;
                let ne_est = c_ne - g_ne;
                let sw_est = c_sw - g_sw;
                let se_est = c_se - g_se;
                let p_est = (nw_grad * se_est + se_grad * nw_est) / (nw_grad + se_grad);
                let q_est = (ne_grad * sw_est + sw_grad * ne_est) / (ne_grad + sw_grad);
                let new_c = g_c + disc * (q_est - p_est) + p_est;
                let old_c = S::f32s::from_slice(simd, &plane[idx..idx + n]);
                rb_mask
                    .select(new_c, old_c)
                    .store_slice(&mut plane[idx..idx + n]);
                col += n;
            }
            if col < col_end {
                let start_col = if ((col & 1) != 0) == rb_odd {
                    col
                } else {
                    col + 1
                };
                for c in (start_col..col_end).step_by(2) {
                    let idx = off + c;
                    let nw_i = idx - tile_size - 1;
                    let ne_i = idx - tile_size + 1;
                    let sw_i = idx + tile_size - 1;
                    let se_i = idx + tile_size + 1;
                    let pq_c = pq[idx];
                    let pq_n = 0.25 * (pq[nw_i] + pq[ne_i] + pq[sw_i] + pq[se_i]);
                    let disc = if (0.5 - pq_c).abs() < (0.5 - pq_n).abs() {
                        pq_n
                    } else {
                        pq_c
                    }
                    .clamp(0.0, 1.0);
                    let nw_grad = eps_s
                        + (plane[nw_i] - plane[se_i]).abs()
                        + (plane[nw_i] - plane[idx - t3 - 3]).abs()
                        + (g_plane[idx] - g_plane[idx - t2 - 2]).abs();
                    let ne_grad = eps_s
                        + (plane[ne_i] - plane[sw_i]).abs()
                        + (plane[ne_i] - plane[idx - t3 + 3]).abs()
                        + (g_plane[idx] - g_plane[idx - t2 + 2]).abs();
                    let sw_grad = eps_s
                        + (plane[ne_i] - plane[sw_i]).abs()
                        + (plane[sw_i] - plane[idx + t3 - 3]).abs()
                        + (g_plane[idx] - g_plane[idx + t2 - 2]).abs();
                    let se_grad = eps_s
                        + (plane[nw_i] - plane[se_i]).abs()
                        + (plane[se_i] - plane[idx + t3 + 3]).abs()
                        + (g_plane[idx] - g_plane[idx + t2 + 2]).abs();
                    let nw_est = plane[nw_i] - g_plane[nw_i];
                    let ne_est = plane[ne_i] - g_plane[ne_i];
                    let sw_est = plane[sw_i] - g_plane[sw_i];
                    let se_est = plane[se_i] - g_plane[se_i];
                    let p_est = (nw_grad * se_est + se_grad * nw_est) / (nw_grad + se_grad);
                    let q_est = (ne_grad * sw_est + sw_grad * ne_est) / (ne_grad + sw_grad);
                    plane[idx] = g_plane[idx] + disc * (q_est - p_est) + p_est;
                }
            }
        }

        // Pass 7: R and B at Green sites
        for row in 4..tile_rows.saturating_sub(4) {
            let global_y = row_start + row;
            let g_odd = (pattern
                .channel_at((col_start + 1) as u32, global_y as u32)
                .index()
                & 1)
                != 0;
            let g_mask = if g_odd { mask_odd } else { mask_even };
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(4);
            let mut col = 4;
            while col + n <= col_end {
                let idx = off + col;
                let central = S::f32s::from_slice(simd, &vh[idx..idx + n]);
                let neighbours = quarter
                    * (S::f32s::from_slice(
                        simd,
                        &vh[idx - tile_size - 1..idx - tile_size - 1 + n],
                    ) + S::f32s::from_slice(
                        simd,
                        &vh[idx - tile_size + 1..idx - tile_size + 1 + n],
                    ) + S::f32s::from_slice(
                        simd,
                        &vh[idx + tile_size - 1..idx + tile_size - 1 + n],
                    ) + S::f32s::from_slice(
                        simd,
                        &vh[idx + tile_size + 1..idx + tile_size + 1 + n],
                    ));
                let use_n = (half - central).abs().simd_lt((half - neighbours).abs());
                let disc = use_n.select(neighbours, central).max(zero).min(one);

                let g_c = S::f32s::from_slice(simd, &g_plane[idx..idx + n]);
                let g_n = S::f32s::from_slice(simd, &g_plane[idx - tile_size..idx - tile_size + n]);
                let g_s = S::f32s::from_slice(simd, &g_plane[idx + tile_size..idx + tile_size + n]);
                let g_w = S::f32s::from_slice(simd, &g_plane[idx - 1..idx - 1 + n]);
                let g_e = S::f32s::from_slice(simd, &g_plane[idx + 1..idx + 1 + n]);

                let north =
                    eps + (g_c - S::f32s::from_slice(simd, &g_plane[idx - t2..idx - t2 + n])).abs();
                let south =
                    eps + (g_c - S::f32s::from_slice(simd, &g_plane[idx + t2..idx + t2 + n])).abs();
                let west =
                    eps + (g_c - S::f32s::from_slice(simd, &g_plane[idx - 2..idx - 2 + n])).abs();
                let east =
                    eps + (g_c - S::f32s::from_slice(simd, &g_plane[idx + 2..idx + 2 + n])).abs();

                // R plane
                {
                    let c_n =
                        S::f32s::from_slice(simd, &r_plane[idx - tile_size..idx - tile_size + n]);
                    let c_s =
                        S::f32s::from_slice(simd, &r_plane[idx + tile_size..idx + tile_size + n]);
                    let c_w = S::f32s::from_slice(simd, &r_plane[idx - 1..idx - 1 + n]);
                    let c_e = S::f32s::from_slice(simd, &r_plane[idx + 1..idx + 1 + n]);
                    let ns = (c_n - c_s).abs();
                    let ew = (c_w - c_e).abs();
                    let ng = north
                        + ns
                        + (c_n - S::f32s::from_slice(simd, &r_plane[idx - t3..idx - t3 + n])).abs();
                    let sg = south
                        + ns
                        + (c_s - S::f32s::from_slice(simd, &r_plane[idx + t3..idx + t3 + n])).abs();
                    let wg = west
                        + ew
                        + (c_w - S::f32s::from_slice(simd, &r_plane[idx - 3..idx - 3 + n])).abs();
                    let eg = east
                        + ew
                        + (c_e - S::f32s::from_slice(simd, &r_plane[idx + 3..idx + 3 + n])).abs();
                    let vert = (ng * (c_s - g_s) + sg * (c_n - g_n)) / (ng + sg);
                    let horiz = (eg * (c_w - g_w) + wg * (c_e - g_e)) / (eg + wg);
                    let new_r = g_c + disc * (horiz - vert) + vert;
                    let old_r = S::f32s::from_slice(simd, &r_plane[idx..idx + n]);
                    g_mask
                        .select(new_r, old_r)
                        .store_slice(&mut r_plane[idx..idx + n]);
                }
                // B plane
                {
                    let c_n =
                        S::f32s::from_slice(simd, &b_plane[idx - tile_size..idx - tile_size + n]);
                    let c_s =
                        S::f32s::from_slice(simd, &b_plane[idx + tile_size..idx + tile_size + n]);
                    let c_w = S::f32s::from_slice(simd, &b_plane[idx - 1..idx - 1 + n]);
                    let c_e = S::f32s::from_slice(simd, &b_plane[idx + 1..idx + 1 + n]);
                    let ns = (c_n - c_s).abs();
                    let ew = (c_w - c_e).abs();
                    let ng = north
                        + ns
                        + (c_n - S::f32s::from_slice(simd, &b_plane[idx - t3..idx - t3 + n])).abs();
                    let sg = south
                        + ns
                        + (c_s - S::f32s::from_slice(simd, &b_plane[idx + t3..idx + t3 + n])).abs();
                    let wg = west
                        + ew
                        + (c_w - S::f32s::from_slice(simd, &b_plane[idx - 3..idx - 3 + n])).abs();
                    let eg = east
                        + ew
                        + (c_e - S::f32s::from_slice(simd, &b_plane[idx + 3..idx + 3 + n])).abs();
                    let vert = (ng * (c_s - g_s) + sg * (c_n - g_n)) / (ng + sg);
                    let horiz = (eg * (c_w - g_w) + wg * (c_e - g_e)) / (eg + wg);
                    let new_b = g_c + disc * (horiz - vert) + vert;
                    let old_b = S::f32s::from_slice(simd, &b_plane[idx..idx + n]);
                    g_mask
                        .select(new_b, old_b)
                        .store_slice(&mut b_plane[idx..idx + n]);
                }
                col += n;
            }
            if col < col_end {
                let start_col = if ((col & 1) != 0) == g_odd {
                    col
                } else {
                    col + 1
                };
                for c in (start_col..col_end).step_by(2) {
                    let idx = off + c;
                    let central = vh[idx];
                    let neighbours = 0.25
                        * (vh[idx - tile_size - 1]
                            + vh[idx - tile_size + 1]
                            + vh[idx + tile_size - 1]
                            + vh[idx + tile_size + 1]);
                    let disc = if (0.5 - central).abs() < (0.5 - neighbours).abs() {
                        neighbours
                    } else {
                        central
                    }
                    .clamp(0.0, 1.0);
                    let green = g_plane[idx];
                    let north = eps_s + (green - g_plane[idx - t2]).abs();
                    let south = eps_s + (green - g_plane[idx + t2]).abs();
                    let west = eps_s + (green - g_plane[idx - 2]).abs();
                    let east = eps_s + (green - g_plane[idx + 2]).abs();
                    for plane in [&mut *r_plane, &mut *b_plane] {
                        let ns = (plane[idx - tile_size] - plane[idx + tile_size]).abs();
                        let ew = (plane[idx - 1] - plane[idx + 1]).abs();
                        let ng = north + ns + (plane[idx - tile_size] - plane[idx - t3]).abs();
                        let sg = south + ns + (plane[idx + tile_size] - plane[idx + t3]).abs();
                        let wg = west + ew + (plane[idx - 1] - plane[idx - 3]).abs();
                        let eg = east + ew + (plane[idx + 1] - plane[idx + 3]).abs();
                        let vert = (ng * (plane[idx + tile_size] - g_plane[idx + tile_size])
                            + sg * (plane[idx - tile_size] - g_plane[idx - tile_size]))
                            / (ng + sg);
                        let horiz = (eg * (plane[idx - 1] - g_plane[idx - 1])
                            + wg * (plane[idx + 1] - g_plane[idx + 1]))
                            / (eg + wg);
                        plane[idx] = green + disc * (horiz - vert) + vert;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_tile_body_f32(
        raw: &[f32],
        width: usize,
        pattern: BayerPattern,
        tile_size: usize,
        row_start: usize,
        col_start: usize,
        tile_rows: usize,
        tile_cols: usize,
        inv_scale: f32,
        cfa: &mut [f32],
        vh: &mut [f32],
        lpf: &mut [f32],
        pq: &mut [f32],
        p_hpf: &mut [f32],
        q_hpf: &mut [f32],
        r_plane: &mut [f32],
        g_plane: &mut [f32],
        b_plane: &mut [f32],
        vertical_hp: &mut [f32],
        horizontal_hp: &mut [f32],
    ) {
        dispatch!(Level::new(), simd => process_tile_body_f32_impl(
            simd, raw, width, pattern, tile_size, row_start, col_start, tile_rows, tile_cols,
            inv_scale, cfa, vh, lpf, pq, p_hpf, q_hpf, r_plane, g_plane, b_plane,
            vertical_hp, horizontal_hp,
        ));
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn process_tile_body_f64_impl<S: Simd>(
        simd: S,
        raw: &[f64],
        width: usize,
        pattern: BayerPattern,
        tile_size: usize,
        row_start: usize,
        col_start: usize,
        tile_rows: usize,
        tile_cols: usize,
        inv_scale: f64,
        cfa: &mut [f64],
        vh: &mut [f64],
        lpf: &mut [f64],
        pq: &mut [f64],
        p_hpf: &mut [f64],
        q_hpf: &mut [f64],
        r_plane: &mut [f64],
        g_plane: &mut [f64],
        b_plane: &mut [f64],
        vertical_hp: &mut [f64],
        horizontal_hp: &mut [f64],
    ) {
        let n = S::f64s::LEN;
        let eps_s = f64::EPSILON;
        let epssq_s = eps_s * eps_s;
        let eps = S::f64s::splat(simd, eps_s);
        let epssq = S::f64s::splat(simd, epssq_s);
        let half = S::f64s::splat(simd, 0.5);
        let quarter = S::f64s::splat(simd, 0.25);
        let eighth = S::f64s::splat(simd, 0.125);
        let three = S::f64s::splat(simd, 3.0);
        let six = S::f64s::splat(simd, 6.0);
        let zero = S::f64s::splat(simd, 0.0);
        let one = S::f64s::splat(simd, 1.0);
        let v_inv = S::f64s::splat(simd, inv_scale);

        let even_vals = [1.0_f64, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
        let mask_even = S::f64s::from_slice(simd, &even_vals[..n]).simd_gt(half);
        let mask_odd = !mask_even;

        for row in 0..tile_rows {
            let global_y = row_start + row;
            let raw_row =
                &raw[global_y * width + col_start..global_y * width + col_start + tile_cols];
            let off = row * tile_size;
            let row_is_r = matches!(
                pattern.channel_at(col_start as u32, global_y as u32),
                BayerChannel::R | BayerChannel::GRedRow
            );
            let chroma = if row_is_r {
                &mut *r_plane
            } else {
                &mut *b_plane
            };
            let mut col = 0;
            while col + n <= tile_cols {
                let v = S::f64s::from_slice(simd, &raw_row[col..col + n]) * v_inv;
                v.store_slice(&mut cfa[off + col..off + col + n]);
                v.store_slice(&mut g_plane[off + col..off + col + n]);
                v.store_slice(&mut chroma[off + col..off + col + n]);
                col += n;
            }
            while col < tile_cols {
                let v = raw_row[col] * inv_scale;
                cfa[off + col] = v;
                g_plane[off + col] = v;
                chroma[off + col] = v;
                col += 1;
            }
        }

        let vhp_stride = tile_size - 8;
        let t2 = 2 * tile_size;
        let t3 = 3 * tile_size;
        let t4 = 4 * tile_size;

        for row in 3..tile_rows.saturating_sub(3).min(5) {
            let base = (row - 3) * vhp_stride;
            let off = row * tile_size;
            let mut col = 4;
            let col_end = tile_cols.saturating_sub(4);
            while col + n <= col_end {
                let idx = off + col;
                let c0 = S::f64s::from_slice(simd, &cfa[idx..idx + n]);
                let m1 = S::f64s::from_slice(simd, &cfa[idx - tile_size..idx - tile_size + n]);
                let p1 = S::f64s::from_slice(simd, &cfa[idx + tile_size..idx + tile_size + n]);
                let m2 = S::f64s::from_slice(simd, &cfa[idx - t2..idx - t2 + n]);
                let p2 = S::f64s::from_slice(simd, &cfa[idx + t2..idx + t2 + n]);
                let m3 = S::f64s::from_slice(simd, &cfa[idx - t3..idx - t3 + n]);
                let p3 = S::f64s::from_slice(simd, &cfa[idx + t3..idx + t3 + n]);
                let hp = (m3 - m1 - p1 + p3) - three * (m2 + p2) + six * c0;
                (hp * hp).store_slice(&mut vertical_hp[base + col - 4..base + col - 4 + n]);
                col += n;
            }
            while col < col_end {
                let idx = off + col;
                let hp = (cfa[idx - t3] - cfa[idx - tile_size] - cfa[idx + tile_size]
                    + cfa[idx + t3])
                    - 3.0 * (cfa[idx - t2] + cfa[idx + t2])
                    + 6.0 * cfa[idx];
                vertical_hp[base + col - 4] = hp * hp;
                col += 1;
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            let off = row * tile_size;
            let h_end = tile_cols.saturating_sub(3);
            let mut col = 3;
            while col + n <= h_end {
                let idx = off + col;
                let c0 = S::f64s::from_slice(simd, &cfa[idx..idx + n]);
                let m1 = S::f64s::from_slice(simd, &cfa[idx - 1..idx - 1 + n]);
                let p1 = S::f64s::from_slice(simd, &cfa[idx + 1..idx + 1 + n]);
                let m2 = S::f64s::from_slice(simd, &cfa[idx - 2..idx - 2 + n]);
                let p2 = S::f64s::from_slice(simd, &cfa[idx + 2..idx + 2 + n]);
                let m3 = S::f64s::from_slice(simd, &cfa[idx - 3..idx - 3 + n]);
                let p3 = S::f64s::from_slice(simd, &cfa[idx + 3..idx + 3 + n]);
                let hp = (m3 - m1 - p1 + p3) - three * (m2 + p2) + six * c0;
                (hp * hp).store_slice(&mut horizontal_hp[col - 3..col - 3 + n]);
                col += n;
            }
            while col < h_end {
                let idx = off + col;
                let hp = (cfa[idx - 3] - cfa[idx - 1] - cfa[idx + 1] + cfa[idx + 3])
                    - 3.0 * (cfa[idx - 2] + cfa[idx + 2])
                    + 6.0 * cfa[idx];
                horizontal_hp[col - 3] = hp * hp;
                col += 1;
            }

            let col_end = tile_cols.saturating_sub(4);
            let next_off = (row + 1) * tile_size;
            let slot = (row + 1 - 3) % 3 * vhp_stride;
            col = 4;
            while col + n <= col_end {
                let idx = next_off + col;
                let c0 = S::f64s::from_slice(simd, &cfa[idx..idx + n]);
                let m1 = S::f64s::from_slice(simd, &cfa[idx - tile_size..idx - tile_size + n]);
                let p1 = S::f64s::from_slice(simd, &cfa[idx + tile_size..idx + tile_size + n]);
                let m2 = S::f64s::from_slice(simd, &cfa[idx - t2..idx - t2 + n]);
                let p2 = S::f64s::from_slice(simd, &cfa[idx + t2..idx + t2 + n]);
                let m3 = S::f64s::from_slice(simd, &cfa[idx - t3..idx - t3 + n]);
                let p3 = S::f64s::from_slice(simd, &cfa[idx + t3..idx + t3 + n]);
                let hp = (m3 - m1 - p1 + p3) - three * (m2 + p2) + six * c0;
                (hp * hp).store_slice(&mut vertical_hp[slot + col - 4..slot + col - 4 + n]);
                col += n;
            }
            while col < col_end {
                let idx = next_off + col;
                let hp = (cfa[idx - t3] - cfa[idx - tile_size] - cfa[idx + tile_size]
                    + cfa[idx + t3])
                    - 3.0 * (cfa[idx - t2] + cfa[idx + t2])
                    + 6.0 * cfa[idx];
                vertical_hp[slot + col - 4] = hp * hp;
                col += 1;
            }

            let v0 = (row - 4) % 3 * vhp_stride;
            let v1 = (row - 3) % 3 * vhp_stride;
            let v2 = (row - 2) % 3 * vhp_stride;
            col = 4;
            while col + n <= col_end {
                let c_off = col - 4;
                let sv = S::f64s::from_slice(simd, &vertical_hp[v0 + c_off..v0 + c_off + n])
                    + S::f64s::from_slice(simd, &vertical_hp[v1 + c_off..v1 + c_off + n])
                    + S::f64s::from_slice(simd, &vertical_hp[v2 + c_off..v2 + c_off + n]);
                let sh = S::f64s::from_slice(simd, &horizontal_hp[c_off..c_off + n])
                    + S::f64s::from_slice(simd, &horizontal_hp[c_off + 1..c_off + 1 + n])
                    + S::f64s::from_slice(simd, &horizontal_hp[c_off + 2..c_off + 2 + n]);
                let vertical = epssq.max(sv);
                let horizontal = epssq.max(sh);
                (vertical / (vertical + horizontal)).store_slice(&mut vh[off + col..off + col + n]);
                col += n;
            }
            while col < col_end {
                let c_off = col - 4;
                let vertical = epssq_s.max(
                    vertical_hp[v0 + c_off] + vertical_hp[v1 + c_off] + vertical_hp[v2 + c_off],
                );
                let horizontal = epssq_s.max(
                    horizontal_hp[c_off] + horizontal_hp[c_off + 1] + horizontal_hp[c_off + 2],
                );
                vh[off + col] = vertical / (vertical + horizontal);
                col += 1;
            }
        }

        for row in 2..tile_rows.saturating_sub(2) {
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(2);
            let mut col = 2;
            while col + n <= col_end {
                let idx = off + col;
                let c0 = S::f64s::from_slice(simd, &cfa[idx..idx + n]);
                let n1 = S::f64s::from_slice(simd, &cfa[idx - tile_size..idx - tile_size + n]);
                let s1 = S::f64s::from_slice(simd, &cfa[idx + tile_size..idx + tile_size + n]);
                let w1 = S::f64s::from_slice(simd, &cfa[idx - 1..idx - 1 + n]);
                let e1 = S::f64s::from_slice(simd, &cfa[idx + 1..idx + 1 + n]);
                let nw =
                    S::f64s::from_slice(simd, &cfa[idx - tile_size - 1..idx - tile_size - 1 + n]);
                let ne =
                    S::f64s::from_slice(simd, &cfa[idx - tile_size + 1..idx - tile_size + 1 + n]);
                let sw =
                    S::f64s::from_slice(simd, &cfa[idx + tile_size - 1..idx + tile_size - 1 + n]);
                let se =
                    S::f64s::from_slice(simd, &cfa[idx + tile_size + 1..idx + tile_size + 1 + n]);
                (c0 + half * (n1 + s1 + w1 + e1) + quarter * (nw + ne + sw + se))
                    .store_slice(&mut lpf[idx..idx + n]);
                col += n;
            }
            while col < col_end {
                let idx = off + col;
                lpf[idx] = cfa[idx]
                    + 0.5
                        * (cfa[idx - tile_size]
                            + cfa[idx + tile_size]
                            + cfa[idx - 1]
                            + cfa[idx + 1])
                    + 0.25
                        * (cfa[idx - tile_size - 1]
                            + cfa[idx - tile_size + 1]
                            + cfa[idx + tile_size - 1]
                            + cfa[idx + tile_size + 1]);
                col += 1;
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            let global_y = row_start + row;
            let rb_odd = (pattern
                .channel_at(col_start as u32, global_y as u32)
                .index()
                & 1)
                != 0;
            let rb_mask = if rb_odd { mask_odd } else { mask_even };
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(4);
            let mut col = 4;
            while col + n <= col_end {
                let idx = off + col;
                let center = S::f64s::from_slice(simd, &cfa[idx..idx + n]);
                let c_n1 = S::f64s::from_slice(simd, &cfa[idx - tile_size..idx - tile_size + n]);
                let c_s1 = S::f64s::from_slice(simd, &cfa[idx + tile_size..idx + tile_size + n]);
                let c_n2 = S::f64s::from_slice(simd, &cfa[idx - t2..idx - t2 + n]);
                let c_s2 = S::f64s::from_slice(simd, &cfa[idx + t2..idx + t2 + n]);
                let c_n3 = S::f64s::from_slice(simd, &cfa[idx - t3..idx - t3 + n]);
                let c_s3 = S::f64s::from_slice(simd, &cfa[idx + t3..idx + t3 + n]);
                let c_n4 = S::f64s::from_slice(simd, &cfa[idx - t4..idx - t4 + n]);
                let c_s4 = S::f64s::from_slice(simd, &cfa[idx + t4..idx + t4 + n]);

                let c_w1 = S::f64s::from_slice(simd, &cfa[idx - 1..idx - 1 + n]);
                let c_e1 = S::f64s::from_slice(simd, &cfa[idx + 1..idx + 1 + n]);
                let c_w2 = S::f64s::from_slice(simd, &cfa[idx - 2..idx - 2 + n]);
                let c_e2 = S::f64s::from_slice(simd, &cfa[idx + 2..idx + 2 + n]);
                let c_w3 = S::f64s::from_slice(simd, &cfa[idx - 3..idx - 3 + n]);
                let c_e3 = S::f64s::from_slice(simd, &cfa[idx + 3..idx + 3 + n]);
                let c_w4 = S::f64s::from_slice(simd, &cfa[idx - 4..idx - 4 + n]);
                let c_e4 = S::f64s::from_slice(simd, &cfa[idx + 4..idx + 4 + n]);

                let ns = (c_n1 - c_s1).abs();
                let ew = (c_w1 - c_e1).abs();
                let n_grad =
                    eps + ns + (center - c_n2).abs() + (c_n1 - c_n3).abs() + (c_n2 - c_n4).abs();
                let s_grad =
                    eps + ns + (center - c_s2).abs() + (c_s1 - c_s3).abs() + (c_s2 - c_s4).abs();
                let w_grad =
                    eps + ew + (center - c_w2).abs() + (c_w1 - c_w3).abs() + (c_w2 - c_w4).abs();
                let e_grad =
                    eps + ew + (center - c_e2).abs() + (c_e1 - c_e3).abs() + (c_e2 - c_e4).abs();

                let local_low = S::f64s::from_slice(simd, &lpf[idx..idx + n]);
                let l_n2 = S::f64s::from_slice(simd, &lpf[idx - t2..idx - t2 + n]);
                let l_s2 = S::f64s::from_slice(simd, &lpf[idx + t2..idx + t2 + n]);
                let l_w2 = S::f64s::from_slice(simd, &lpf[idx - 2..idx - 2 + n]);
                let l_e2 = S::f64s::from_slice(simd, &lpf[idx + 2..idx + 2 + n]);

                let north =
                    ratio_corrected_green_f64::<S>(c_n1, local_low, l_n2, eps, zero, eighth);
                let south =
                    ratio_corrected_green_f64::<S>(c_s1, local_low, l_s2, eps, zero, eighth);
                let west = ratio_corrected_green_f64::<S>(c_w1, local_low, l_w2, eps, zero, eighth);
                let east = ratio_corrected_green_f64::<S>(c_e1, local_low, l_e2, eps, zero, eighth);

                let vertical = (s_grad * north + n_grad * south) / (n_grad + s_grad);
                let horizontal = (w_grad * east + e_grad * west) / (e_grad + w_grad);

                let central = S::f64s::from_slice(simd, &vh[idx..idx + n]);
                let neighbours = quarter
                    * (S::f64s::from_slice(
                        simd,
                        &vh[idx - tile_size - 1..idx - tile_size - 1 + n],
                    ) + S::f64s::from_slice(
                        simd,
                        &vh[idx - tile_size + 1..idx - tile_size + 1 + n],
                    ) + S::f64s::from_slice(
                        simd,
                        &vh[idx + tile_size - 1..idx + tile_size - 1 + n],
                    ) + S::f64s::from_slice(
                        simd,
                        &vh[idx + tile_size + 1..idx + tile_size + 1 + n],
                    ));
                let use_n = (half - central).abs().simd_lt((half - neighbours).abs());
                let disc = use_n.select(neighbours, central).max(zero).min(one);
                let new_g = disc * (horizontal - vertical) + vertical;
                let old_g = S::f64s::from_slice(simd, &g_plane[idx..idx + n]);
                rb_mask
                    .select(new_g, old_g)
                    .store_slice(&mut g_plane[idx..idx + n]);
                col += n;
            }
            if col < col_end {
                let start_col = if ((col & 1) != 0) == rb_odd {
                    col
                } else {
                    col + 1
                };
                for c in (start_col..col_end).step_by(2) {
                    let idx = off + c;
                    let center = cfa[idx];
                    let n_grad = eps_s
                        + (cfa[idx - tile_size] - cfa[idx + tile_size]).abs()
                        + (center - cfa[idx - t2]).abs()
                        + (cfa[idx - tile_size] - cfa[idx - t3]).abs()
                        + (cfa[idx - t2] - cfa[idx - t4]).abs();
                    let s_grad = eps_s
                        + (cfa[idx + tile_size] - cfa[idx - tile_size]).abs()
                        + (center - cfa[idx + t2]).abs()
                        + (cfa[idx + tile_size] - cfa[idx + t3]).abs()
                        + (cfa[idx + t2] - cfa[idx + t4]).abs();
                    let w_grad = eps_s
                        + (cfa[idx - 1] - cfa[idx + 1]).abs()
                        + (center - cfa[idx - 2]).abs()
                        + (cfa[idx - 1] - cfa[idx - 3]).abs()
                        + (cfa[idx - 2] - cfa[idx - 4]).abs();
                    let e_grad = eps_s
                        + (cfa[idx + 1] - cfa[idx - 1]).abs()
                        + (center - cfa[idx + 2]).abs()
                        + (cfa[idx + 1] - cfa[idx + 3]).abs()
                        + (cfa[idx + 2] - cfa[idx + 4]).abs();
                    let local_low = lpf[idx];
                    let north = ratio_corrected_green_f64_scalar(
                        cfa[idx - tile_size],
                        local_low,
                        lpf[idx - t2],
                        eps_s,
                    );
                    let south = ratio_corrected_green_f64_scalar(
                        cfa[idx + tile_size],
                        local_low,
                        lpf[idx + t2],
                        eps_s,
                    );
                    let west = ratio_corrected_green_f64_scalar(
                        cfa[idx - 1],
                        local_low,
                        lpf[idx - 2],
                        eps_s,
                    );
                    let east = ratio_corrected_green_f64_scalar(
                        cfa[idx + 1],
                        local_low,
                        lpf[idx + 2],
                        eps_s,
                    );
                    let vertical = (s_grad * north + n_grad * south) / (n_grad + s_grad);
                    let horizontal = (w_grad * east + e_grad * west) / (e_grad + w_grad);
                    let central = vh[idx];
                    let neighbours = 0.25
                        * (vh[idx - tile_size - 1]
                            + vh[idx - tile_size + 1]
                            + vh[idx + tile_size - 1]
                            + vh[idx + tile_size + 1]);
                    let disc = if (0.5 - central).abs() < (0.5 - neighbours).abs() {
                        neighbours
                    } else {
                        central
                    }
                    .clamp(0.0, 1.0);
                    g_plane[idx] = disc * (horizontal - vertical) + vertical;
                }
            }
        }

        for row in 3..tile_rows.saturating_sub(3) {
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(3);
            let mut col = 3;
            while col + n <= col_end {
                let idx = off + col;
                let c0 = S::f64s::from_slice(simd, &cfa[idx..idx + n]);
                let nw1 =
                    S::f64s::from_slice(simd, &cfa[idx - tile_size - 1..idx - tile_size - 1 + n]);
                let se1 =
                    S::f64s::from_slice(simd, &cfa[idx + tile_size + 1..idx + tile_size + 1 + n]);
                let nw2 = S::f64s::from_slice(simd, &cfa[idx - t2 - 2..idx - t2 - 2 + n]);
                let se2 = S::f64s::from_slice(simd, &cfa[idx + t2 + 2..idx + t2 + 2 + n]);
                let nw3 = S::f64s::from_slice(simd, &cfa[idx - t3 - 3..idx - t3 - 3 + n]);
                let se3 = S::f64s::from_slice(simd, &cfa[idx + t3 + 3..idx + t3 + 3 + n]);
                let p = (nw3 - nw1 - se1 + se3) - three * (nw2 + se2) + six * c0;
                (p * p).store_slice(&mut p_hpf[idx..idx + n]);

                let ne1 =
                    S::f64s::from_slice(simd, &cfa[idx - tile_size + 1..idx - tile_size + 1 + n]);
                let sw1 =
                    S::f64s::from_slice(simd, &cfa[idx + tile_size - 1..idx + tile_size - 1 + n]);
                let ne2 = S::f64s::from_slice(simd, &cfa[idx - t2 + 2..idx - t2 + 2 + n]);
                let sw2 = S::f64s::from_slice(simd, &cfa[idx + t2 - 2..idx + t2 - 2 + n]);
                let ne3 = S::f64s::from_slice(simd, &cfa[idx - t3 + 3..idx - t3 + 3 + n]);
                let sw3 = S::f64s::from_slice(simd, &cfa[idx + t3 - 3..idx + t3 - 3 + n]);
                let q = (ne3 - ne1 - sw1 + sw3) - three * (ne2 + sw2) + six * c0;
                (q * q).store_slice(&mut q_hpf[idx..idx + n]);
                col += n;
            }
            while col < col_end {
                let idx = off + col;
                let p = (cfa[idx - t3 - 3] - cfa[idx - tile_size - 1] - cfa[idx + tile_size + 1]
                    + cfa[idx + t3 + 3])
                    - 3.0 * (cfa[idx - t2 - 2] + cfa[idx + t2 + 2])
                    + 6.0 * cfa[idx];
                p_hpf[idx] = p * p;
                let q = (cfa[idx - t3 + 3] - cfa[idx - tile_size + 1] - cfa[idx + tile_size - 1]
                    + cfa[idx + t3 - 3])
                    - 3.0 * (cfa[idx - t2 + 2] + cfa[idx + t2 - 2])
                    + 6.0 * cfa[idx];
                q_hpf[idx] = q * q;
                col += 1;
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(4);
            let mut col = 4;
            while col + n <= col_end {
                let idx = off + col;
                let p_stat = epssq.max(
                    S::f64s::from_slice(simd, &p_hpf[idx - tile_size - 1..idx - tile_size - 1 + n])
                        + S::f64s::from_slice(simd, &p_hpf[idx..idx + n])
                        + S::f64s::from_slice(
                            simd,
                            &p_hpf[idx + tile_size + 1..idx + tile_size + 1 + n],
                        ),
                );
                let q_stat = epssq.max(
                    S::f64s::from_slice(simd, &q_hpf[idx - tile_size + 1..idx - tile_size + 1 + n])
                        + S::f64s::from_slice(simd, &q_hpf[idx..idx + n])
                        + S::f64s::from_slice(
                            simd,
                            &q_hpf[idx + tile_size - 1..idx + tile_size - 1 + n],
                        ),
                );
                (p_stat / (p_stat + q_stat)).store_slice(&mut pq[idx..idx + n]);
                col += n;
            }
            while col < col_end {
                let idx = off + col;
                let p_stat = epssq_s
                    .max(p_hpf[idx - tile_size - 1] + p_hpf[idx] + p_hpf[idx + tile_size + 1]);
                let q_stat = epssq_s
                    .max(q_hpf[idx - tile_size + 1] + q_hpf[idx] + q_hpf[idx + tile_size - 1]);
                pq[idx] = p_stat / (p_stat + q_stat);
                col += 1;
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            let global_y = row_start + row;
            let ch_start = pattern.channel_at(col_start as u32, global_y as u32);
            let rb_odd = (ch_start.index() & 1) != 0;
            let rb_mask = if rb_odd { mask_odd } else { mask_even };
            let row_is_r = matches!(ch_start, BayerChannel::R | BayerChannel::GRedRow);
            let plane = if row_is_r {
                &mut *b_plane
            } else {
                &mut *r_plane
            };
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(4);
            let mut col = 4;
            while col + n <= col_end {
                let idx = off + col;
                let nw_i = idx - tile_size - 1;
                let ne_i = idx - tile_size + 1;
                let sw_i = idx + tile_size - 1;
                let se_i = idx + tile_size + 1;

                let pq_c = S::f64s::from_slice(simd, &pq[idx..idx + n]);
                let pq_n = quarter
                    * (S::f64s::from_slice(simd, &pq[nw_i..nw_i + n])
                        + S::f64s::from_slice(simd, &pq[ne_i..ne_i + n])
                        + S::f64s::from_slice(simd, &pq[sw_i..sw_i + n])
                        + S::f64s::from_slice(simd, &pq[se_i..se_i + n]));
                let use_n = (half - pq_c).abs().simd_lt((half - pq_n).abs());
                let disc = use_n.select(pq_n, pq_c).max(zero).min(one);

                let c_nw = S::f64s::from_slice(simd, &plane[nw_i..nw_i + n]);
                let c_ne = S::f64s::from_slice(simd, &plane[ne_i..ne_i + n]);
                let c_sw = S::f64s::from_slice(simd, &plane[sw_i..sw_i + n]);
                let c_se = S::f64s::from_slice(simd, &plane[se_i..se_i + n]);

                let g_c = S::f64s::from_slice(simd, &g_plane[idx..idx + n]);
                let g_nw = S::f64s::from_slice(simd, &g_plane[nw_i..nw_i + n]);
                let g_ne = S::f64s::from_slice(simd, &g_plane[ne_i..ne_i + n]);
                let g_sw = S::f64s::from_slice(simd, &g_plane[sw_i..sw_i + n]);
                let g_se = S::f64s::from_slice(simd, &g_plane[se_i..se_i + n]);

                let nw_se = (c_nw - c_se).abs();
                let ne_sw = (c_ne - c_sw).abs();
                let nw_grad = eps
                    + nw_se
                    + (c_nw - S::f64s::from_slice(simd, &plane[idx - t3 - 3..idx - t3 - 3 + n]))
                        .abs()
                    + (g_c - S::f64s::from_slice(simd, &g_plane[idx - t2 - 2..idx - t2 - 2 + n]))
                        .abs();
                let ne_grad = eps
                    + ne_sw
                    + (c_ne - S::f64s::from_slice(simd, &plane[idx - t3 + 3..idx - t3 + 3 + n]))
                        .abs()
                    + (g_c - S::f64s::from_slice(simd, &g_plane[idx - t2 + 2..idx - t2 + 2 + n]))
                        .abs();
                let sw_grad = eps
                    + ne_sw
                    + (c_sw - S::f64s::from_slice(simd, &plane[idx + t3 - 3..idx + t3 - 3 + n]))
                        .abs()
                    + (g_c - S::f64s::from_slice(simd, &g_plane[idx + t2 - 2..idx + t2 - 2 + n]))
                        .abs();
                let se_grad = eps
                    + nw_se
                    + (c_se - S::f64s::from_slice(simd, &plane[idx + t3 + 3..idx + t3 + 3 + n]))
                        .abs()
                    + (g_c - S::f64s::from_slice(simd, &g_plane[idx + t2 + 2..idx + t2 + 2 + n]))
                        .abs();

                let nw_est = c_nw - g_nw;
                let ne_est = c_ne - g_ne;
                let sw_est = c_sw - g_sw;
                let se_est = c_se - g_se;
                let p_est = (nw_grad * se_est + se_grad * nw_est) / (nw_grad + se_grad);
                let q_est = (ne_grad * sw_est + sw_grad * ne_est) / (ne_grad + sw_grad);
                let new_c = g_c + disc * (q_est - p_est) + p_est;
                let old_c = S::f64s::from_slice(simd, &plane[idx..idx + n]);
                rb_mask
                    .select(new_c, old_c)
                    .store_slice(&mut plane[idx..idx + n]);
                col += n;
            }
            if col < col_end {
                let start_col = if ((col & 1) != 0) == rb_odd {
                    col
                } else {
                    col + 1
                };
                for c in (start_col..col_end).step_by(2) {
                    let idx = off + c;
                    let nw_i = idx - tile_size - 1;
                    let ne_i = idx - tile_size + 1;
                    let sw_i = idx + tile_size - 1;
                    let se_i = idx + tile_size + 1;
                    let pq_c = pq[idx];
                    let pq_n = 0.25 * (pq[nw_i] + pq[ne_i] + pq[sw_i] + pq[se_i]);
                    let disc = if (0.5 - pq_c).abs() < (0.5 - pq_n).abs() {
                        pq_n
                    } else {
                        pq_c
                    }
                    .clamp(0.0, 1.0);
                    let nw_grad = eps_s
                        + (plane[nw_i] - plane[se_i]).abs()
                        + (plane[nw_i] - plane[idx - t3 - 3]).abs()
                        + (g_plane[idx] - g_plane[idx - t2 - 2]).abs();
                    let ne_grad = eps_s
                        + (plane[ne_i] - plane[sw_i]).abs()
                        + (plane[ne_i] - plane[idx - t3 + 3]).abs()
                        + (g_plane[idx] - g_plane[idx - t2 + 2]).abs();
                    let sw_grad = eps_s
                        + (plane[ne_i] - plane[sw_i]).abs()
                        + (plane[sw_i] - plane[idx + t3 - 3]).abs()
                        + (g_plane[idx] - g_plane[idx + t2 - 2]).abs();
                    let se_grad = eps_s
                        + (plane[nw_i] - plane[se_i]).abs()
                        + (plane[se_i] - plane[idx + t3 + 3]).abs()
                        + (g_plane[idx] - g_plane[idx + t2 + 2]).abs();
                    let nw_est = plane[nw_i] - g_plane[nw_i];
                    let ne_est = plane[ne_i] - g_plane[ne_i];
                    let sw_est = plane[sw_i] - g_plane[sw_i];
                    let se_est = plane[se_i] - g_plane[se_i];
                    let p_est = (nw_grad * se_est + se_grad * nw_est) / (nw_grad + se_grad);
                    let q_est = (ne_grad * sw_est + sw_grad * ne_est) / (ne_grad + sw_grad);
                    plane[idx] = g_plane[idx] + disc * (q_est - p_est) + p_est;
                }
            }
        }

        for row in 4..tile_rows.saturating_sub(4) {
            let global_y = row_start + row;
            let g_odd = (pattern
                .channel_at((col_start + 1) as u32, global_y as u32)
                .index()
                & 1)
                != 0;
            let g_mask = if g_odd { mask_odd } else { mask_even };
            let off = row * tile_size;
            let col_end = tile_cols.saturating_sub(4);
            let mut col = 4;
            while col + n <= col_end {
                let idx = off + col;
                let central = S::f64s::from_slice(simd, &vh[idx..idx + n]);
                let neighbours = quarter
                    * (S::f64s::from_slice(
                        simd,
                        &vh[idx - tile_size - 1..idx - tile_size - 1 + n],
                    ) + S::f64s::from_slice(
                        simd,
                        &vh[idx - tile_size + 1..idx - tile_size + 1 + n],
                    ) + S::f64s::from_slice(
                        simd,
                        &vh[idx + tile_size - 1..idx + tile_size - 1 + n],
                    ) + S::f64s::from_slice(
                        simd,
                        &vh[idx + tile_size + 1..idx + tile_size + 1 + n],
                    ));
                let use_n = (half - central).abs().simd_lt((half - neighbours).abs());
                let disc = use_n.select(neighbours, central).max(zero).min(one);

                let g_c = S::f64s::from_slice(simd, &g_plane[idx..idx + n]);
                let g_n = S::f64s::from_slice(simd, &g_plane[idx - tile_size..idx - tile_size + n]);
                let g_s = S::f64s::from_slice(simd, &g_plane[idx + tile_size..idx + tile_size + n]);
                let g_w = S::f64s::from_slice(simd, &g_plane[idx - 1..idx - 1 + n]);
                let g_e = S::f64s::from_slice(simd, &g_plane[idx + 1..idx + 1 + n]);

                let north =
                    eps + (g_c - S::f64s::from_slice(simd, &g_plane[idx - t2..idx - t2 + n])).abs();
                let south =
                    eps + (g_c - S::f64s::from_slice(simd, &g_plane[idx + t2..idx + t2 + n])).abs();
                let west =
                    eps + (g_c - S::f64s::from_slice(simd, &g_plane[idx - 2..idx - 2 + n])).abs();
                let east =
                    eps + (g_c - S::f64s::from_slice(simd, &g_plane[idx + 2..idx + 2 + n])).abs();

                {
                    let c_n =
                        S::f64s::from_slice(simd, &r_plane[idx - tile_size..idx - tile_size + n]);
                    let c_s =
                        S::f64s::from_slice(simd, &r_plane[idx + tile_size..idx + tile_size + n]);
                    let c_w = S::f64s::from_slice(simd, &r_plane[idx - 1..idx - 1 + n]);
                    let c_e = S::f64s::from_slice(simd, &r_plane[idx + 1..idx + 1 + n]);
                    let ns = (c_n - c_s).abs();
                    let ew = (c_w - c_e).abs();
                    let ng = north
                        + ns
                        + (c_n - S::f64s::from_slice(simd, &r_plane[idx - t3..idx - t3 + n])).abs();
                    let sg = south
                        + ns
                        + (c_s - S::f64s::from_slice(simd, &r_plane[idx + t3..idx + t3 + n])).abs();
                    let wg = west
                        + ew
                        + (c_w - S::f64s::from_slice(simd, &r_plane[idx - 3..idx - 3 + n])).abs();
                    let eg = east
                        + ew
                        + (c_e - S::f64s::from_slice(simd, &r_plane[idx + 3..idx + 3 + n])).abs();
                    let vert = (ng * (c_s - g_s) + sg * (c_n - g_n)) / (ng + sg);
                    let horiz = (eg * (c_w - g_w) + wg * (c_e - g_e)) / (eg + wg);
                    let new_r = g_c + disc * (horiz - vert) + vert;
                    let old_r = S::f64s::from_slice(simd, &r_plane[idx..idx + n]);
                    g_mask
                        .select(new_r, old_r)
                        .store_slice(&mut r_plane[idx..idx + n]);
                }
                {
                    let c_n =
                        S::f64s::from_slice(simd, &b_plane[idx - tile_size..idx - tile_size + n]);
                    let c_s =
                        S::f64s::from_slice(simd, &b_plane[idx + tile_size..idx + tile_size + n]);
                    let c_w = S::f64s::from_slice(simd, &b_plane[idx - 1..idx - 1 + n]);
                    let c_e = S::f64s::from_slice(simd, &b_plane[idx + 1..idx + 1 + n]);
                    let ns = (c_n - c_s).abs();
                    let ew = (c_w - c_e).abs();
                    let ng = north
                        + ns
                        + (c_n - S::f64s::from_slice(simd, &b_plane[idx - t3..idx - t3 + n])).abs();
                    let sg = south
                        + ns
                        + (c_s - S::f64s::from_slice(simd, &b_plane[idx + t3..idx + t3 + n])).abs();
                    let wg = west
                        + ew
                        + (c_w - S::f64s::from_slice(simd, &b_plane[idx - 3..idx - 3 + n])).abs();
                    let eg = east
                        + ew
                        + (c_e - S::f64s::from_slice(simd, &b_plane[idx + 3..idx + 3 + n])).abs();
                    let vert = (ng * (c_s - g_s) + sg * (c_n - g_n)) / (ng + sg);
                    let horiz = (eg * (c_w - g_w) + wg * (c_e - g_e)) / (eg + wg);
                    let new_b = g_c + disc * (horiz - vert) + vert;
                    let old_b = S::f64s::from_slice(simd, &b_plane[idx..idx + n]);
                    g_mask
                        .select(new_b, old_b)
                        .store_slice(&mut b_plane[idx..idx + n]);
                }
                col += n;
            }
            if col < col_end {
                let start_col = if ((col & 1) != 0) == g_odd {
                    col
                } else {
                    col + 1
                };
                for c in (start_col..col_end).step_by(2) {
                    let idx = off + c;
                    let central = vh[idx];
                    let neighbours = 0.25
                        * (vh[idx - tile_size - 1]
                            + vh[idx - tile_size + 1]
                            + vh[idx + tile_size - 1]
                            + vh[idx + tile_size + 1]);
                    let disc = if (0.5 - central).abs() < (0.5 - neighbours).abs() {
                        neighbours
                    } else {
                        central
                    }
                    .clamp(0.0, 1.0);
                    let green = g_plane[idx];
                    let north = eps_s + (green - g_plane[idx - t2]).abs();
                    let south = eps_s + (green - g_plane[idx + t2]).abs();
                    let west = eps_s + (green - g_plane[idx - 2]).abs();
                    let east = eps_s + (green - g_plane[idx + 2]).abs();
                    for plane in [&mut *r_plane, &mut *b_plane] {
                        let ns = (plane[idx - tile_size] - plane[idx + tile_size]).abs();
                        let ew = (plane[idx - 1] - plane[idx + 1]).abs();
                        let ng = north + ns + (plane[idx - tile_size] - plane[idx - t3]).abs();
                        let sg = south + ns + (plane[idx + tile_size] - plane[idx + t3]).abs();
                        let wg = west + ew + (plane[idx - 1] - plane[idx - 3]).abs();
                        let eg = east + ew + (plane[idx + 1] - plane[idx + 3]).abs();
                        let vert = (ng * (plane[idx + tile_size] - g_plane[idx + tile_size])
                            + sg * (plane[idx - tile_size] - g_plane[idx - tile_size]))
                            / (ng + sg);
                        let horiz = (eg * (plane[idx - 1] - g_plane[idx - 1])
                            + wg * (plane[idx + 1] - g_plane[idx + 1]))
                            / (eg + wg);
                        plane[idx] = green + disc * (horiz - vert) + vert;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_tile_body_f64(
        raw: &[f64],
        width: usize,
        pattern: BayerPattern,
        tile_size: usize,
        row_start: usize,
        col_start: usize,
        tile_rows: usize,
        tile_cols: usize,
        inv_scale: f64,
        cfa: &mut [f64],
        vh: &mut [f64],
        lpf: &mut [f64],
        pq: &mut [f64],
        p_hpf: &mut [f64],
        q_hpf: &mut [f64],
        r_plane: &mut [f64],
        g_plane: &mut [f64],
        b_plane: &mut [f64],
        vertical_hp: &mut [f64],
        horizontal_hp: &mut [f64],
    ) {
        dispatch!(Level::new(), simd => process_tile_body_f64_impl(
            simd, raw, width, pattern, tile_size, row_start, col_start, tile_rows, tile_cols,
            inv_scale, cfa, vh, lpf, pq, p_hpf, q_hpf, r_plane, g_plane, b_plane,
            vertical_hp, horizontal_hp,
        ));
    }

    #[inline(always)]
    fn fill_rcd_row_f32_impl<S: Simd>(
        simd: S,
        raw: &[f32],
        r_plane: &[f32],
        g_plane: &[f32],
        b_plane: &[f32],
        scale: f32,
        ch0: BayerChannel,
        out: &mut [f32],
    ) -> usize {
        let n = S::f32s::LEN;
        let len = raw.len();
        if len < n {
            return 0;
        }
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
        k
    }

    #[inline(always)]
    fn fill_rcd_row_f64_impl<S: Simd>(
        simd: S,
        raw: &[f64],
        r_plane: &[f64],
        g_plane: &[f64],
        b_plane: &[f64],
        scale: f64,
        ch0: BayerChannel,
        out: &mut [f64],
    ) -> usize {
        let n = S::f64s::LEN;
        let len = raw.len();
        if len < n {
            return 0;
        }
        let v_scale = S::f64s::splat(simd, scale);
        let even_vals = [1.0_f64, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
        let mask_even =
            S::f64s::from_slice(simd, &even_vals[..n]).simd_gt(S::f64s::splat(simd, 0.5));

        let mut r_buf = [0.0_f64; 8];
        let mut g_buf = [0.0_f64; 8];
        let mut b_buf = [0.0_f64; 8];

        let mut k = 0;
        while k + n <= len {
            let raw_v = S::f64s::from_slice(simd, &raw[k..k + n]);
            let r_s = S::f64s::from_slice(simd, &r_plane[k..k + n]) * v_scale;
            let g_s = S::f64s::from_slice(simd, &g_plane[k..k + n]) * v_scale;
            let b_s = S::f64s::from_slice(simd, &b_plane[k..k + n]) * v_scale;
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
        k
    }

    pub(super) fn fill_rcd_row_f32(
        raw: &[f32],
        r_plane: &[f32],
        g_plane: &[f32],
        b_plane: &[f32],
        scale: f32,
        ch0: BayerChannel,
        out: &mut [f32],
    ) -> usize {
        dispatch!(Level::new(), simd => fill_rcd_row_f32_impl(simd, raw, r_plane, g_plane, b_plane, scale, ch0, out))
    }

    pub(super) fn fill_rcd_row_f64(
        raw: &[f64],
        r_plane: &[f64],
        g_plane: &[f64],
        b_plane: &[f64],
        scale: f64,
        ch0: BayerChannel,
        out: &mut [f64],
    ) -> usize {
        dispatch!(Level::new(), simd => fill_rcd_row_f64_impl(simd, raw, r_plane, g_plane, b_plane, scale, ch0, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BayerChannel, BayerPattern};

    fn color(channel: BayerChannel) -> usize {
        match channel {
            BayerChannel::R => 0,
            BayerChannel::GRedRow | BayerChannel::GBlueRow => 1,
            BayerChannel::B => 2,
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

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn fixed_24x24_rggb_mosaic_matches_snapshot() -> mischief::Result<()> {
        let image: MonoImage<f32> = seeded_mosaic(24, 24, -0.5, 2.5);
        let output = DemosaicRcd.plan(&image, BayerPattern::RGGB)?.render()?;
        insta::assert_snapshot!(crate::demosaic::test_support::format_rgb_3dp(&output));
        Ok(())
    }

    #[test]
    fn uniform_and_colored_constants_are_preserved() -> mischief::Result<()> {
        for pattern in BayerPattern::ALL {
            for value in [-0.25_f32, 0.0_f32, 0.25_f32, 4.0_f32] {
                let image = MonoImage::from_raw(32, 32, vec![value; 32 * 32]).unwrap();
                let output = DemosaicRcd.plan(&image, pattern)?.render()?;
                assert!(
                    output
                        .as_raw()
                        .iter()
                        .all(|sample| (*sample - value).abs() < 1.0e-5),
                    "{pattern} failed at {value}"
                );
            }
            for value in [-0.25_f64, 0.0_f64, 1.0e4_f64] {
                let image = MonoImage::from_raw(32, 32, vec![value; 32 * 32]).unwrap();
                let output = DemosaicRcd.plan(&image, pattern)?.render()?;
                assert!(
                    output
                        .as_raw()
                        .iter()
                        .all(|sample| (*sample - value).abs() < 1.0e-11),
                    "{pattern} f64 failed at {value}"
                );
            }

            let colored = (0..32_u32)
                .flat_map(|y| {
                    (0..32_u32).map(move |x| match color(pattern.channel_at(x, y)) {
                        0 => -0.25_f64,
                        1 => 0.5_f64,
                        _ => 2.25_f64,
                    })
                })
                .collect();
            let image = MonoImage::from_raw(32, 32, colored).unwrap();
            let output = DemosaicRcd.plan(&image, pattern)?.render()?;
            for y in 0..32_u32 {
                for x in 0..32_u32 {
                    let px = output.get_pixel(x, y).0;
                    assert!((px[0] + 0.25).abs() < 1.0e-11, "{pattern} R at ({x},{y})");
                    assert!((px[1] - 0.5).abs() < 1.0e-11, "{pattern} G at ({x},{y})");
                    assert!((px[2] - 2.25).abs() < 1.0e-11, "{pattern} B at ({x},{y})");
                }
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
        let output = DemosaicRcd.plan(&image, BayerPattern::RGGB)?.render()?;
        for y in 0..height {
            for x in 0..width {
                for ch in output.get_pixel(x, y).0 {
                    assert!(ch.is_finite());
                }
            }
        }
        for y in MARGIN as u32..height - MARGIN as u32 {
            for x in MARGIN as u32..width - MARGIN as u32 {
                let expected = -0.25 + 0.5 * (x + y) as f64 / f64::from(width + height - 2);
                for ch in output.get_pixel(x, y).0 {
                    assert!(
                        (ch - expected).abs() < 5.0e-4,
                        "zero-crossing ramp at ({x},{y}): {ch} vs {expected}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn positive_scale_equivariance_holds_in_f32_and_f64() -> mischief::Result<()> {
        let base_f32: MonoImage<f32> = seeded_mosaic(32, 32, -0.5, 2.5);
        let base_out_f32 = DemosaicRcd.plan(&base_f32, BayerPattern::GBRG)?.render()?;
        for scale in [1.0e-4_f32, 1.0e-2, 1.0e2, 1.0e4, 1.0e12, 1.0e-12] {
            let scaled = MonoImage::from_raw(
                32,
                32,
                base_f32.as_raw().iter().map(|v| *v * scale).collect(),
            )
            .unwrap();
            let out = DemosaicRcd.plan(&scaled, BayerPattern::GBRG)?.render()?;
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

        let base_f64: MonoImage<f64> = seeded_mosaic(32, 32, -0.5, 2.5);
        let base_out_f64 = DemosaicRcd.plan(&base_f64, BayerPattern::GBRG)?.render()?;
        for scale in [1.0e-6_f64, 1.0e6] {
            let scaled = MonoImage::from_raw(
                32,
                32,
                base_f64.as_raw().iter().map(|v| *v * scale).collect(),
            )
            .unwrap();
            let out = DemosaicRcd.plan(&scaled, BayerPattern::GBRG)?.render()?;
            for (a, b) in out.as_raw().iter().zip(base_out_f64.as_raw()) {
                let expected = *b * scale;
                let tol = 1.0e-10 * expected.abs().max(scale);
                assert!(
                    (*a - expected).abs() <= tol,
                    "f64 scale {scale}: {a} vs {expected}"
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
            let out = DemosaicRcd.plan(&base, pattern)?.render()?;
            let out_h = DemosaicRcd.plan(&h_flip, h_pat)?.render()?;
            let out_v = DemosaicRcd.plan(&v_flip, v_pat)?.render()?;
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
    fn tile_size_options_are_consistent_and_validated() -> mischief::Result<()> {
        let image: MonoImage<f32> = seeded_mosaic(140, 140, -0.25, 2.0);
        let default_out = DemosaicRcd.plan(&image, BayerPattern::RGGB)?.render()?;
        for tile_size in [32_usize, 64] {
            let out = DemosaicRcd
                .plan_with_options(&image, BayerPattern::RGGB, RcdOptions { tile_size })?
                .render()?;
            assert_eq!(
                out, default_out,
                "tile_size={tile_size} differed from default"
            );
        }
        for bad in [0_usize, 20, 21, 113] {
            assert!(matches!(
                DemosaicRcd.plan_with_options(
                    &image,
                    BayerPattern::RGGB,
                    RcdOptions { tile_size: bad }
                ),
                Err(DemosaicError::InvalidInput(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn measured_bayer_samples_are_preserved() -> mischief::Result<()> {
        let samples = (0..1600)
            .map(|sample| sample as f64 / 1599.0)
            .collect::<Vec<_>>();
        let image = MonoImage::from_raw(40, 40, samples).unwrap();
        for pattern in BayerPattern::ALL {
            let output = DemosaicRcd.plan(&image, pattern)?.render()?;
            for y in 0..image.height() {
                for x in 0..image.width() {
                    let channel = color(pattern.channel_at(x, y));
                    assert_eq!(
                        output.get_pixel(x, y)[channel],
                        image.get_pixel(x, y)[0],
                        "{pattern} at ({x}, {y})"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn render_with_applies_post_op_in_place() -> mischief::Result<()> {
        let image = MonoImage::from_raw(40, 40, vec![0.25_f32; 40 * 40]).unwrap();
        let plan = DemosaicRcd.plan(&image, BayerPattern::GRBG)?;

        let output = plan.render_with(|row| {
            for sample in row {
                *sample *= 2.0;
            }
        })?;

        assert!(
            output
                .as_raw()
                .iter()
                .all(|sample| (*sample - 0.5).abs() < 1.0e-5)
        );
        Ok(())
    }

    #[test]
    fn small_images_fall_back_to_ppg() -> mischief::Result<()> {
        let image = MonoImage::from_raw(8, 8, vec![0.5_f32; 64]).unwrap();
        let rcd = DemosaicRcd.plan(&image, BayerPattern::RGGB)?.render()?;
        let ppg = DemosaicPpg.plan(&image, BayerPattern::RGGB)?.render()?;
        assert_eq!(rcd, ppg);
        Ok(())
    }
}
