//! Clean-room linear-light directional homogenization and Thomson-style
//! (DHT) Bayer demosaicing.
//!
//! Operates directly on signed, unclamped scene-linear 2x2 RGB Bayer mosaics
//! using per-image scale normalization, symmetric 7-tap directional costs with
//! Jacobi majority-vote refinement, sign-safe ratio / additive zero-crossing
//! green reconstruction, and inverse-gradient additive color-difference
//! red/blue reconstruction.
//!
//! See the [DHT reference notes](https://github.com/Glatzel/fornax/blob/main/docs/reference/demosaic/dht.md).

use generic_num::num;
use rayon::prelude::*;

use super::DhtOptions;
use super::buffer::channel;
use super::numerics::normalization_scale;
use super::protocol::{IDemosaicPlan, TileTarget, split_tile_targets, validate_rgb_dst_len};
use crate::error::DemosaicError;
use crate::{BayerPattern, MonoImage, RawFloat};

const BORDER: usize = 10;
const MIN_TILE_SIZE: usize = 2 * BORDER + 4;

const EPS: f64 = 1.0e-5;
const EPS_RATIO: f64 = 1.0e-6;
const HV_STRONG_RATIO: f64 = 2.0;
const DIAG_STRONG_RATIO: f64 = 1.4;

const HV_HOR: u8 = 1 << 0;
const HV_VER: u8 = 1 << 1;
const HV_STRONG: u8 = 1 << 2;
const HV_MASK: u8 = HV_HOR | HV_VER | HV_STRONG;

const DIAG_LURD: u8 = 1 << 3;
const DIAG_RULD: u8 = 1 << 4;
const DIAG_STRONG: u8 = 1 << 5;

pub struct DhtPlan<'a, T: RawFloat> {
    image: &'a MonoImage<T>,
    pattern: BayerPattern,
    options: DhtOptions,
}

impl<T> IDemosaicPlan<T> for DhtPlan<'_, T>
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
        render(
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
        render(
            self.image.as_raw(),
            width,
            height,
            self.pattern,
            self.options.tile_size,
            dst,
            |row_buf, row_len, out| write_segment(&mut row_buf[..row_len], out),
            |_| None,
        );
        Ok(())
    }
}

/// Clean-room linear-light DHT Bayer demosaicer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DemosaicDht;

impl DemosaicDht {
    /// Builds a DHT demosaic plan with default [`DhtOptions`].
    #[cfg(test)]
    pub fn plan<'a, T>(
        &self,
        image: &'a MonoImage<T>,
        pattern: BayerPattern,
    ) -> Result<DhtPlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        self.plan_with_options(image, pattern, DhtOptions::DEFAULT)
    }

    /// Builds a DHT demosaic plan with explicit [`DhtOptions`] and validates
    /// inputs.
    pub fn plan_with_options<'a, T>(
        &self,
        image: &'a MonoImage<T>,
        pattern: BayerPattern,
        options: DhtOptions,
    ) -> Result<DhtPlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        let width = image.width() as usize;
        let height = image.height() as usize;
        if width < 2 || height < 2 {
            return Err(DemosaicError::InvalidInput(
                "DHT requires an image at least 2x2".into(),
            ));
        }
        if options.tile_size < MIN_TILE_SIZE || !options.tile_size.is_multiple_of(2) {
            return Err(DemosaicError::InvalidInput(
                format!(
                    "DHT tile_size must be even and at least {MIN_TILE_SIZE}, got {}",
                    options.tile_size
                )
                .into(),
            ));
        }
        Ok(DhtPlan {
            image,
            pattern,
            options,
        })
    }
}

struct DhtScratch<T> {
    cfa: Vec<T>,
    r: Vec<T>,
    g: Vec<T>,
    b: Vec<T>,
    dir_a: Vec<u8>,
    dir_b: Vec<u8>,
    rx: Vec<usize>,
    row_buf: Vec<T>,
}

impl<T: RawFloat> DhtScratch<T> {
    fn new(tile_size: usize) -> Self {
        let len = tile_size * tile_size;
        Self {
            cfa: vec![T::zero(); len],
            r: vec![T::zero(); len],
            g: vec![T::zero(); len],
            b: vec![T::zero(); len],
            dir_a: vec![0; len],
            dir_b: vec![0; len],
            rx: vec![0; tile_size],
            row_buf: vec![T::zero(); tile_size * 3],
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render<T, Out: Send>(
    input: &[T],
    width: usize,
    height: usize,
    pattern: BayerPattern,
    tile_size: usize,
    dst: &mut [Out],
    emit_row: impl Fn(&mut [T], usize, &mut [Out]) + Sync,
    direct_row: impl Fn(&mut [Out]) -> Option<&mut [T]> + Sync,
) where
    T: RawFloat + Send + Sync,
{
    let scale = normalization_scale(input);
    let inv_scale = T::one() / scale;
    let core = tile_size - 2 * BORDER;
    let tiles_x = width.div_ceil(core);
    let tiles_y = height.div_ceil(core);
    let row_ranges: Vec<(usize, usize)> = (0..tiles_y)
        .map(|ty| (ty * core, ((ty + 1) * core).min(height)))
        .collect();
    let col_ranges: Vec<(usize, usize)> = (0..tiles_x)
        .map(|tx| (tx * core, ((tx + 1) * core).min(width)))
        .collect();
    let targets = split_tile_targets(dst, width, &row_ranges, &col_ranges);

    targets.into_par_iter().for_each_init(
        || DhtScratch::<T>::new(tile_size),
        |scratch, target| {
            process_tile(
                input,
                width,
                height,
                pattern,
                tile_size,
                target,
                scale,
                inv_scale,
                scratch,
                &emit_row,
                &direct_row,
            );
        },
    );
}

#[allow(
    clippy::too_many_arguments,
    reason = "tile worker coordinates and scale factors are explicit"
)]
fn process_tile<T, Out>(
    input: &[T],
    width: usize,
    height: usize,
    pattern: BayerPattern,
    tile_size: usize,
    mut target: TileTarget<'_, Out>,
    scale: T,
    inv_scale: T,
    scratch: &mut DhtScratch<T>,
    emit_row: &impl Fn(&mut [T], usize, &mut [Out]),
    direct_row: &impl Fn(&mut [Out]) -> Option<&mut [T]>,
) where
    T: RawFloat,
{
    let ts = tile_size;
    let x_tile = target.col_start;
    let y_tile = target.row_start;
    let core_w = target.col_end - x_tile;

    for (tc, rx_slot) in scratch.rx.iter_mut().enumerate().take(ts) {
        *rx_slot = reflect_index(x_tile as isize + tc as isize - BORDER as isize, width);
    }

    if let (
        Some(in_f32),
        Some(scale_f32),
        Some(inv_f32),
        Some(cfa_f32),
        Some(r_f32),
        Some(g_f32),
        Some(b_f32),
    ) = (
        crate::simd::try_cast_slice::<T, f32>(input),
        crate::simd::try_cast_slice::<T, f32>(std::slice::from_ref(&scale)),
        crate::simd::try_cast_slice::<T, f32>(std::slice::from_ref(&inv_scale)),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.cfa),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.r),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.g),
        crate::simd::try_cast_slice_mut::<T, f32>(&mut scratch.b),
    ) {
        dht_simd::process_tile_f32(
            in_f32,
            width,
            height,
            pattern,
            ts,
            x_tile,
            y_tile,
            inv_f32[0],
            &scratch.rx[..ts],
            cfa_f32,
            r_f32,
            g_f32,
            b_f32,
            &mut scratch.dir_a,
            &mut scratch.dir_b,
        );

        let row_len = core_w * 3;
        let row_buf = &mut scratch.row_buf;
        let sc = scale_f32[0];
        for (dy, dst_row) in target.rows.iter_mut().enumerate() {
            let y = y_tile + dy;
            let row_base = (BORDER + dy) * ts + BORDER;
            let input_row = &in_f32[y * width + x_tile..y * width + x_tile + core_w];
            let r_row = &r_f32[row_base..row_base + core_w];
            let g_row = &g_f32[row_base..row_base + core_w];
            let b_row = &b_f32[row_base..row_base + core_w];
            let ch0 = pattern.channel_at(x_tile as u32, y as u32);
            if let Some(out_t) = direct_row(dst_row) {
                let out_f32 = crate::simd::try_cast_slice_mut::<T, f32>(out_t).unwrap();
                dht_simd::write_dht_row_f32(input_row, r_row, g_row, b_row, sc, ch0, out_f32);
                emit_row(row_buf, row_len, dst_row);
            } else {
                let buf_f32 =
                    crate::simd::try_cast_slice_mut::<T, f32>(&mut row_buf[..row_len]).unwrap();
                dht_simd::write_dht_row_f32(input_row, r_row, g_row, b_row, sc, ch0, buf_f32);
                emit_row(row_buf, row_len, dst_row);
            }
        }
        return;
    }

    let rx = &scratch.rx[..ts];
    for tr in 0..ts {
        let ry = reflect_index(y_tile as isize + tr as isize - BORDER as isize, height) * width;
        let row_base = tr * ts;
        let row_is_r = matches!(
            pattern.channel_at(0, (tr & 1) as u32),
            crate::BayerChannel::R | crate::BayerChannel::GRedRow
        );
        let opp_plane = if row_is_r {
            &mut scratch.r
        } else {
            &mut scratch.b
        };
        for tc in 0..ts {
            let v = input[ry + rx[tc]] * inv_scale;
            let idx = row_base + tc;
            scratch.cfa[idx] = v;
            scratch.g[idx] = v;
            opp_plane[idx] = v;
        }
    }

    let eps: T = num!(EPS);
    let eps_ratio: T = num!(EPS_RATIO);
    let hv_strong: T = num!(HV_STRONG_RATIO);
    let diag_strong: T = num!(DIAG_STRONG_RATIO);
    let half: T = num!(0.5);

    // Stage 1: Symmetric 7-tap HV direction estimation (3..ts - 3).
    for r in 3..ts - 3 {
        let row_base = r * ts;
        for c in 3..ts - 3 {
            let idx = row_base + c;
            let f0 = scratch.cfa[idx];

            let vm1 = scratch.cfa[(r - 1) * ts + c];
            let vp1 = scratch.cfa[(r + 1) * ts + c];
            let vm2 = scratch.cfa[(r - 2) * ts + c];
            let vp2 = scratch.cfa[(r + 2) * ts + c];
            let vm3 = scratch.cfa[(r - 3) * ts + c];
            let vp3 = scratch.cfa[(r + 3) * ts + c];
            let dv_cd = ((vm1 - vp1) - half * (vm2 - vp2)).abs();
            let dv_c = ((f0 + f0) - (vm2 + vp2)).abs();
            let dv_g = ((vm1 + vp1) - (vm3 + vp3)).abs();
            let dv = (dv_cd + dv_cd) + dv_c + half * dv_g;

            let hm1 = scratch.cfa[row_base + c - 1];
            let hp1 = scratch.cfa[row_base + c + 1];
            let hm2 = scratch.cfa[row_base + c - 2];
            let hp2 = scratch.cfa[row_base + c + 2];
            let hm3 = scratch.cfa[row_base + c - 3];
            let hp3 = scratch.cfa[row_base + c + 3];
            let dh_cd = ((hm1 - hp1) - half * (hm2 - hp2)).abs();
            let dh_c = ((f0 + f0) - (hm2 + hp2)).abs();
            let dh_g = ((hm1 + hp1) - (hm3 + hp3)).abs();
            let dh = (dh_cd + dh_cd) + dh_c + half * dh_g;

            scratch.dir_a[idx] = if dh < dv {
                HV_HOR
                    | if dv > hv_strong * (dh + eps) {
                        HV_STRONG
                    } else {
                        0
                    }
            } else if dv < dh {
                HV_VER
                    | if dh > hv_strong * (dv + eps) {
                        HV_STRONG
                    } else {
                        0
                    }
            } else {
                0
            };
        }
    }

    // 3-pass out-of-place Jacobi HV majority-vote refinement.
    refine_hv_pass(&scratch.dir_a, &mut scratch.dir_b, ts, 4, false);
    refine_hv_pass(&scratch.dir_b, &mut scratch.dir_a, ts, 5, false);
    refine_hv_pass(&scratch.dir_a, &mut scratch.dir_b, ts, 6, true);

    // Stage 2: Sign-safe green reconstruction at R/B sites (6..ts - 6).
    for r in 6..ts - 6 {
        let row_base = r * ts;
        let start = 6 + (channel(pattern, 6, (r & 1) as u32) & 1);
        for c in (start..ts - 6).step_by(2) {
            let idx = row_base + c;
            let c0 = scratch.cfa[idx];
            let dir = scratch.dir_b[idx];
            let est = if dir & HV_VER != 0 {
                estimate_green_axis(
                    c0,
                    scratch.cfa[(r - 2) * ts + c],
                    scratch.cfa[(r + 2) * ts + c],
                    scratch.cfa[(r - 1) * ts + c],
                    scratch.cfa[(r + 1) * ts + c],
                    eps,
                    eps_ratio,
                )
            } else if dir & HV_HOR != 0 {
                estimate_green_axis(
                    c0,
                    scratch.cfa[row_base + c - 2],
                    scratch.cfa[row_base + c + 2],
                    scratch.cfa[row_base + c - 1],
                    scratch.cfa[row_base + c + 1],
                    eps,
                    eps_ratio,
                )
            } else {
                let est_v = estimate_green_axis(
                    c0,
                    scratch.cfa[(r - 2) * ts + c],
                    scratch.cfa[(r + 2) * ts + c],
                    scratch.cfa[(r - 1) * ts + c],
                    scratch.cfa[(r + 1) * ts + c],
                    eps,
                    eps_ratio,
                );
                let est_h = estimate_green_axis(
                    c0,
                    scratch.cfa[row_base + c - 2],
                    scratch.cfa[row_base + c + 2],
                    scratch.cfa[row_base + c - 1],
                    scratch.cfa[row_base + c + 1],
                    eps,
                    eps_ratio,
                );
                half * (est_v + est_h)
            };
            scratch.g[idx] = est;
        }
    }

    // Stage 3: Symmetric diagonal direction estimation (7..ts - 7).
    for r in 7..ts - 7 {
        let row_base = r * ts;
        let row_is_r = matches!(
            pattern.channel_at(0, (r & 1) as u32),
            crate::BayerChannel::R | crate::BayerChannel::GRedRow
        );
        let opp_plane = if row_is_r { &scratch.b } else { &scratch.r };
        for c in 7..ts - 7 {
            let idx = row_base + c;
            let known = channel(pattern, (c & 1) as u32, (r & 1) as u32);
            let g0 = scratch.g[idx];
            let nw = (r - 1) * ts + c - 1;
            let ne = (r - 1) * ts + c + 1;
            let sw = (r + 1) * ts + c - 1;
            let se = (r + 1) * ts + c + 1;

            let g_nw = scratch.g[nw];
            let g_ne = scratch.g[ne];
            let g_sw = scratch.g[sw];
            let g_se = scratch.g[se];

            let (dp, dq) = if known == 1 {
                let dp = ((g0 + g0) - (g_nw + g_se)).abs();
                let dq = ((g0 + g0) - (g_ne + g_sw)).abs();
                (dp, dq)
            } else {
                let c_nw = opp_plane[nw];
                let c_ne = opp_plane[ne];
                let c_sw = opp_plane[sw];
                let c_se = opp_plane[se];
                let dp = ((g_nw - c_nw) - (g_se - c_se)).abs() + ((g0 + g0) - (g_nw + g_se)).abs();
                let dq = ((g_ne - c_ne) - (g_sw - c_sw)).abs() + ((g0 + g0) - (g_ne + g_sw)).abs();
                (dp, dq)
            };

            scratch.dir_a[idx] = if dp < dq {
                DIAG_LURD
                    | if dq > diag_strong * (dp + eps) {
                        DIAG_STRONG
                    } else {
                        0
                    }
            } else if dq < dp {
                DIAG_RULD
                    | if dp > diag_strong * (dq + eps) {
                        DIAG_STRONG
                    } else {
                        0
                    }
            } else {
                0
            };
        }
    }

    // 1-pass Jacobi isolated-diagonal refinement (8..ts - 8).
    for r in 8..ts - 8 {
        let row_base = r * ts;
        for c in 8..ts - 8 {
            let idx = row_base + c;
            let cur = scratch.dir_a[idx];
            let refined = if cur & DIAG_STRONG != 0 {
                cur
            } else {
                let mut np = 0_u8;
                let mut nq = 0_u8;
                for dr in -1_isize..=1 {
                    for dc in -1_isize..=1 {
                        if dr == 0 && dc == 0 {
                            continue;
                        }
                        let nb = scratch.dir_a
                            [(r as isize + dr) as usize * ts + (c as isize + dc) as usize];
                        if nb & DIAG_LURD != 0 {
                            np += 1;
                        }
                        if nb & DIAG_RULD != 0 {
                            nq += 1;
                        }
                    }
                }
                if cur & DIAG_LURD != 0 {
                    if nq == 8 { DIAG_RULD } else { cur }
                } else if cur & DIAG_RULD != 0 {
                    if np == 8 { DIAG_LURD } else { cur }
                } else if nq >= 7 {
                    DIAG_RULD
                } else if np >= 7 {
                    DIAG_LURD
                } else {
                    0
                }
            };
            scratch.dir_b[idx] = (scratch.dir_b[idx] & HV_MASK) | refined;
        }
    }

    // Stage 4: Diagonal R/B reconstruction at R/B sites (8..ts - 8).
    for r in 8..ts - 8 {
        let row_base = r * ts;
        let row_is_r = matches!(
            pattern.channel_at(0, (r & 1) as u32),
            crate::BayerChannel::R | crate::BayerChannel::GRedRow
        );
        let opp_plane = if row_is_r {
            &mut scratch.b
        } else {
            &mut scratch.r
        };
        let start = 8 + (channel(pattern, 8, (r & 1) as u32) & 1);
        for c in (start..ts - 8).step_by(2) {
            let idx = row_base + c;
            let g0 = scratch.g[idx];
            let dir = scratch.dir_b[idx];

            let nw = (r - 1) * ts + c - 1;
            let ne = (r - 1) * ts + c + 1;
            let sw = (r + 1) * ts + c - 1;
            let se = (r + 1) * ts + c + 1;

            let est = if dir & DIAG_LURD != 0 {
                estimate_diag_rb(
                    g0,
                    scratch.g[nw],
                    opp_plane[nw],
                    scratch.g[se],
                    opp_plane[se],
                    eps,
                )
            } else if dir & DIAG_RULD != 0 {
                estimate_diag_rb(
                    g0,
                    scratch.g[ne],
                    opp_plane[ne],
                    scratch.g[sw],
                    opp_plane[sw],
                    eps,
                )
            } else {
                let est_p = estimate_diag_rb(
                    g0,
                    scratch.g[nw],
                    opp_plane[nw],
                    scratch.g[se],
                    opp_plane[se],
                    eps,
                );
                let est_q = estimate_diag_rb(
                    g0,
                    scratch.g[ne],
                    opp_plane[ne],
                    scratch.g[sw],
                    opp_plane[sw],
                    eps,
                );
                half * (est_p + est_q)
            };
            opp_plane[idx] = est;
        }
    }

    // Stage 5: Cardinal HV R/B reconstruction at G sites (9..ts - 9).
    for r in 9..ts - 9 {
        let row_base = r * ts;
        let start = 9 + (channel(pattern, 10, (r & 1) as u32) & 1);
        for c in (start..ts - 9).step_by(2) {
            let idx = row_base + c;
            let g0 = scratch.g[idx];
            let dir = scratch.dir_b[idx];

            let up = [
                scratch.r[(r - 1) * ts + c],
                scratch.g[(r - 1) * ts + c],
                scratch.b[(r - 1) * ts + c],
            ];
            let down = [
                scratch.r[(r + 1) * ts + c],
                scratch.g[(r + 1) * ts + c],
                scratch.b[(r + 1) * ts + c],
            ];
            let left = [
                scratch.r[row_base + c - 1],
                scratch.g[row_base + c - 1],
                scratch.b[row_base + c - 1],
            ];
            let right = [
                scratch.r[row_base + c + 1],
                scratch.g[row_base + c + 1],
                scratch.b[row_base + c + 1],
            ];

            let (r_est, b_est) = if dir & HV_VER != 0 {
                estimate_hv_rb(g0, up, down, eps)
            } else if dir & HV_HOR != 0 {
                estimate_hv_rb(g0, left, right, eps)
            } else {
                let (rv, bv) = estimate_hv_rb(g0, up, down, eps);
                let (rh, bh) = estimate_hv_rb(g0, left, right, eps);
                (half * (rv + rh), half * (bv + bh))
            };
            scratch.r[idx] = r_est;
            scratch.b[idx] = b_est;
        }
    }

    let row_len = core_w * 3;
    let row_buf = &mut scratch.row_buf;

    for (dy, dst_row) in target.rows.iter_mut().enumerate() {
        let y = y_tile + dy;
        let row_base = (BORDER + dy) * ts + BORDER;
        let input_row = &input[y * width + x_tile..y * width + x_tile + core_w];
        if let Some(out_t) = direct_row(dst_row) {
            for (dx, &raw_val) in input_row.iter().enumerate().take(core_w) {
                let idx = row_base + dx;
                let mut out_px = [
                    scratch.r[idx] * scale,
                    scratch.g[idx] * scale,
                    scratch.b[idx] * scale,
                ];
                let ch = channel(pattern, (x_tile + dx) as u32, y as u32);
                out_px[ch] = raw_val;
                let off = dx * 3;
                out_t[off..off + 3].copy_from_slice(&out_px);
            }
            emit_row(row_buf, row_len, dst_row);
        } else {
            let buf = &mut row_buf[..row_len];
            for (dx, &raw_val) in input_row.iter().enumerate().take(core_w) {
                let idx = row_base + dx;
                let mut out_px = [
                    scratch.r[idx] * scale,
                    scratch.g[idx] * scale,
                    scratch.b[idx] * scale,
                ];
                let ch = channel(pattern, (x_tile + dx) as u32, y as u32);
                out_px[ch] = raw_val;
                let off = dx * 3;
                buf[off..off + 3].copy_from_slice(&out_px);
            }
            emit_row(row_buf, row_len, dst_row);
        }
    }
}

fn refine_hv_pass(src: &[u8], dst: &mut [u8], ts: usize, margin: usize, isolated_only: bool) {
    for r in margin..ts - margin {
        let row_base = r * ts;
        for c in margin..ts - margin {
            let idx = row_base + c;
            let cur = src[idx];
            if cur & HV_STRONG != 0 {
                dst[idx] = cur;
                continue;
            }
            let up = src[(r - 1) * ts + c];
            let down = src[(r + 1) * ts + c];
            let left = src[row_base + c - 1];
            let right = src[row_base + c + 1];

            let nh = ((up & HV_HOR) != 0) as u8
                + ((down & HV_HOR) != 0) as u8
                + ((left & HV_HOR) != 0) as u8
                + ((right & HV_HOR) != 0) as u8;
            let nv = ((up & HV_VER) != 0) as u8
                + ((down & HV_VER) != 0) as u8
                + ((left & HV_VER) != 0) as u8
                + ((right & HV_VER) != 0) as u8;

            dst[idx] = if isolated_only {
                if cur & HV_VER != 0 {
                    if nh == 4 { HV_HOR } else { cur }
                } else if cur & HV_HOR != 0 {
                    if nv == 4 { HV_VER } else { cur }
                } else if nh >= 3 {
                    HV_HOR
                } else if nv >= 3 {
                    HV_VER
                } else {
                    0
                }
            } else if cur & HV_VER != 0 {
                let codir = (up & HV_VER != 0) || (down & HV_VER != 0);
                if nh >= 3 && !codir { HV_HOR } else { cur }
            } else if cur & HV_HOR != 0 {
                let codir = (left & HV_HOR != 0) || (right & HV_HOR != 0);
                if nv >= 3 && !codir { HV_VER } else { cur }
            } else if nh >= 3 {
                HV_HOR
            } else if nv >= 3 {
                HV_VER
            } else {
                0
            };
        }
    }
}

#[inline(always)]
fn green_candidate<T>(c0: T, cs: T, gs: T, eps_ratio: T) -> T
where
    T: RawFloat,
{
    if c0 * cs > T::zero() && c0 * gs > T::zero() {
        let a0 = c0.abs();
        let a_s = cs.abs();
        let denom = a0 + a_s;
        if denom > eps_ratio {
            gs * ((a0 + a0) / denom)
        } else {
            gs + (c0 - cs) * num!(0.5)
        }
    } else {
        gs + (c0 - cs) * num!(0.5)
    }
}

#[inline(always)]
fn estimate_green_axis<T>(c0: T, cm: T, cp: T, gm: T, gp: T, eps: T, eps_ratio: T) -> T
where
    T: RawFloat,
{
    let cand_m = green_candidate(c0, cm, gm, eps_ratio);
    let cand_p = green_candidate(c0, cp, gp, eps_ratio);
    let dm = square((c0 - cm).abs() + eps);
    let dp = square((c0 - cp).abs() + eps);
    (dp * cand_m + dm * cand_p) / (dm + dp)
}

#[inline(always)]
fn estimate_diag_rb<T>(g0: T, g1: T, c1: T, g2: T, c2: T, eps: T) -> T
where
    T: RawFloat,
{
    let d1 = cube((g0 - g1).abs() + eps);
    let d2 = cube((g0 - g2).abs() + eps);
    g0 + (d2 * (c1 - g1) + d1 * (c2 - g2)) / (d1 + d2)
}

#[inline(always)]
fn estimate_hv_rb<T>(g0: T, s1: [T; 3], s2: [T; 3], eps: T) -> (T, T)
where
    T: RawFloat,
{
    let d1 = square((g0 - s1[1]).abs() + eps);
    let d2 = square((g0 - s2[1]).abs() + eps);
    let inv = T::one() / (d1 + d2);
    let r = g0 + (d2 * (s1[0] - s1[1]) + d1 * (s2[0] - s2[1])) * inv;
    let b = g0 + (d2 * (s1[2] - s1[1]) + d1 * (s2[2] - s2[1])) * inv;
    (r, b)
}

#[inline(always)]
fn square<T>(v: T) -> T
where
    T: RawFloat,
{
    v * v
}

#[inline(always)]
fn cube<T>(v: T) -> T
where
    T: RawFloat,
{
    v * v * v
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

mod dht_simd {
    use fearless_simd::{Level, Select, Simd, SimdBase, dispatch};

    use super::{
        BORDER, DIAG_LURD, DIAG_RULD, DIAG_STRONG, DIAG_STRONG_RATIO, EPS, EPS_RATIO, HV_HOR,
        HV_MASK, HV_STRONG, HV_STRONG_RATIO, HV_VER, channel, reflect_index,
    };
    use crate::{BayerChannel, BayerPattern};

    #[inline(always)]
    fn green_candidate_vec<S: Simd>(
        c0: S::f32s,
        cs: S::f32s,
        gs: S::f32s,
        eps_ratio: S::f32s,
        zero: S::f32s,
        half: S::f32s,
    ) -> S::f32s {
        let same_sign = (c0 * cs).simd_gt(zero) & (c0 * gs).simd_gt(zero);
        let a0 = c0.abs();
        let a_s = cs.abs();
        let denom = a0 + a_s;
        let use_ratio = same_sign & denom.simd_gt(eps_ratio);
        let ratio = gs * ((a0 + a0) / denom);
        let diff = gs + (c0 - cs) * half;
        use_ratio.select(ratio, diff)
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn estimate_green_axis_vec<S: Simd>(
        c0: S::f32s,
        cm: S::f32s,
        cp: S::f32s,
        gm: S::f32s,
        gp: S::f32s,
        eps: S::f32s,
        eps_ratio: S::f32s,
        zero: S::f32s,
        half: S::f32s,
    ) -> S::f32s {
        let cand_m = green_candidate_vec::<S>(c0, cm, gm, eps_ratio, zero, half);
        let cand_p = green_candidate_vec::<S>(c0, cp, gp, eps_ratio, zero, half);
        let tm = (c0 - cm).abs() + eps;
        let tp = (c0 - cp).abs() + eps;
        let dm = tm * tm;
        let dp = tp * tp;
        (dp * cand_m + dm * cand_p) / (dm + dp)
    }

    #[inline(always)]
    fn estimate_diag_rb_vec<S: Simd>(
        g0: S::f32s,
        g1: S::f32s,
        c1: S::f32s,
        g2: S::f32s,
        c2: S::f32s,
        eps: S::f32s,
    ) -> S::f32s {
        let t1 = (g0 - g1).abs() + eps;
        let t2 = (g0 - g2).abs() + eps;
        let d1 = t1 * t1 * t1;
        let d2 = t2 * t2 * t2;
        g0 + (d2 * (c1 - g1) + d1 * (c2 - g2)) / (d1 + d2)
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn estimate_hv_rb_vec<S: Simd>(
        g0: S::f32s,
        s1_r: S::f32s,
        s1_g: S::f32s,
        s1_b: S::f32s,
        s2_r: S::f32s,
        s2_g: S::f32s,
        s2_b: S::f32s,
        eps: S::f32s,
        one: S::f32s,
    ) -> (S::f32s, S::f32s) {
        let t1 = (g0 - s1_g).abs() + eps;
        let t2 = (g0 - s2_g).abs() + eps;
        let d1 = t1 * t1;
        let d2 = t2 * t2;
        let inv = one / (d1 + d2);
        let r = g0 + (d2 * (s1_r - s1_g) + d1 * (s2_r - s2_g)) * inv;
        let b = g0 + (d2 * (s1_b - s1_g) + d1 * (s2_b - s2_g)) * inv;
        (r, b)
    }

    #[inline(always)]
    fn refine_hv_pass_u8<S: Simd>(
        simd: S,
        src: &[u8],
        dst: &mut [u8],
        ts: usize,
        margin: usize,
        isolated_only: bool,
    ) {
        let n = S::u8s::LEN;
        let v_hor = S::u8s::splat(simd, HV_HOR);
        let v_ver = S::u8s::splat(simd, HV_VER);
        let v_strong = S::u8s::splat(simd, HV_STRONG);
        let v_zero = S::u8s::splat(simd, 0);
        let v_one = S::u8s::splat(simd, 1);
        let v_three = S::u8s::splat(simd, 3);
        let v_four = S::u8s::splat(simd, 4);

        for r in margin..ts - margin {
            let row_base = r * ts;
            let c_end = ts - margin;
            let mut c = margin;
            while c + n <= c_end {
                let idx = row_base + c;
                let cur = S::u8s::from_slice(simd, &src[idx..idx + n]);
                let up = S::u8s::from_slice(simd, &src[(r - 1) * ts + c..(r - 1) * ts + c + n]);
                let down = S::u8s::from_slice(simd, &src[(r + 1) * ts + c..(r + 1) * ts + c + n]);
                let left = S::u8s::from_slice(simd, &src[idx - 1..idx - 1 + n]);
                let right = S::u8s::from_slice(simd, &src[idx + 1..idx + 1 + n]);

                let nh = (up & v_hor).simd_eq(v_hor).select(v_one, v_zero)
                    + (down & v_hor).simd_eq(v_hor).select(v_one, v_zero)
                    + (left & v_hor).simd_eq(v_hor).select(v_one, v_zero)
                    + (right & v_hor).simd_eq(v_hor).select(v_one, v_zero);
                let nv = (up & v_ver).simd_eq(v_ver).select(v_one, v_zero)
                    + (down & v_ver).simd_eq(v_ver).select(v_one, v_zero)
                    + (left & v_ver).simd_eq(v_ver).select(v_one, v_zero)
                    + (right & v_ver).simd_eq(v_ver).select(v_one, v_zero);

                let is_strong = (cur & v_strong).simd_eq(v_strong);
                let is_ver = (cur & v_ver).simd_eq(v_ver);
                let is_hor = (cur & v_hor).simd_eq(v_hor);
                let nh_ge3 = !nh.simd_lt(v_three);
                let nv_ge3 = !nv.simd_lt(v_three);

                let none_res = nh_ge3.select(v_hor, nv_ge3.select(v_ver, v_zero));
                let out = if isolated_only {
                    let ver_res = nh.simd_eq(v_four).select(v_hor, cur);
                    let hor_res = nv.simd_eq(v_four).select(v_ver, cur);
                    is_strong.select(
                        cur,
                        is_ver.select(ver_res, is_hor.select(hor_res, none_res)),
                    )
                } else {
                    let codir_v = ((up | down) & v_ver).simd_eq(v_ver);
                    let codir_h = ((left | right) & v_hor).simd_eq(v_hor);
                    let ver_res = (nh_ge3 & !codir_v).select(v_hor, cur);
                    let hor_res = (nv_ge3 & !codir_h).select(v_ver, cur);
                    is_strong.select(
                        cur,
                        is_ver.select(ver_res, is_hor.select(hor_res, none_res)),
                    )
                };
                out.store_slice(&mut dst[idx..idx + n]);
                c += n;
            }
            while c < c_end {
                let idx = row_base + c;
                let cur = src[idx];
                if cur & HV_STRONG != 0 {
                    dst[idx] = cur;
                    c += 1;
                    continue;
                }
                let up = src[(r - 1) * ts + c];
                let down = src[(r + 1) * ts + c];
                let left = src[row_base + c - 1];
                let right = src[row_base + c + 1];
                let nh = ((up & HV_HOR) != 0) as u8
                    + ((down & HV_HOR) != 0) as u8
                    + ((left & HV_HOR) != 0) as u8
                    + ((right & HV_HOR) != 0) as u8;
                let nv = ((up & HV_VER) != 0) as u8
                    + ((down & HV_VER) != 0) as u8
                    + ((left & HV_VER) != 0) as u8
                    + ((right & HV_VER) != 0) as u8;
                dst[idx] = if isolated_only {
                    if cur & HV_VER != 0 {
                        if nh == 4 { HV_HOR } else { cur }
                    } else if cur & HV_HOR != 0 {
                        if nv == 4 { HV_VER } else { cur }
                    } else if nh >= 3 {
                        HV_HOR
                    } else if nv >= 3 {
                        HV_VER
                    } else {
                        0
                    }
                } else if cur & HV_VER != 0 {
                    let codir = (up & HV_VER != 0) || (down & HV_VER != 0);
                    if nh >= 3 && !codir { HV_HOR } else { cur }
                } else if cur & HV_HOR != 0 {
                    let codir = (left & HV_HOR != 0) || (right & HV_HOR != 0);
                    if nv >= 3 && !codir { HV_VER } else { cur }
                } else if nh >= 3 {
                    HV_HOR
                } else if nv >= 3 {
                    HV_VER
                } else {
                    0
                };
                c += 1;
            }
        }
    }

    #[inline(always)]
    fn refine_diag_pass_u8<S: Simd>(simd: S, dir_a: &[u8], dir_b: &mut [u8], ts: usize) {
        let n = S::u8s::LEN;
        let v_lurd = S::u8s::splat(simd, DIAG_LURD);
        let v_ruld = S::u8s::splat(simd, DIAG_RULD);
        let v_strong = S::u8s::splat(simd, DIAG_STRONG);
        let v_hvmask = S::u8s::splat(simd, HV_MASK);
        let v_zero = S::u8s::splat(simd, 0);
        let v_one = S::u8s::splat(simd, 1);
        let v_seven = S::u8s::splat(simd, 7);
        let v_eight = S::u8s::splat(simd, 8);

        for r in 8..ts - 8 {
            let row_base = r * ts;
            let c_end = ts - 8;
            let mut c = 8;
            while c + n <= c_end {
                let idx = row_base + c;
                let cur = S::u8s::from_slice(simd, &dir_a[idx..idx + n]);
                let nw = S::u8s::from_slice(
                    simd,
                    &dir_a[(r - 1) * ts + c - 1..(r - 1) * ts + c - 1 + n],
                );
                let n0 = S::u8s::from_slice(simd, &dir_a[(r - 1) * ts + c..(r - 1) * ts + c + n]);
                let ne = S::u8s::from_slice(
                    simd,
                    &dir_a[(r - 1) * ts + c + 1..(r - 1) * ts + c + 1 + n],
                );
                let w0 = S::u8s::from_slice(simd, &dir_a[idx - 1..idx - 1 + n]);
                let e0 = S::u8s::from_slice(simd, &dir_a[idx + 1..idx + 1 + n]);
                let sw = S::u8s::from_slice(
                    simd,
                    &dir_a[(r + 1) * ts + c - 1..(r + 1) * ts + c - 1 + n],
                );
                let s0 = S::u8s::from_slice(simd, &dir_a[(r + 1) * ts + c..(r + 1) * ts + c + n]);
                let se = S::u8s::from_slice(
                    simd,
                    &dir_a[(r + 1) * ts + c + 1..(r + 1) * ts + c + 1 + n],
                );

                let np = (nw & v_lurd).simd_eq(v_lurd).select(v_one, v_zero)
                    + (n0 & v_lurd).simd_eq(v_lurd).select(v_one, v_zero)
                    + (ne & v_lurd).simd_eq(v_lurd).select(v_one, v_zero)
                    + (w0 & v_lurd).simd_eq(v_lurd).select(v_one, v_zero)
                    + (e0 & v_lurd).simd_eq(v_lurd).select(v_one, v_zero)
                    + (sw & v_lurd).simd_eq(v_lurd).select(v_one, v_zero)
                    + (s0 & v_lurd).simd_eq(v_lurd).select(v_one, v_zero)
                    + (se & v_lurd).simd_eq(v_lurd).select(v_one, v_zero);

                let nq = (nw & v_ruld).simd_eq(v_ruld).select(v_one, v_zero)
                    + (n0 & v_ruld).simd_eq(v_ruld).select(v_one, v_zero)
                    + (ne & v_ruld).simd_eq(v_ruld).select(v_one, v_zero)
                    + (w0 & v_ruld).simd_eq(v_ruld).select(v_one, v_zero)
                    + (e0 & v_ruld).simd_eq(v_ruld).select(v_one, v_zero)
                    + (sw & v_ruld).simd_eq(v_ruld).select(v_one, v_zero)
                    + (s0 & v_ruld).simd_eq(v_ruld).select(v_one, v_zero)
                    + (se & v_ruld).simd_eq(v_ruld).select(v_one, v_zero);

                let is_strong = (cur & v_strong).simd_eq(v_strong);
                let is_lurd = (cur & v_lurd).simd_eq(v_lurd);
                let is_ruld = (cur & v_ruld).simd_eq(v_ruld);
                let lurd_res = nq.simd_eq(v_eight).select(v_ruld, cur);
                let ruld_res = np.simd_eq(v_eight).select(v_lurd, cur);
                let none_res = (!nq.simd_lt(v_seven))
                    .select(v_ruld, (!np.simd_lt(v_seven)).select(v_lurd, v_zero));
                let refined = is_strong.select(
                    cur,
                    is_lurd.select(lurd_res, is_ruld.select(ruld_res, none_res)),
                );
                let prev = S::u8s::from_slice(simd, &dir_b[idx..idx + n]);
                ((prev & v_hvmask) | refined).store_slice(&mut dir_b[idx..idx + n]);
                c += n;
            }
            while c < c_end {
                let idx = row_base + c;
                let cur = dir_a[idx];
                let refined = if cur & DIAG_STRONG != 0 {
                    cur
                } else {
                    let mut np = 0_u8;
                    let mut nq = 0_u8;
                    for dr in -1_isize..=1 {
                        for dc in -1_isize..=1 {
                            if dr == 0 && dc == 0 {
                                continue;
                            }
                            let nb =
                                dir_a[(r as isize + dr) as usize * ts + (c as isize + dc) as usize];
                            if nb & DIAG_LURD != 0 {
                                np += 1;
                            }
                            if nb & DIAG_RULD != 0 {
                                nq += 1;
                            }
                        }
                    }
                    if cur & DIAG_LURD != 0 {
                        if nq == 8 { DIAG_RULD } else { cur }
                    } else if cur & DIAG_RULD != 0 {
                        if np == 8 { DIAG_LURD } else { cur }
                    } else if nq >= 7 {
                        DIAG_RULD
                    } else if np >= 7 {
                        DIAG_LURD
                    } else {
                        0
                    }
                };
                dir_b[idx] = (dir_b[idx] & HV_MASK) | refined;
                c += 1;
            }
        }
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn process_tile_f32_impl<S: Simd>(
        simd: S,
        input: &[f32],
        width: usize,
        height: usize,
        pattern: BayerPattern,
        ts: usize,
        y_tile: usize,
        inv_scale: f32,
        rx: &[usize],
        cfa: &mut [f32],
        r_plane: &mut [f32],
        g_plane: &mut [f32],
        b_plane: &mut [f32],
        dir_a: &mut [u8],
        dir_b: &mut [u8],
    ) {
        let n = S::f32s::LEN;
        let eps_s = EPS as f32;
        let eps_ratio_s = EPS_RATIO as f32;
        let hv_strong_s = HV_STRONG_RATIO as f32;
        let diag_strong_s = DIAG_STRONG_RATIO as f32;

        let eps = S::f32s::splat(simd, eps_s);
        let eps_ratio = S::f32s::splat(simd, eps_ratio_s);
        let hv_strong = S::f32s::splat(simd, hv_strong_s);
        let diag_strong = S::f32s::splat(simd, diag_strong_s);
        let half = S::f32s::splat(simd, 0.5);
        let zero = S::f32s::splat(simd, 0.0);
        let one = S::f32s::splat(simd, 1.0);

        let even_vals = [
            1.0_f32, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0,
        ];
        let mask_even = S::f32s::from_slice(simd, &even_vals[..n]).simd_gt(half);
        let mask_odd = !mask_even;

        let u_zero = S::u32s::splat(simd, 0);
        let u_hor = S::u32s::splat(simd, u32::from(HV_HOR));
        let u_ver = S::u32s::splat(simd, u32::from(HV_VER));
        let u_hv_strong = S::u32s::splat(simd, u32::from(HV_STRONG));
        let u_lurd = S::u32s::splat(simd, u32::from(DIAG_LURD));
        let u_ruld = S::u32s::splat(simd, u32::from(DIAG_RULD));
        let u_diag_strong = S::u32s::splat(simd, u32::from(DIAG_STRONG));

        // Pass 0: Tile load & scale
        for tr in 0..ts {
            let ry = reflect_index(y_tile as isize + tr as isize - BORDER as isize, height) * width;
            let row_base = tr * ts;
            let row_is_r = matches!(
                pattern.channel_at(0, (tr & 1) as u32),
                BayerChannel::R | BayerChannel::GRedRow
            );
            let opp_plane = if row_is_r {
                &mut *r_plane
            } else {
                &mut *b_plane
            };
            for (tc, &rx_col) in rx.iter().enumerate().take(ts) {
                let v = input[ry + rx_col] * inv_scale;
                let idx = row_base + tc;
                cfa[idx] = v;
                g_plane[idx] = v;
                opp_plane[idx] = v;
            }
        }

        // Stage 1: Symmetric 7-tap HV direction estimation (3..ts - 3)
        let mut f_buf = [0_u32; 16];
        for r in 3..ts - 3 {
            let row_base = r * ts;
            let c_end = ts - 3;
            let mut c = 3;
            while c + n <= c_end {
                let idx = row_base + c;
                let f0 = S::f32s::from_slice(simd, &cfa[idx..idx + n]);
                let vm1 = S::f32s::from_slice(simd, &cfa[(r - 1) * ts + c..(r - 1) * ts + c + n]);
                let vp1 = S::f32s::from_slice(simd, &cfa[(r + 1) * ts + c..(r + 1) * ts + c + n]);
                let vm2 = S::f32s::from_slice(simd, &cfa[(r - 2) * ts + c..(r - 2) * ts + c + n]);
                let vp2 = S::f32s::from_slice(simd, &cfa[(r + 2) * ts + c..(r + 2) * ts + c + n]);
                let vm3 = S::f32s::from_slice(simd, &cfa[(r - 3) * ts + c..(r - 3) * ts + c + n]);
                let vp3 = S::f32s::from_slice(simd, &cfa[(r + 3) * ts + c..(r + 3) * ts + c + n]);
                let dv_cd = ((vm1 - vp1) - half * (vm2 - vp2)).abs();
                let dv_c = ((f0 + f0) - (vm2 + vp2)).abs();
                let dv_g = ((vm1 + vp1) - (vm3 + vp3)).abs();
                let dv = (dv_cd + dv_cd) + dv_c + half * dv_g;

                let hm1 = S::f32s::from_slice(simd, &cfa[idx - 1..idx - 1 + n]);
                let hp1 = S::f32s::from_slice(simd, &cfa[idx + 1..idx + 1 + n]);
                let hm2 = S::f32s::from_slice(simd, &cfa[idx - 2..idx - 2 + n]);
                let hp2 = S::f32s::from_slice(simd, &cfa[idx + 2..idx + 2 + n]);
                let hm3 = S::f32s::from_slice(simd, &cfa[idx - 3..idx - 3 + n]);
                let hp3 = S::f32s::from_slice(simd, &cfa[idx + 3..idx + 3 + n]);
                let dh_cd = ((hm1 - hp1) - half * (hm2 - hp2)).abs();
                let dh_c = ((f0 + f0) - (hm2 + hp2)).abs();
                let dh_g = ((hm1 + hp1) - (hm3 + hp3)).abs();
                let dh = (dh_cd + dh_cd) + dh_c + half * dh_g;

                let dh_lt = dh.simd_lt(dv);
                let dv_lt = dv.simd_lt(dh);
                let h_strong = dv.simd_gt(hv_strong * (dh + eps));
                let v_strong = dh.simd_gt(hv_strong * (dv + eps));

                let f_hor = dh_lt.select(u_hor | h_strong.select(u_hv_strong, u_zero), u_zero);
                let f_ver = dv_lt.select(u_ver | v_strong.select(u_hv_strong, u_zero), u_zero);
                (f_hor | f_ver).store_slice(&mut f_buf[..n]);
                for k in 0..n {
                    dir_a[idx + k] = f_buf[k] as u8;
                }
                c += n;
            }
            while c < c_end {
                let idx = row_base + c;
                let f0 = cfa[idx];
                let vm1 = cfa[(r - 1) * ts + c];
                let vp1 = cfa[(r + 1) * ts + c];
                let vm2 = cfa[(r - 2) * ts + c];
                let vp2 = cfa[(r + 2) * ts + c];
                let vm3 = cfa[(r - 3) * ts + c];
                let vp3 = cfa[(r + 3) * ts + c];
                let dv_cd = ((vm1 - vp1) - 0.5 * (vm2 - vp2)).abs();
                let dv = (dv_cd + dv_cd)
                    + ((f0 + f0) - (vm2 + vp2)).abs()
                    + 0.5 * ((vm1 + vp1) - (vm3 + vp3)).abs();

                let hm1 = cfa[idx - 1];
                let hp1 = cfa[idx + 1];
                let hm2 = cfa[idx - 2];
                let hp2 = cfa[idx + 2];
                let hm3 = cfa[idx - 3];
                let hp3 = cfa[idx + 3];
                let dh_cd = ((hm1 - hp1) - 0.5 * (hm2 - hp2)).abs();
                let dh = (dh_cd + dh_cd)
                    + ((f0 + f0) - (hm2 + hp2)).abs()
                    + 0.5 * ((hm1 + hp1) - (hm3 + hp3)).abs();

                dir_a[idx] = if dh < dv {
                    HV_HOR
                        | if dv > hv_strong_s * (dh + eps_s) {
                            HV_STRONG
                        } else {
                            0
                        }
                } else if dv < dh {
                    HV_VER
                        | if dh > hv_strong_s * (dv + eps_s) {
                            HV_STRONG
                        } else {
                            0
                        }
                } else {
                    0
                };
                c += 1;
            }
        }

        // 3-pass Jacobi HV majority-vote refinement
        refine_hv_pass_u8(simd, dir_a, dir_b, ts, 4, false);
        refine_hv_pass_u8(simd, dir_b, dir_a, ts, 5, false);
        refine_hv_pass_u8(simd, dir_a, dir_b, ts, 6, true);

        // Stage 2: Sign-safe green reconstruction at R/B sites (6..ts - 6)
        let u_hv_ver = S::u32s::splat(simd, u32::from(HV_VER));
        let u_hv_hor = S::u32s::splat(simd, u32::from(HV_HOR));
        for r in 6..ts - 6 {
            let row_base = r * ts;
            let rb_odd = (channel(pattern, 6, (r & 1) as u32) & 1) != 0;
            let rb_mask = if rb_odd { mask_odd } else { mask_even };
            let c_end = ts - 6;
            let mut c = 6;
            while c + n <= c_end {
                let idx = row_base + c;
                let c0 = S::f32s::from_slice(simd, &cfa[idx..idx + n]);
                let est_v = estimate_green_axis_vec::<S>(
                    c0,
                    S::f32s::from_slice(simd, &cfa[(r - 2) * ts + c..(r - 2) * ts + c + n]),
                    S::f32s::from_slice(simd, &cfa[(r + 2) * ts + c..(r + 2) * ts + c + n]),
                    S::f32s::from_slice(simd, &cfa[(r - 1) * ts + c..(r - 1) * ts + c + n]),
                    S::f32s::from_slice(simd, &cfa[(r + 1) * ts + c..(r + 1) * ts + c + n]),
                    eps,
                    eps_ratio,
                    zero,
                    half,
                );
                let est_h = estimate_green_axis_vec::<S>(
                    c0,
                    S::f32s::from_slice(simd, &cfa[idx - 2..idx - 2 + n]),
                    S::f32s::from_slice(simd, &cfa[idx + 2..idx + 2 + n]),
                    S::f32s::from_slice(simd, &cfa[idx - 1..idx - 1 + n]),
                    S::f32s::from_slice(simd, &cfa[idx + 1..idx + 1 + n]),
                    eps,
                    eps_ratio,
                    zero,
                    half,
                );
                for k in 0..n {
                    f_buf[k] = u32::from(dir_b[idx + k]);
                }
                let dv = S::u32s::from_slice(simd, &f_buf[..n]);
                let is_v = (dv & u_hv_ver).simd_eq(u_hv_ver);
                let is_h = (dv & u_hv_hor).simd_eq(u_hv_hor);
                let est = is_v.select(est_v, is_h.select(est_h, half * (est_v + est_h)));
                let old_g = S::f32s::from_slice(simd, &g_plane[idx..idx + n]);
                rb_mask
                    .select(est, old_g)
                    .store_slice(&mut g_plane[idx..idx + n]);
                c += n;
            }
            if c < c_end {
                let start = if channel(pattern, (c & 1) as u32, (r & 1) as u32) != 1 {
                    c
                } else {
                    c + 1
                };
                for cc in (start..c_end).step_by(2) {
                    let idx = row_base + cc;
                    let c0 = cfa[idx];
                    let dir = dir_b[idx];
                    g_plane[idx] = if dir & HV_VER != 0 {
                        super::estimate_green_axis(
                            c0,
                            cfa[(r - 2) * ts + cc],
                            cfa[(r + 2) * ts + cc],
                            cfa[(r - 1) * ts + cc],
                            cfa[(r + 1) * ts + cc],
                            eps_s,
                            eps_ratio_s,
                        )
                    } else if dir & HV_HOR != 0 {
                        super::estimate_green_axis(
                            c0,
                            cfa[idx - 2],
                            cfa[idx + 2],
                            cfa[idx - 1],
                            cfa[idx + 1],
                            eps_s,
                            eps_ratio_s,
                        )
                    } else {
                        let ev = super::estimate_green_axis(
                            c0,
                            cfa[(r - 2) * ts + cc],
                            cfa[(r + 2) * ts + cc],
                            cfa[(r - 1) * ts + cc],
                            cfa[(r + 1) * ts + cc],
                            eps_s,
                            eps_ratio_s,
                        );
                        let eh = super::estimate_green_axis(
                            c0,
                            cfa[idx - 2],
                            cfa[idx + 2],
                            cfa[idx - 1],
                            cfa[idx + 1],
                            eps_s,
                            eps_ratio_s,
                        );
                        0.5 * (ev + eh)
                    };
                }
            }
        }

        // Stage 3: Symmetric diagonal direction estimation (7..ts - 7)
        for r in 7..ts - 7 {
            let row_base = r * ts;
            let row_is_r = matches!(
                pattern.channel_at(0, (r & 1) as u32),
                BayerChannel::R | BayerChannel::GRedRow
            );
            let opp_plane = if row_is_r { &*b_plane } else { &*r_plane };
            let g_is_even = channel(pattern, 7, (r & 1) as u32) == 1;
            let g_mask = if g_is_even { mask_even } else { mask_odd };
            let c_end = ts - 7;
            let mut c = 7;
            while c + n <= c_end {
                let idx = row_base + c;
                let nw = (r - 1) * ts + c - 1;
                let ne = (r - 1) * ts + c + 1;
                let sw = (r + 1) * ts + c - 1;
                let se = (r + 1) * ts + c + 1;

                let g0 = S::f32s::from_slice(simd, &g_plane[idx..idx + n]);
                let g2 = g0 + g0;
                let g_nw = S::f32s::from_slice(simd, &g_plane[nw..nw + n]);
                let g_ne = S::f32s::from_slice(simd, &g_plane[ne..ne + n]);
                let g_sw = S::f32s::from_slice(simd, &g_plane[sw..sw + n]);
                let g_se = S::f32s::from_slice(simd, &g_plane[se..se + n]);

                let dp_g = (g2 - (g_nw + g_se)).abs();
                let dq_g = (g2 - (g_ne + g_sw)).abs();

                let c_nw = S::f32s::from_slice(simd, &opp_plane[nw..nw + n]);
                let c_ne = S::f32s::from_slice(simd, &opp_plane[ne..ne + n]);
                let c_sw = S::f32s::from_slice(simd, &opp_plane[sw..sw + n]);
                let c_se = S::f32s::from_slice(simd, &opp_plane[se..se + n]);
                let dp_rb = ((g_nw - c_nw) - (g_se - c_se)).abs() + dp_g;
                let dq_rb = ((g_ne - c_ne) - (g_sw - c_sw)).abs() + dq_g;

                let dp = g_mask.select(dp_g, dp_rb);
                let dq = g_mask.select(dq_g, dq_rb);

                let dp_lt = dp.simd_lt(dq);
                let dq_lt = dq.simd_lt(dp);
                let p_strong = dq.simd_gt(diag_strong * (dp + eps));
                let q_strong = dp.simd_gt(diag_strong * (dq + eps));
                let f_p = dp_lt.select(u_lurd | p_strong.select(u_diag_strong, u_zero), u_zero);
                let f_q = dq_lt.select(u_ruld | q_strong.select(u_diag_strong, u_zero), u_zero);
                (f_p | f_q).store_slice(&mut f_buf[..n]);
                for k in 0..n {
                    dir_a[idx + k] = f_buf[k] as u8;
                }
                c += n;
            }
            while c < c_end {
                let idx = row_base + c;
                let known = channel(pattern, (c & 1) as u32, (r & 1) as u32);
                let g0 = g_plane[idx];
                let nw = (r - 1) * ts + c - 1;
                let ne = (r - 1) * ts + c + 1;
                let sw = (r + 1) * ts + c - 1;
                let se = (r + 1) * ts + c + 1;
                let (dp, dq) = if known == 1 {
                    (
                        ((g0 + g0) - (g_plane[nw] + g_plane[se])).abs(),
                        ((g0 + g0) - (g_plane[ne] + g_plane[sw])).abs(),
                    )
                } else {
                    (
                        ((g_plane[nw] - opp_plane[nw]) - (g_plane[se] - opp_plane[se])).abs()
                            + ((g0 + g0) - (g_plane[nw] + g_plane[se])).abs(),
                        ((g_plane[ne] - opp_plane[ne]) - (g_plane[sw] - opp_plane[sw])).abs()
                            + ((g0 + g0) - (g_plane[ne] + g_plane[sw])).abs(),
                    )
                };
                dir_a[idx] = if dp < dq {
                    DIAG_LURD
                        | if dq > diag_strong_s * (dp + eps_s) {
                            DIAG_STRONG
                        } else {
                            0
                        }
                } else if dq < dp {
                    DIAG_RULD
                        | if dp > diag_strong_s * (dq + eps_s) {
                            DIAG_STRONG
                        } else {
                            0
                        }
                } else {
                    0
                };
                c += 1;
            }
        }

        // 1-pass Jacobi isolated-diagonal refinement
        refine_diag_pass_u8(simd, dir_a, dir_b, ts);

        // Stage 4: Diagonal R/B reconstruction at R/B sites (8..ts - 8)
        let u_diag_lurd = S::u32s::splat(simd, u32::from(DIAG_LURD));
        let u_diag_ruld = S::u32s::splat(simd, u32::from(DIAG_RULD));
        for r in 8..ts - 8 {
            let row_base = r * ts;
            let row_is_r = matches!(
                pattern.channel_at(0, (r & 1) as u32),
                BayerChannel::R | BayerChannel::GRedRow
            );
            let opp_plane = if row_is_r {
                &mut *b_plane
            } else {
                &mut *r_plane
            };
            let rb_odd = (channel(pattern, 8, (r & 1) as u32) & 1) != 0;
            let rb_mask = if rb_odd { mask_odd } else { mask_even };
            let c_end = ts - 8;
            let mut c = 8;
            while c + n <= c_end {
                let idx = row_base + c;
                let nw = (r - 1) * ts + c - 1;
                let ne = (r - 1) * ts + c + 1;
                let sw = (r + 1) * ts + c - 1;
                let se = (r + 1) * ts + c + 1;

                let g0 = S::f32s::from_slice(simd, &g_plane[idx..idx + n]);
                let g_nw = S::f32s::from_slice(simd, &g_plane[nw..nw + n]);
                let g_ne = S::f32s::from_slice(simd, &g_plane[ne..ne + n]);
                let g_sw = S::f32s::from_slice(simd, &g_plane[sw..sw + n]);
                let g_se = S::f32s::from_slice(simd, &g_plane[se..se + n]);
                let c_nw = S::f32s::from_slice(simd, &opp_plane[nw..nw + n]);
                let c_ne = S::f32s::from_slice(simd, &opp_plane[ne..ne + n]);
                let c_sw = S::f32s::from_slice(simd, &opp_plane[sw..sw + n]);
                let c_se = S::f32s::from_slice(simd, &opp_plane[se..se + n]);

                let est_p = estimate_diag_rb_vec::<S>(g0, g_nw, c_nw, g_se, c_se, eps);
                let est_q = estimate_diag_rb_vec::<S>(g0, g_ne, c_ne, g_sw, c_sw, eps);
                for k in 0..n {
                    f_buf[k] = u32::from(dir_b[idx + k]);
                }
                let dv = S::u32s::from_slice(simd, &f_buf[..n]);
                let is_p = (dv & u_diag_lurd).simd_eq(u_diag_lurd);
                let is_q = (dv & u_diag_ruld).simd_eq(u_diag_ruld);
                let est = is_p.select(est_p, is_q.select(est_q, half * (est_p + est_q)));
                let old_c = S::f32s::from_slice(simd, &opp_plane[idx..idx + n]);
                rb_mask
                    .select(est, old_c)
                    .store_slice(&mut opp_plane[idx..idx + n]);
                c += n;
            }
            if c < c_end {
                let start = if channel(pattern, (c & 1) as u32, (r & 1) as u32) != 1 {
                    c
                } else {
                    c + 1
                };
                for cc in (start..c_end).step_by(2) {
                    let idx = row_base + cc;
                    let g0 = g_plane[idx];
                    let dir = dir_b[idx];
                    let nw = (r - 1) * ts + cc - 1;
                    let ne = (r - 1) * ts + cc + 1;
                    let sw = (r + 1) * ts + cc - 1;
                    let se = (r + 1) * ts + cc + 1;
                    opp_plane[idx] = if dir & DIAG_LURD != 0 {
                        super::estimate_diag_rb(
                            g0,
                            g_plane[nw],
                            opp_plane[nw],
                            g_plane[se],
                            opp_plane[se],
                            eps_s,
                        )
                    } else if dir & DIAG_RULD != 0 {
                        super::estimate_diag_rb(
                            g0,
                            g_plane[ne],
                            opp_plane[ne],
                            g_plane[sw],
                            opp_plane[sw],
                            eps_s,
                        )
                    } else {
                        let ep = super::estimate_diag_rb(
                            g0,
                            g_plane[nw],
                            opp_plane[nw],
                            g_plane[se],
                            opp_plane[se],
                            eps_s,
                        );
                        let eq = super::estimate_diag_rb(
                            g0,
                            g_plane[ne],
                            opp_plane[ne],
                            g_plane[sw],
                            opp_plane[sw],
                            eps_s,
                        );
                        0.5 * (ep + eq)
                    };
                }
            }
        }

        // Stage 5: Cardinal HV R/B reconstruction at G sites (9..ts - 9)
        for r in 9..ts - 9 {
            let row_base = r * ts;
            let g_is_even = channel(pattern, 9, (r & 1) as u32) == 1;
            let g_mask = if g_is_even { mask_even } else { mask_odd };
            let c_end = ts - 9;
            let mut c = 9;
            while c + n <= c_end {
                let idx = row_base + c;
                let up = (r - 1) * ts + c;
                let dn = (r + 1) * ts + c;
                let lf = idx - 1;
                let rt = idx + 1;
                let g0 = S::f32s::from_slice(simd, &g_plane[idx..idx + n]);

                let (rv, bv) = estimate_hv_rb_vec::<S>(
                    g0,
                    S::f32s::from_slice(simd, &r_plane[up..up + n]),
                    S::f32s::from_slice(simd, &g_plane[up..up + n]),
                    S::f32s::from_slice(simd, &b_plane[up..up + n]),
                    S::f32s::from_slice(simd, &r_plane[dn..dn + n]),
                    S::f32s::from_slice(simd, &g_plane[dn..dn + n]),
                    S::f32s::from_slice(simd, &b_plane[dn..dn + n]),
                    eps,
                    one,
                );
                let (rh, bh) = estimate_hv_rb_vec::<S>(
                    g0,
                    S::f32s::from_slice(simd, &r_plane[lf..lf + n]),
                    S::f32s::from_slice(simd, &g_plane[lf..lf + n]),
                    S::f32s::from_slice(simd, &b_plane[lf..lf + n]),
                    S::f32s::from_slice(simd, &r_plane[rt..rt + n]),
                    S::f32s::from_slice(simd, &g_plane[rt..rt + n]),
                    S::f32s::from_slice(simd, &b_plane[rt..rt + n]),
                    eps,
                    one,
                );
                for k in 0..n {
                    f_buf[k] = u32::from(dir_b[idx + k]);
                }
                let dv = S::u32s::from_slice(simd, &f_buf[..n]);
                let is_v = (dv & u_hv_ver).simd_eq(u_hv_ver);
                let is_h = (dv & u_hv_hor).simd_eq(u_hv_hor);
                let r_est = is_v.select(rv, is_h.select(rh, half * (rv + rh)));
                let b_est = is_v.select(bv, is_h.select(bh, half * (bv + bh)));

                let old_r = S::f32s::from_slice(simd, &r_plane[idx..idx + n]);
                let old_b = S::f32s::from_slice(simd, &b_plane[idx..idx + n]);
                g_mask
                    .select(r_est, old_r)
                    .store_slice(&mut r_plane[idx..idx + n]);
                g_mask
                    .select(b_est, old_b)
                    .store_slice(&mut b_plane[idx..idx + n]);
                c += n;
            }
            if c < c_end {
                let start = if channel(pattern, (c & 1) as u32, (r & 1) as u32) == 1 {
                    c
                } else {
                    c + 1
                };
                for cc in (start..c_end).step_by(2) {
                    let idx = row_base + cc;
                    let g0 = g_plane[idx];
                    let dir = dir_b[idx];
                    let up = [
                        r_plane[(r - 1) * ts + cc],
                        g_plane[(r - 1) * ts + cc],
                        b_plane[(r - 1) * ts + cc],
                    ];
                    let dn = [
                        r_plane[(r + 1) * ts + cc],
                        g_plane[(r + 1) * ts + cc],
                        b_plane[(r + 1) * ts + cc],
                    ];
                    let lf = [r_plane[idx - 1], g_plane[idx - 1], b_plane[idx - 1]];
                    let rt = [r_plane[idx + 1], g_plane[idx + 1], b_plane[idx + 1]];
                    let (re, be) = if dir & HV_VER != 0 {
                        super::estimate_hv_rb(g0, up, dn, eps_s)
                    } else if dir & HV_HOR != 0 {
                        super::estimate_hv_rb(g0, lf, rt, eps_s)
                    } else {
                        let (rv, bv) = super::estimate_hv_rb(g0, up, dn, eps_s);
                        let (rh, bh) = super::estimate_hv_rb(g0, lf, rt, eps_s);
                        (0.5 * (rv + rh), 0.5 * (bv + bh))
                    };
                    r_plane[idx] = re;
                    b_plane[idx] = be;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_tile_f32(
        input: &[f32],
        width: usize,
        height: usize,
        pattern: BayerPattern,
        ts: usize,
        _x_tile: usize,
        y_tile: usize,
        inv_scale: f32,
        rx: &[usize],
        cfa: &mut [f32],
        r_plane: &mut [f32],
        g_plane: &mut [f32],
        b_plane: &mut [f32],
        dir_a: &mut [u8],
        dir_b: &mut [u8],
    ) {
        dispatch!(Level::new(), simd => process_tile_f32_impl(
            simd, input, width, height, pattern, ts, y_tile, inv_scale, rx,
            cfa, r_plane, g_plane, b_plane, dir_a, dir_b,
        ));
    }

    #[inline(always)]
    fn write_dht_row_f32_impl<S: Simd>(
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

    pub(super) fn write_dht_row_f32(
        raw: &[f32],
        r_plane: &[f32],
        g_plane: &[f32],
        b_plane: &[f32],
        scale: f32,
        ch0: BayerChannel,
        out: &mut [f32],
    ) {
        dispatch!(Level::new(), simd => write_dht_row_f32_impl(simd, raw, r_plane, g_plane, b_plane, scale, ch0, out));
    }
}

#[cfg(test)]
mod tests {
    use super::super::IDemosaicPlan;
    use super::*;
    use crate::BayerChannel;

    fn seeded_mosaic<T>(width: usize, height: usize, seed: u64) -> Vec<T>
    where
        T: RawFloat,
    {
        let mut state = seed;
        (0..width * height)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let unit = ((state >> 32) as f64) / f64::from(u32::MAX);
                num!(unit.mul_add(2.0, -0.5))
            })
            .collect()
    }

    fn flip_h(samples: &[f32], width: usize, height: usize) -> Vec<f32> {
        let mut out = vec![0.0_f32; width * height];
        for y in 0..height {
            for x in 0..width {
                out[y * width + (width - 1 - x)] = samples[y * width + x];
            }
        }
        out
    }

    fn flip_v(samples: &[f32], width: usize, height: usize) -> Vec<f32> {
        let mut out = vec![0.0_f32; width * height];
        for y in 0..height {
            for x in 0..width {
                out[(height - 1 - y) * width + x] = samples[y * width + x];
            }
        }
        out
    }

    fn flip_pattern_h(pattern: BayerPattern) -> BayerPattern {
        match pattern {
            BayerPattern::RGGB => BayerPattern::GRBG,
            BayerPattern::GRBG => BayerPattern::RGGB,
            BayerPattern::GBRG => BayerPattern::BGGR,
            BayerPattern::BGGR => BayerPattern::GBRG,
        }
    }

    fn flip_pattern_v(pattern: BayerPattern) -> BayerPattern {
        match pattern {
            BayerPattern::RGGB => BayerPattern::GBRG,
            BayerPattern::GBRG => BayerPattern::RGGB,
            BayerPattern::GRBG => BayerPattern::BGGR,
            BayerPattern::BGGR => BayerPattern::GRBG,
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn fixed_24x24_rggb_mosaic_matches_snapshot() {
        let width = 24_usize;
        let height = 24_usize;
        let samples = seeded_mosaic::<f32>(width, height, 0x4448_545F_3234_5F31);
        let mosaic = MonoImage::from_raw(width as u32, height as u32, samples).unwrap();
        let out = DemosaicDht
            .plan(&mosaic, BayerPattern::RGGB)
            .unwrap()
            .render()
            .unwrap();
        insta::assert_snapshot!(
            "dht_24x24_rggb_matches_snapshot",
            super::super::test_support::format_rgb_3dp(&out)
        );
    }

    #[test]
    fn uniform_and_colored_constants_are_preserved_everywhere() {
        let width = 28_u32;
        let height = 28_u32;
        for pattern in BayerPattern::ALL {
            for &(r, g, b) in &[
                (0.25_f32, 0.25, 0.25),
                (0.0, 0.0, 0.0),
                (-0.75, -0.75, -0.75),
                (16.0, 16.0, 16.0),
                (-0.5, 1.25, 4.5),
            ] {
                let samples = (0..width * height)
                    .map(|idx| {
                        let x = idx % width;
                        let y = idx / width;
                        match pattern.channel_at(x, y) {
                            BayerChannel::R => r,
                            BayerChannel::GRedRow | BayerChannel::GBlueRow => g,
                            BayerChannel::B => b,
                        }
                    })
                    .collect::<Vec<_>>();
                let mosaic = MonoImage::from_raw(width, height, samples).unwrap();
                let out = DemosaicDht
                    .plan_with_options(&mosaic, pattern, DhtOptions { tile_size: 24 })
                    .unwrap()
                    .render()
                    .unwrap();
                for y in 0..height {
                    for x in 0..width {
                        let [ro, go, bo] = out.get_pixel(x, y).0;
                        assert!(
                            (ro - r).abs() < 1e-5 && (go - g).abs() < 1e-5 && (bo - b).abs() < 1e-5,
                            "{pattern} at ({x},{y}): got [{ro}, {go}, {bo}] expected [{r}, {g}, {b}]"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn signed_zero_crossing_ramp_is_finite_and_accurate() {
        let width = 28_u32;
        let height = 28_u32;
        let value =
            |x: u32, y: u32| -> f32 { (x as f32).mul_add(0.025, (y as f32).mul_add(0.015, -0.45)) };
        let samples = (0..width * height)
            .map(|i| value(i % width, i / width))
            .collect::<Vec<_>>();
        let mosaic = MonoImage::from_raw(width, height, samples).unwrap();
        for pattern in BayerPattern::ALL {
            let out = DemosaicDht
                .plan(&mosaic, pattern)
                .unwrap()
                .render()
                .unwrap();
            for y in 2..height - 2 {
                for x in 2..width - 2 {
                    let expected = value(x, y);
                    for (ch, &actual) in out.get_pixel(x, y).0.iter().enumerate() {
                        assert!(actual.is_finite());
                        assert!(
                            (actual - expected).abs() < 0.01,
                            "{pattern} ch={ch} at ({x},{y}): {actual} vs {expected}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn positive_scale_equivariance_and_sign_symmetry_hold_in_f32_and_f64() {
        let width = 24_u32;
        let height = 24_u32;
        let base_f32 = seeded_mosaic::<f32>(width as usize, height as usize, 0x4448_545F_5343);
        let base_f64 = seeded_mosaic::<f64>(width as usize, height as usize, 0x4448_545F_5343);

        let m32 = MonoImage::from_raw(width, height, base_f32.clone()).unwrap();
        let o32 = DemosaicDht
            .plan(&m32, BayerPattern::RGGB)
            .unwrap()
            .render()
            .unwrap();

        for &scale in &[1.0e-12_f32, 1.0e-4, 1.0e4, 1.0e12] {
            let scaled = base_f32.iter().map(|&v| v * scale).collect();
            let ms = MonoImage::from_raw(width, height, scaled).unwrap();
            let os = DemosaicDht
                .plan(&ms, BayerPattern::RGGB)
                .unwrap()
                .render()
                .unwrap();
            for (a, b) in os.as_raw().iter().zip(o32.as_raw().iter()) {
                let expected = *b * scale;
                let tol = 1.0e-4 * expected.abs().max(scale);
                assert!(
                    (*a - expected).abs() <= tol,
                    "f32 scale {scale}: {a} vs {expected}"
                );
            }
        }

        let negated = base_f32.iter().map(|&v| -v).collect();
        let mn = MonoImage::from_raw(width, height, negated).unwrap();
        let on = DemosaicDht
            .plan(&mn, BayerPattern::RGGB)
            .unwrap()
            .render()
            .unwrap();
        for (a, b) in on.as_raw().iter().zip(o32.as_raw().iter()) {
            assert!((*a + *b).abs() <= 1.0e-5, "sign symmetry: {a} vs -{b}");
        }

        let m64 = MonoImage::from_raw(width, height, base_f64.clone()).unwrap();
        let o64 = DemosaicDht
            .plan(&m64, BayerPattern::GBRG)
            .unwrap()
            .render()
            .unwrap();
        let scale64 = 1.0e12_f64;
        let ms64 = MonoImage::from_raw(
            width,
            height,
            base_f64.iter().map(|&v| v * scale64).collect(),
        )
        .unwrap();
        let os64 = DemosaicDht
            .plan(&ms64, BayerPattern::GBRG)
            .unwrap()
            .render()
            .unwrap();
        for (a, b) in os64.as_raw().iter().zip(o64.as_raw().iter()) {
            let expected = *b * scale64;
            let tol = 1.0e-10 * expected.abs().max(scale64);
            assert!((*a - expected).abs() <= tol, "f64 scale: {a} vs {expected}");
        }
    }

    #[test]
    fn horizontal_and_vertical_flip_symmetry_hold() {
        let width = 26_usize;
        let height = 22_usize;
        let base = seeded_mosaic::<f32>(width, height, 0x4448_545F_464C);
        let h_in = flip_h(&base, width, height);
        let v_in = flip_v(&base, width, height);
        let m_base = MonoImage::from_raw(width as u32, height as u32, base).unwrap();
        let m_h = MonoImage::from_raw(width as u32, height as u32, h_in).unwrap();
        let m_v = MonoImage::from_raw(width as u32, height as u32, v_in).unwrap();

        for pattern in BayerPattern::ALL {
            let o_base = DemosaicDht
                .plan_with_options(&m_base, pattern, DhtOptions { tile_size: 24 })
                .unwrap()
                .render()
                .unwrap();
            let o_h = DemosaicDht
                .plan_with_options(&m_h, flip_pattern_h(pattern), DhtOptions { tile_size: 24 })
                .unwrap()
                .render()
                .unwrap();
            let o_v = DemosaicDht
                .plan_with_options(&m_v, flip_pattern_v(pattern), DhtOptions { tile_size: 24 })
                .unwrap()
                .render()
                .unwrap();

            for y in 0..height as u32 {
                for x in 0..width as u32 {
                    let pb = o_base.get_pixel(x, y).0;
                    let ph = o_h.get_pixel(width as u32 - 1 - x, y).0;
                    let pv = o_v.get_pixel(x, height as u32 - 1 - y).0;
                    for ch in 0..3 {
                        assert!(
                            (pb[ch] - ph[ch]).abs() < 2.0e-4,
                            "H-flip {pattern} ({x},{y}) ch={ch}: {} vs {}",
                            pb[ch],
                            ph[ch]
                        );
                        assert!(
                            (pb[ch] - pv[ch]).abs() < 2.0e-4,
                            "V-flip {pattern} ({x},{y}) ch={ch}: {} vs {}",
                            pb[ch],
                            pv[ch]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn tile_size_options_are_consistent_and_validated() {
        let width = 36_u32;
        let height = 34_u32;
        let samples = seeded_mosaic::<f32>(width as usize, height as usize, 0x5449_4C45);
        let mosaic = MonoImage::from_raw(width, height, samples).unwrap();

        let out_24 = DemosaicDht
            .plan_with_options(&mosaic, BayerPattern::RGGB, DhtOptions { tile_size: 24 })
            .unwrap()
            .render()
            .unwrap();
        let out_32 = DemosaicDht
            .plan_with_options(&mosaic, BayerPattern::RGGB, DhtOptions { tile_size: 32 })
            .unwrap()
            .render()
            .unwrap();
        let out_128 = DemosaicDht
            .plan_with_options(&mosaic, BayerPattern::RGGB, DhtOptions { tile_size: 128 })
            .unwrap()
            .render()
            .unwrap();

        for (a, b) in out_24.as_raw().iter().zip(out_128.as_raw().iter()) {
            assert!((*a - *b).abs() < 1e-6, "tile_size 24 vs 128: {a} vs {b}");
        }
        for (a, b) in out_32.as_raw().iter().zip(out_128.as_raw().iter()) {
            assert!((*a - *b).abs() < 1e-6, "tile_size 32 vs 128: {a} vs {b}");
        }

        for bad_tile in [22_usize, 25, 0] {
            assert!(matches!(
                DemosaicDht.plan_with_options(
                    &mosaic,
                    BayerPattern::RGGB,
                    DhtOptions {
                        tile_size: bad_tile
                    }
                ),
                Err(DemosaicError::InvalidInput(_))
            ));
        }
        let tiny = MonoImage::from_raw(1, 8, vec![0.0_f32; 8]).unwrap();
        assert!(matches!(
            DemosaicDht.plan(&tiny, BayerPattern::RGGB),
            Err(DemosaicError::InvalidInput(_))
        ));
    }

    #[test]
    fn measured_bayer_samples_are_preserved_bit_exactly() {
        let width = 20_u32;
        let height = 20_u32;
        let samples = seeded_mosaic::<f32>(width as usize, height as usize, 0x4249_5458);
        let mosaic = MonoImage::from_raw(width, height, samples).unwrap();
        for pattern in BayerPattern::ALL {
            let out = DemosaicDht
                .plan(&mosaic, pattern)
                .unwrap()
                .render()
                .unwrap();
            for y in 0..height {
                for x in 0..width {
                    let ch = channel(pattern, x, y);
                    assert_eq!(
                        out.get_pixel(x, y)[ch].to_bits(),
                        mosaic.get_pixel(x, y)[0].to_bits()
                    );
                }
            }
        }
    }

    #[test]
    fn tiny_images_produce_finite_accurate_output() {
        for (w, h) in [(2_u32, 2_u32), (3, 3), (5, 5)] {
            let samples = vec![0.5_f32; (w * h) as usize];
            let mosaic = MonoImage::from_raw(w, h, samples).unwrap();
            let out = DemosaicDht
                .plan(&mosaic, BayerPattern::GBRG)
                .unwrap()
                .render()
                .unwrap();
            assert!(out.as_raw().iter().all(|&v| (v - 0.5).abs() < 1e-6));
        }
    }
}
