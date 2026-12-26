//! Variable-number-of-gradients (VNG and VNG4) Bayer demosaicing.
//!
//! Both selectors share one parameterized linear-light kernel:
//! - [`Demosaic::Vng`](super::Demosaic::Vng) runs 3-color VNG with a unified
//!   green channel, preserving all measured `R`, `G`, and `B` CFA samples
//!   bit-exactly.
//! - [`Demosaic::Vng4`](super::Demosaic::Vng4) runs 4-color split-green VNG4
//!   with separate `G1`/`G2` channels averaged on output as `(G1 + G2) / 2` to
//!   suppress green-imbalance maze artifacts.
//!
//! See the [VNG and VNG4 reference notes](https://github.com/Glatzel/fornax/blob/main/docs/reference/demosaic/vng.md).

use generic_num::num;
use rayon::prelude::*;

use super::protocol::{IDemosaicPlan, validate_rgb_dst_len};
use crate::error::DemosaicError;
use crate::{BayerChannel, BayerPattern, MonoImage, RawFloat};

const TERMS: [[i16; 6]; 64] = [
    [-2, -2, 0, -1, 1, 1],
    [-2, -2, 0, 0, 2, 1],
    [-2, -1, -1, 0, 1, 1],
    [-2, -1, 0, -1, 1, 2],
    [-2, -1, 0, 0, 1, 3],
    [-2, -1, 0, 1, 2, 1],
    [-2, 0, 0, -1, 1, 6],
    [-2, 0, 0, 0, 2, 2],
    [-2, 0, 0, 1, 1, 3],
    [-2, 1, -1, 0, 1, 4],
    [-2, 1, 0, -1, 2, 4],
    [-2, 1, 0, 0, 1, 6],
    [-2, 1, 0, 1, 1, 2],
    [-2, 2, 0, 0, 2, 4],
    [-2, 2, 0, 1, 1, 4],
    [-1, -2, -1, 0, 1, 128],
    [-1, -2, 0, -1, 1, 1],
    [-1, -2, 1, -1, 1, 1],
    [-1, -2, 1, 0, 2, 1],
    [-1, -1, -1, 1, 1, 136],
    [-1, -1, 1, -2, 1, 64],
    [-1, -1, 1, -1, 1, 34],
    [-1, -1, 1, 0, 1, 51],
    [-1, -1, 1, 1, 2, 17],
    [-1, 0, -1, 2, 1, 8],
    [-1, 0, 0, -1, 1, 68],
    [-1, 0, 0, 1, 1, 17],
    [-1, 0, 1, -2, 2, 64],
    [-1, 0, 1, -1, 1, 102],
    [-1, 0, 1, 0, 2, 34],
    [-1, 0, 1, 1, 1, 51],
    [-1, 0, 1, 2, 2, 16],
    [-1, 1, 1, -1, 2, 68],
    [-1, 1, 1, 0, 1, 102],
    [-1, 1, 1, 1, 1, 34],
    [-1, 1, 1, 2, 1, 16],
    [-1, 2, 0, 1, 1, 4],
    [-1, 2, 1, 0, 2, 4],
    [-1, 2, 1, 1, 1, 4],
    [0, -2, 0, 0, 2, 128],
    [0, -1, 0, 1, 2, 136],
    [0, -1, 1, -2, 1, 64],
    [0, -1, 1, 0, 1, 17],
    [0, -1, 2, -2, 1, 64],
    [0, -1, 2, -1, 1, 32],
    [0, -1, 2, 0, 1, 48],
    [0, -1, 2, 1, 2, 16],
    [0, 0, 0, 2, 2, 8],
    [0, 0, 2, -2, 2, 64],
    [0, 0, 2, -1, 1, 96],
    [0, 0, 2, 0, 2, 32],
    [0, 0, 2, 1, 1, 48],
    [0, 0, 2, 2, 2, 16],
    [0, 1, 1, 0, 1, 68],
    [0, 1, 1, 2, 1, 16],
    [0, 1, 2, -1, 2, 64],
    [0, 1, 2, 0, 1, 96],
    [0, 1, 2, 1, 1, 32],
    [0, 1, 2, 2, 1, 16],
    [1, -2, 1, 0, 1, 128],
    [1, -1, 1, 1, 1, 136],
    [1, 0, 1, 2, 1, 8],
    [1, 0, 2, -1, 1, 64],
    [1, 0, 2, 1, 1, 16],
];

const NEIGHBORS: [(i32, i32); 8] = [
    (-1, -1),
    (-1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
    (1, 0),
    (1, -1),
    (0, -1),
];

#[derive(Debug, Clone)]
struct PhaseCode {
    terms: Vec<CodeTerm>,
    neighbors: [NeighborStep; 8],
}

#[derive(Debug, Clone, Copy)]
struct CodeTerm {
    dy1: i8,
    dx1: i8,
    dy2: i8,
    dx2: i8,
    channel: u8,
    double_weight: bool,
    grad_mask: u8,
}

#[derive(Debug, Clone, Copy)]
struct NeighborStep {
    dy: i8,
    dx: i8,
    alt_dy: i8,
    alt_dx: i8,
    has_alt: bool,
}

/// VNG / VNG4 Bayer demosaicer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DemosaicVng;

impl DemosaicVng {
    /// Creates a deferred row-streaming VNG (3-color) or VNG4 (4-color
    /// split-green) demosaic plan.
    pub fn plan<'a, T>(
        &self,
        bayer: &'a MonoImage<T>,
        pattern: BayerPattern,
        split_green: bool,
    ) -> Result<VngPlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        if bayer.width() < 2 || bayer.height() < 2 {
            return Err(DemosaicError::InvalidInput(
                "VNG requires an image at least 2x2".into(),
            ));
        }
        Ok(VngPlan {
            raw: bayer.as_raw(),
            width: bayer.width(),
            height: bayer.height(),
            pattern,
            split_green,
            phases: build_phases(pattern, split_green),
        })
    }
}

/// Deferred row-strip VNG / VNG4 demosaic plan.
pub struct VngPlan<'a, T> {
    raw: &'a [T],
    width: u32,
    height: u32,
    pattern: BayerPattern,
    split_green: bool,
    phases: [PhaseCode; 4],
}

struct VngScratch<T> {
    strip: Vec<[T; 4]>,
    rx: Vec<usize>,
}

impl<T: RawFloat> VngScratch<T> {
    fn new(width: usize, rows_per_task: usize) -> Self {
        let pw = width + 4;
        let ph = rows_per_task + 4;
        Self {
            strip: vec![[T::zero(); 4]; ph * pw],
            rx: Vec::with_capacity(pw + 2),
        }
    }

    fn prepare_rx(&mut self, width: usize) {
        let target = width + 6;
        if self.rx.len() != target {
            self.rx.clear();
            self.rx
                .extend((0..target).map(|i| reflect_index(i as isize - 3, width)));
        }
    }

    fn ensure_strip(&mut self, ph: usize, pw: usize, zero: T) {
        let needed = ph * pw;
        if self.strip.len() < needed {
            self.strip.resize(needed, [zero; 4]);
        }
    }
}

impl<T: RawFloat + Send + Sync> IDemosaicPlan<T> for VngPlan<'_, T> {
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
                || VngScratch::new(width, rows_per_task),
                |scratch, (i, chunk)| {
                    let y0 = i * rows_per_task;
                    self.fill_rows_with_scratch(y0, chunk, scratch);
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
                        VngScratch::new(width, rows_per_task),
                        vec![T::zero(); row_stride * rows_per_task],
                    )
                },
                |(scratch, row_buf), (i, dst_chunk)| {
                    let y0 = i * rows_per_task;
                    let buf = &mut row_buf[..dst_chunk.len()];
                    self.fill_rows_with_scratch(y0, buf, scratch);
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

impl<T: RawFloat + Send + Sync> VngPlan<'_, T> {
    #[cfg(test)]
    fn fill_rows(&self, y0: usize, out: &mut [T]) {
        let width = self.width as usize;
        let row_stride = width * 3;
        let chunk_rows = out.len() / row_stride;
        if chunk_rows == 0 {
            return;
        }
        let mut scratch = VngScratch::new(width, chunk_rows);
        self.fill_rows_with_scratch(y0, out, &mut scratch);
    }

    fn fill_rows_with_scratch(&self, y0: usize, out: &mut [T], scratch: &mut VngScratch<T>) {
        let width = self.width as usize;
        let height = self.height as usize;
        let row_stride = width * 3;
        let chunk_rows = out.len() / row_stride;
        if chunk_rows == 0 {
            return;
        }

        if self.split_green {
            self.fill_rows_typed::<4>(y0, chunk_rows, width, height, out, scratch);
        } else {
            self.fill_rows_typed::<3>(y0, chunk_rows, width, height, out, scratch);
        }
    }

    fn fill_rows_typed<const CHANNELS: usize>(
        &self,
        y0: usize,
        chunk_rows: usize,
        width: usize,
        height: usize,
        out: &mut [T],
        scratch: &mut VngScratch<T>,
    ) {
        let split_green = CHANNELS == 4;
        let pw = width + 4;
        let ph = chunk_rows + 4;
        scratch.ensure_strip(ph, pw, T::zero());
        scratch.prepare_rx(width);
        let strip = &mut scratch.strip[..ph * pw];
        let rx = &scratch.rx;

        let half = num!(0.5);
        let quarter = num!(0.25);

        for sy in 0..ph {
            let gy = y0 as isize + sy as isize - 2;
            let ry_m1 = reflect_index(gy - 1, height) * width;
            let ry_0 = reflect_index(gy, height) * width;
            let ry_p1 = reflect_index(gy + 1, height) * width;
            let row_base = sy * pw;

            // Hoist 2-column Bayer phases for this row.
            let c0_even = color_at(self.pattern, 0, gy as i32, split_green);
            let c0_odd = color_at(self.pattern, 1, gy as i32, split_green);
            let c1_even = color_at(self.pattern, 0, gy as i32 + 1, split_green);
            let c1_odd = color_at(self.pattern, 1, gy as i32 + 1, split_green);
            let row_colors = [
                (c0_even, c0_odd, c1_even, c1_odd),
                (c0_odd, c0_even, c1_odd, c1_even),
            ];

            let left_end = 3.min(pw);
            for sx in 0..left_end {
                let gx = sx as isize - 2;
                let rx_m1 = rx[sx];
                let rx_0 = rx[sx + 1];
                let rx_p1 = rx[sx + 2];
                let (c0, ch, cv, cd) = row_colors[(gx & 1) as usize];
                let px = &mut strip[row_base + sx];
                fill_bilinear_px::<T, CHANNELS>(
                    self.raw, ry_m1, ry_0, ry_p1, rx_m1, rx_0, rx_p1, c0, ch, cv, cd, half,
                    quarter, px,
                );
            }

            // Interior columns (3..pw - 3): `rx[sx] == sx - 3`, `rx[sx+1] == sx
            // - 2`, `rx[sx+2] == sx - 1`.
            let int_end = pw.saturating_sub(3);
            if int_end > 3 {
                for sx in 3..int_end {
                    let x = sx - 2;
                    let (c0, ch, cv, cd) = row_colors[x & 1];
                    let px = &mut strip[row_base + sx];
                    fill_bilinear_px::<T, CHANNELS>(
                        self.raw,
                        ry_m1,
                        ry_0,
                        ry_p1,
                        x - 1,
                        x,
                        x + 1,
                        c0,
                        ch,
                        cv,
                        cd,
                        half,
                        quarter,
                        px,
                    );
                }
            }

            let right_start = int_end.max(left_end);
            for sx in right_start..pw {
                let gx = sx as isize - 2;
                let rx_m1 = rx[sx];
                let rx_0 = rx[sx + 1];
                let rx_p1 = rx[sx + 2];
                let (c0, ch, cv, cd) = row_colors[(gx & 1) as usize];
                let px = &mut strip[row_base + sx];
                fill_bilinear_px::<T, CHANNELS>(
                    self.raw, ry_m1, ry_0, ry_p1, rx_m1, rx_0, rx_p1, c0, ch, cv, cd, half,
                    quarter, px,
                );
            }
        }

        if let (Some(strip_f32), Some(out_f32)) = (
            crate::simd::try_cast_slice::<[T; 4], [f32; 4]>(strip),
            crate::simd::try_cast_slice_mut::<T, f32>(out),
        ) {
            vng_simd::process_rows_f32::<CHANNELS>(
                strip_f32,
                &self.phases,
                self.pattern,
                y0,
                width,
                pw,
                out_f32,
            );
            return;
        }
        if let (Some(strip_f64), Some(out_f64)) = (
            crate::simd::try_cast_slice::<[T; 4], [f64; 4]>(strip),
            crate::simd::try_cast_slice_mut::<T, f64>(out),
        ) {
            vng_simd::process_rows_f64::<CHANNELS>(
                strip_f64,
                &self.phases,
                self.pattern,
                y0,
                width,
                pw,
                out_f64,
            );
            return;
        }

        let row_stride = width * 3;
        for (dy, out_row) in out.chunks_exact_mut(row_stride).enumerate() {
            let gy = y0 + dy;
            let sy = dy + 2;
            let gy_parity = (gy & 1) * 2;
            for (x, pixel) in out_row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let sx = x + 2;
                let phase = &self.phases[gy_parity + (x & 1)];
                let center_idx = sy * pw + sx;

                let mut gradients = [T::zero(); 8];
                for term in &phase.terms {
                    let i1 = ((sy as isize + term.dy1 as isize) as usize) * pw
                        + ((sx as isize + term.dx1 as isize) as usize);
                    let i2 = ((sy as isize + term.dy2 as isize) as usize) * pw
                        + ((sx as isize + term.dx2 as isize) as usize);
                    let ch = term.channel as usize;
                    let mut diff = (strip[i1][ch] - strip[i2][ch]).abs();
                    if term.double_weight {
                        diff = diff + diff;
                    }
                    let mut mask = term.grad_mask;
                    while mask != 0 {
                        let g = mask.trailing_zeros() as usize;
                        mask &= mask - 1;
                        gradients[g] = gradients[g] + diff;
                    }
                }

                let mut minimum = gradients[0];
                let mut maximum = gradients[0];
                for &g in &gradients[1..] {
                    if g < minimum {
                        minimum = g;
                    }
                    if g > maximum {
                        maximum = g;
                    }
                }

                if maximum == T::zero() {
                    let c = &strip[center_idx];
                    pixel[0] = c[0];
                    pixel[1] = if split_green {
                        (c[1] + c[3]) * half
                    } else {
                        c[1]
                    };
                    pixel[2] = c[2];
                    continue;
                }

                let threshold = minimum + maximum * half;
                let color = color_at(self.pattern, x as i32, gy as i32, split_green);
                let mut sums = [T::zero(); 4];
                let mut count = 0_usize;

                for (index, step) in phase.neighbors.iter().enumerate() {
                    if gradients[index] <= threshold {
                        let n_idx = ((sy as isize + step.dy as isize) as usize) * pw
                            + ((sx as isize + step.dx as isize) as usize);
                        for (c, sum) in sums.iter_mut().take(CHANNELS).enumerate() {
                            *sum = *sum
                                + if c == color && step.has_alt {
                                    let alt_idx = ((sy as isize + step.alt_dy as isize) as usize)
                                        * pw
                                        + ((sx as isize + step.alt_dx as isize) as usize);
                                    (strip[center_idx][c] + strip[alt_idx][c]) * half
                                } else {
                                    strip[n_idx][c]
                                };
                        }
                        count += 1;
                    }
                }

                let own = strip[center_idx][color];
                let inv_count = T::one() / num!(count);
                let mut out_c = [T::zero(); 4];
                for c in 0..CHANNELS {
                    out_c[c] = if c == color {
                        own
                    } else {
                        own + (sums[c] - sums[color]) * inv_count
                    };
                }

                pixel[0] = out_c[0];
                pixel[1] = if split_green {
                    (out_c[1] + out_c[3]) * half
                } else {
                    out_c[1]
                };
                pixel[2] = out_c[2];
            }
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn fill_bilinear_px<T: RawFloat, const CHANNELS: usize>(
    raw: &[T],
    ry_m1: usize,
    ry_0: usize,
    ry_p1: usize,
    rx_m1: usize,
    rx_0: usize,
    rx_p1: usize,
    c0: usize,
    ch: usize,
    cv: usize,
    cd: usize,
    half: T,
    quarter: T,
    px: &mut [T; 4],
) {
    if CHANNELS == 4 {
        px[c0] = raw[ry_0 + rx_0];
        px[ch] = (raw[ry_0 + rx_m1] + raw[ry_0 + rx_p1]) * half;
        px[cv] = (raw[ry_m1 + rx_0] + raw[ry_p1 + rx_0]) * half;
        px[cd] =
            (raw[ry_m1 + rx_m1] + raw[ry_m1 + rx_p1] + raw[ry_p1 + rx_m1] + raw[ry_p1 + rx_p1])
                * quarter;
    } else if c0 == 1 {
        let cv3 = 2 - ch;
        px[1] = raw[ry_0 + rx_0];
        px[ch] = (raw[ry_0 + rx_m1] + raw[ry_0 + rx_p1]) * half;
        px[cv3] = (raw[ry_m1 + rx_0] + raw[ry_p1 + rx_0]) * half;
    } else {
        let opp = 2 - c0;
        px[c0] = raw[ry_0 + rx_0];
        px[1] = (raw[ry_m1 + rx_0] + raw[ry_p1 + rx_0] + raw[ry_0 + rx_m1] + raw[ry_0 + rx_p1])
            * quarter;
        px[opp] =
            (raw[ry_m1 + rx_m1] + raw[ry_m1 + rx_p1] + raw[ry_p1 + rx_m1] + raw[ry_p1 + rx_p1])
                * quarter;
    }
}

mod vng_simd {
    use fearless_simd::{Level, Simd, SimdBase, SimdFloat, dispatch, f32x4, f32x8, f64x4};

    use super::{PhaseCode, color_at};
    use crate::BayerPattern;

    struct FlatTermF32 {
        off1: isize,
        off2: isize,
        ch: usize,
        w: [f32; 8],
    }

    struct FlatNeighbor {
        off: isize,
        alt_off: isize,
        has_alt: bool,
    }

    struct FlatPhaseF32 {
        terms: Vec<FlatTermF32>,
        neighbors: [FlatNeighbor; 8],
        color: usize,
    }

    #[inline(always)]
    fn process_rows_f32_impl<S: Simd, const CHANNELS: usize>(
        simd: S,
        strip: &[[f32; 4]],
        flat_phases: &[FlatPhaseF32; 4],
        y0: usize,
        width: usize,
        pw: usize,
        out: &mut [f32],
    ) {
        let split_green = CHANNELS == 4;
        let row_stride = width * 3;
        let half4 = f32x4::splat(simd, 0.5);
        let zero8 = f32x8::splat(simd, 0.0);
        let zero4 = f32x4::splat(simd, 0.0);

        for (dy, out_row) in out.chunks_exact_mut(row_stride).enumerate() {
            let gy = y0 + dy;
            let sy = dy + 2;
            let gy_parity = (gy & 1) * 2;
            let phase_pair = [&flat_phases[gy_parity], &flat_phases[gy_parity + 1]];

            for (x, pixel) in out_row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let phase = phase_pair[x & 1];
                let center_idx = (sy * pw + x + 2) as isize;

                let mut grads_v = zero8;
                for t in &phase.terms {
                    let v1 = strip[(center_idx + t.off1) as usize][t.ch];
                    let v2 = strip[(center_idx + t.off2) as usize][t.ch];
                    let diff = (v1 - v2).abs();
                    let wv = f32x8::from_slice(simd, &t.w);
                    grads_v = wv.mul_add(f32x8::splat(simd, diff), grads_v);
                }
                let mut grads = [0.0_f32; 8];
                grads_v.store_slice(&mut grads);

                let mut minimum = grads[0];
                let mut maximum = grads[0];
                for &g in &grads[1..] {
                    minimum = minimum.min(g);
                    maximum = maximum.max(g);
                }

                let center = strip[center_idx as usize];
                if maximum == 0.0 {
                    pixel[0] = center[0];
                    pixel[1] = if split_green {
                        (center[1] + center[3]) * 0.5
                    } else {
                        center[1]
                    };
                    pixel[2] = center[2];
                    continue;
                }

                let threshold = minimum + maximum * 0.5;
                let color = phase.color;
                let mut sums_v = zero4;
                let mut count = 0_usize;

                for (index, step) in phase.neighbors.iter().enumerate() {
                    if grads[index] <= threshold {
                        let mut nb = strip[(center_idx + step.off) as usize];
                        if step.has_alt {
                            let alt = strip[(center_idx + step.alt_off) as usize];
                            nb[color] = (center[color] + alt[color]) * 0.5;
                        }
                        sums_v += f32x4::from_slice(simd, &nb);
                        count += 1;
                    }
                }

                let own_s = center[color];
                let mut sums = [0.0_f32; 4];
                sums_v.store_slice(&mut sums);
                let inv_count = 1.0_f32 / count as f32;
                let diff_v = (sums_v - f32x4::splat(simd, sums[color]))
                    * f32x4::splat(simd, inv_count)
                    + f32x4::splat(simd, own_s);
                let mut out_c = [0.0_f32; 4];
                let _ = half4;
                diff_v.store_slice(&mut out_c);
                out_c[color] = own_s;

                pixel[0] = out_c[0];
                pixel[1] = if split_green {
                    (out_c[1] + out_c[3]) * 0.5
                } else {
                    out_c[1]
                };
                pixel[2] = out_c[2];
            }
        }
    }

    pub(super) fn process_rows_f32<const CHANNELS: usize>(
        strip: &[[f32; 4]],
        phases: &[PhaseCode; 4],
        pattern: BayerPattern,
        y0: usize,
        width: usize,
        pw: usize,
        out: &mut [f32],
    ) {
        let split_green = CHANNELS == 4;
        let pwi = pw as isize;
        let flat_phases: [FlatPhaseF32; 4] = std::array::from_fn(|idx| {
            let phase = &phases[idx];
            let terms = phase
                .terms
                .iter()
                .map(|t| {
                    let wt = if t.double_weight { 2.0_f32 } else { 1.0_f32 };
                    let w = std::array::from_fn(|g| {
                        if (t.grad_mask & (1 << g)) != 0 {
                            wt
                        } else {
                            0.0_f32
                        }
                    });
                    FlatTermF32 {
                        off1: t.dy1 as isize * pwi + t.dx1 as isize,
                        off2: t.dy2 as isize * pwi + t.dx2 as isize,
                        ch: t.channel as usize,
                        w,
                    }
                })
                .collect();
            let neighbors = phase.neighbors.map(|n| FlatNeighbor {
                off: n.dy as isize * pwi + n.dx as isize,
                alt_off: n.alt_dy as isize * pwi + n.alt_dx as isize,
                has_alt: n.has_alt,
            });
            let row = (idx / 2) as i32;
            let col = (idx % 2) as i32;
            FlatPhaseF32 {
                terms,
                neighbors,
                color: color_at(pattern, col, row, split_green),
            }
        });

        dispatch!(Level::new(), simd => process_rows_f32_impl::<_, CHANNELS>(
            simd, strip, &flat_phases, y0, width, pw, out
        ));
    }

    struct FlatTermF64 {
        off1: isize,
        off2: isize,
        ch: usize,
        w_lo: [f64; 4],
        w_hi: [f64; 4],
    }

    struct FlatPhaseF64 {
        terms: Vec<FlatTermF64>,
        neighbors: [FlatNeighbor; 8],
        color: usize,
    }

    #[inline(always)]
    fn process_rows_f64_impl<S: Simd, const CHANNELS: usize>(
        simd: S,
        strip: &[[f64; 4]],
        flat_phases: &[FlatPhaseF64; 4],
        y0: usize,
        width: usize,
        pw: usize,
        out: &mut [f64],
    ) {
        let split_green = CHANNELS == 4;
        let row_stride = width * 3;
        let zero4 = f64x4::splat(simd, 0.0);

        for (dy, out_row) in out.chunks_exact_mut(row_stride).enumerate() {
            let gy = y0 + dy;
            let sy = dy + 2;
            let gy_parity = (gy & 1) * 2;
            let phase_pair = [&flat_phases[gy_parity], &flat_phases[gy_parity + 1]];

            for (x, pixel) in out_row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let phase = phase_pair[x & 1];
                let center_idx = (sy * pw + x + 2) as isize;

                let mut glo = zero4;
                let mut ghi = zero4;
                for t in &phase.terms {
                    let v1 = strip[(center_idx + t.off1) as usize][t.ch];
                    let v2 = strip[(center_idx + t.off2) as usize][t.ch];
                    let d = f64x4::splat(simd, (v1 - v2).abs());
                    glo = f64x4::from_slice(simd, &t.w_lo).mul_add(d, glo);
                    ghi = f64x4::from_slice(simd, &t.w_hi).mul_add(d, ghi);
                }
                let mut grads = [0.0_f64; 8];
                glo.store_slice(&mut grads[0..4]);
                ghi.store_slice(&mut grads[4..8]);

                let mut minimum = grads[0];
                let mut maximum = grads[0];
                for &g in &grads[1..] {
                    minimum = minimum.min(g);
                    maximum = maximum.max(g);
                }

                let center = strip[center_idx as usize];
                if maximum == 0.0 {
                    pixel[0] = center[0];
                    pixel[1] = if split_green {
                        (center[1] + center[3]) * 0.5
                    } else {
                        center[1]
                    };
                    pixel[2] = center[2];
                    continue;
                }

                let threshold = minimum + maximum * 0.5;
                let color = phase.color;
                let mut sums_v = zero4;
                let mut count = 0_usize;

                for (index, step) in phase.neighbors.iter().enumerate() {
                    if grads[index] <= threshold {
                        let mut nb = strip[(center_idx + step.off) as usize];
                        if step.has_alt {
                            let alt = strip[(center_idx + step.alt_off) as usize];
                            nb[color] = (center[color] + alt[color]) * 0.5;
                        }
                        sums_v += f64x4::from_slice(simd, &nb);
                        count += 1;
                    }
                }

                let own_s = center[color];
                let mut sums = [0.0_f64; 4];
                sums_v.store_slice(&mut sums);
                let inv_count = 1.0_f64 / count as f64;
                let diff_v = (sums_v - f64x4::splat(simd, sums[color]))
                    * f64x4::splat(simd, inv_count)
                    + f64x4::splat(simd, own_s);
                let mut out_c = [0.0_f64; 4];
                diff_v.store_slice(&mut out_c);
                out_c[color] = own_s;

                pixel[0] = out_c[0];
                pixel[1] = if split_green {
                    (out_c[1] + out_c[3]) * 0.5
                } else {
                    out_c[1]
                };
                pixel[2] = out_c[2];
            }
        }
    }

    pub(super) fn process_rows_f64<const CHANNELS: usize>(
        strip: &[[f64; 4]],
        phases: &[PhaseCode; 4],
        pattern: BayerPattern,
        y0: usize,
        width: usize,
        pw: usize,
        out: &mut [f64],
    ) {
        let split_green = CHANNELS == 4;
        let pwi = pw as isize;
        let flat_phases: [FlatPhaseF64; 4] = std::array::from_fn(|idx| {
            let phase = &phases[idx];
            let terms = phase
                .terms
                .iter()
                .map(|t| {
                    let wt = if t.double_weight { 2.0_f64 } else { 1.0_f64 };
                    let w_lo = std::array::from_fn(|g| {
                        if (t.grad_mask & (1 << g)) != 0 {
                            wt
                        } else {
                            0.0_f64
                        }
                    });
                    let w_hi = std::array::from_fn(|g| {
                        if (t.grad_mask & (1 << (g + 4))) != 0 {
                            wt
                        } else {
                            0.0_f64
                        }
                    });
                    FlatTermF64 {
                        off1: t.dy1 as isize * pwi + t.dx1 as isize,
                        off2: t.dy2 as isize * pwi + t.dx2 as isize,
                        ch: t.channel as usize,
                        w_lo,
                        w_hi,
                    }
                })
                .collect();
            let neighbors = phase.neighbors.map(|n| FlatNeighbor {
                off: n.dy as isize * pwi + n.dx as isize,
                alt_off: n.alt_dy as isize * pwi + n.alt_dx as isize,
                has_alt: n.has_alt,
            });
            let row = (idx / 2) as i32;
            let col = (idx % 2) as i32;
            FlatPhaseF64 {
                terms,
                neighbors,
                color: color_at(pattern, col, row, split_green),
            }
        });

        dispatch!(Level::new(), simd => process_rows_f64_impl::<_, CHANNELS>(
            simd, strip, &flat_phases, y0, width, pw, out
        ));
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

fn build_phases(pattern: BayerPattern, split_green: bool) -> [PhaseCode; 4] {
    std::array::from_fn(|idx| {
        let row = (idx / 2) as i32;
        let col = (idx % 2) as i32;
        let terms = TERMS
            .iter()
            .filter_map(|&[y1, x1, y2, x2, weight, gradients]| {
                let color = color_at(pattern, col + x1 as i32, row + y1 as i32, split_green);
                if color_at(pattern, col + x2 as i32, row + y2 as i32, split_green) != color {
                    return None;
                }
                let diagonal = if color_at(pattern, col + 1, row, split_green) == color
                    && color_at(pattern, col, row + 1, split_green) == color
                {
                    2
                } else {
                    1
                };
                if (y1 - y2).abs() == diagonal && (x1 - x2).abs() == diagonal {
                    return None;
                }
                Some(CodeTerm {
                    dy1: y1 as i8,
                    dx1: x1 as i8,
                    dy2: y2 as i8,
                    dx2: x2 as i8,
                    channel: color as u8,
                    double_weight: weight == 2,
                    grad_mask: gradients as u8,
                })
            })
            .collect();

        let phase = color_at(pattern, col, row, split_green);
        let neighbors = NEIGHBORS.map(|(y, x)| {
            let has_alt = color_at(pattern, col + x, row + y, split_green) != phase
                && color_at(pattern, col + x * 2, row + y * 2, split_green) == phase;
            NeighborStep {
                dy: y as i8,
                dx: x as i8,
                alt_dy: (y * 2) as i8,
                alt_dx: (x * 2) as i8,
                has_alt,
            }
        });
        PhaseCode { terms, neighbors }
    })
}

const fn color_at(pattern: BayerPattern, col: i32, row: i32, split_green: bool) -> usize {
    match pattern.channel_at(col.rem_euclid(2) as u32, row.rem_euclid(2) as u32) {
        BayerChannel::R => 0,
        BayerChannel::GRedRow => 1,
        BayerChannel::B => 2,
        BayerChannel::GBlueRow => {
            if split_green {
                3
            } else {
                1
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BayerPattern;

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
    fn fixed_16x16_rggb_vng_and_vng4_match_snapshots() {
        let width = 16_usize;
        let height = 16_usize;
        let samples = seeded_mosaic::<f32>(width, height, 0x564E_4733_4334_5F31);
        let mosaic = MonoImage::from_raw(width as u32, height as u32, samples).unwrap();

        let vng = DemosaicVng
            .plan(&mosaic, BayerPattern::RGGB, false)
            .unwrap()
            .render()
            .unwrap();
        insta::assert_snapshot!(
            "vng_3color_16x16_rggb_matches_snapshot",
            super::super::test_support::format_rgb_3dp(&vng)
        );

        let vng4 = DemosaicVng
            .plan(&mosaic, BayerPattern::RGGB, true)
            .unwrap()
            .render()
            .unwrap();
        insta::assert_snapshot!(
            "vng4_split_green_16x16_rggb_matches_snapshot",
            super::super::test_support::format_rgb_3dp(&vng4)
        );
    }

    #[test]
    fn phase_plans_match_3color_and_4color_counts() {
        for pattern in BayerPattern::ALL {
            let p4 = build_phases(pattern, true);
            let terms4: usize = p4.iter().map(|p| p.terms.len()).sum::<usize>() * 4;
            let alt4: usize = p4
                .iter()
                .flat_map(|p| p.neighbors)
                .filter(|n| n.has_alt)
                .count()
                * 4;
            assert_eq!(terms4, 512, "{pattern} 4-color term count");
            assert_eq!(alt4, 128, "{pattern} 4-color alternate count");

            let p3 = build_phases(pattern, false);
            let terms3: usize = p3.iter().map(|p| p.terms.len()).sum::<usize>() * 4;
            let alt3: usize = p3
                .iter()
                .flat_map(|p| p.neighbors)
                .filter(|n| n.has_alt)
                .count()
                * 4;
            assert_eq!(terms3, 544, "{pattern} 3-color term count");
            assert_eq!(alt3, 96, "{pattern} 3-color alternate count");
        }
    }

    #[test]
    fn vng_and_vng4_differ_on_unbalanced_green_and_preserve_measured_samples() {
        let width = 16_u32;
        let height = 16_u32;
        let pattern = BayerPattern::GBRG;
        let mut samples = vec![0.0_f32; (width * height) as usize];
        for y in 0..height {
            for x in 0..width {
                samples[(y * width + x) as usize] = match pattern.channel_at(x, y) {
                    BayerChannel::R => 0.25,
                    BayerChannel::GRedRow => 1.0,
                    BayerChannel::GBlueRow => 3.0,
                    BayerChannel::B => 0.75,
                };
            }
        }
        let mosaic = MonoImage::from_raw(width, height, samples).unwrap();

        let vng = DemosaicVng
            .plan(&mosaic, pattern, false)
            .unwrap()
            .render()
            .unwrap();
        let vng4 = DemosaicVng
            .plan(&mosaic, pattern, true)
            .unwrap()
            .render()
            .unwrap();

        // 4-color VNG4 averages G1 and G2 cleanly to 2.0 everywhere.
        for y in 0..height {
            for x in 0..width {
                let p4 = vng4.get_pixel(x, y).0;
                assert!((p4[0] - 0.25).abs() < 1e-6);
                assert!((p4[1] - 2.0).abs() < 1e-6);
                assert!((p4[2] - 0.75).abs() < 1e-6);
            }
        }

        // 3-color VNG preserves measured G1 (1.0) and G2 (3.0) bit-exactly.
        let mut saw_difference = false;
        for y in 0..height {
            for x in 0..width {
                let p3 = vng.get_pixel(x, y).0;
                let raw = mosaic.get_pixel(x, y)[0];
                match pattern.channel_at(x, y) {
                    BayerChannel::R => assert_eq!(p3[0].to_bits(), raw.to_bits()),
                    BayerChannel::GRedRow | BayerChannel::GBlueRow => {
                        assert_eq!(p3[1].to_bits(), raw.to_bits());
                        saw_difference = true;
                    }
                    BayerChannel::B => assert_eq!(p3[2].to_bits(), raw.to_bits()),
                }
            }
        }
        assert!(saw_difference);
        assert_ne!(vng, vng4);
    }

    #[test]
    fn uniform_and_colored_constants_are_preserved_everywhere() {
        let width = 16_u32;
        let height = 16_u32;
        for split_green in [false, true] {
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
                    let out = DemosaicVng
                        .plan(&mosaic, pattern, split_green)
                        .unwrap()
                        .render()
                        .unwrap();
                    for y in 0..height {
                        for x in 0..width {
                            let [ro, go, bo] = out.get_pixel(x, y).0;
                            assert!(
                                (ro - r).abs() < 1e-5
                                    && (go - g).abs() < 1e-5
                                    && (bo - b).abs() < 1e-5,
                                "split={split_green} {pattern} at ({x},{y}): got [{ro}, {go}, {bo}] expected [{r}, {g}, {b}]"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn signed_zero_crossing_ramp_is_exact() {
        let width = 16_u32;
        let height = 16_u32;
        let value =
            |x: u32, y: u32| -> f32 { (x as f32).mul_add(0.03, (y as f32).mul_add(0.02, -0.35)) };
        let samples = (0..width * height)
            .map(|i| value(i % width, i / width))
            .collect::<Vec<_>>();
        let mosaic = MonoImage::from_raw(width, height, samples).unwrap();
        for split_green in [false, true] {
            for pattern in BayerPattern::ALL {
                let out = DemosaicVng
                    .plan(&mosaic, pattern, split_green)
                    .unwrap()
                    .render()
                    .unwrap();
                for y in 2..height - 2 {
                    for x in 2..width - 2 {
                        let expected = value(x, y);
                        for (ch, &actual) in out.get_pixel(x, y).0.iter().enumerate() {
                            assert!(
                                (actual - expected).abs() < 1e-5,
                                "split={split_green} {pattern} ch={ch} at ({x},{y}): {actual} vs {expected}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn positive_scale_shift_and_sign_invariance_hold_in_f32_and_f64() {
        let width = 16_u32;
        let height = 16_u32;
        let base_f32 = seeded_mosaic::<f32>(width as usize, height as usize, 0xABCD_1234);
        let base_f64 = seeded_mosaic::<f64>(width as usize, height as usize, 0xABCD_1234);

        for split_green in [false, true] {
            let m32 = MonoImage::from_raw(width, height, base_f32.clone()).unwrap();
            let o32 = DemosaicVng
                .plan(&m32, BayerPattern::RGGB, split_green)
                .unwrap()
                .render()
                .unwrap();

            for &scale in &[1.0e-12_f32, 1.0e-4, 1.0e4, 1.0e12] {
                let scaled = base_f32.iter().map(|&v| v * scale).collect();
                let ms = MonoImage::from_raw(width, height, scaled).unwrap();
                let os = DemosaicVng
                    .plan(&ms, BayerPattern::RGGB, split_green)
                    .unwrap()
                    .render()
                    .unwrap();
                for (a, b) in os.as_raw().iter().zip(o32.as_raw().iter()) {
                    let expected = *b * scale;
                    let tol = 1.0e-5 * expected.abs().max(scale);
                    assert!(
                        (*a - expected).abs() <= tol,
                        "f32 scale {scale}: {a} vs {expected}"
                    );
                }
            }

            let negated = base_f32.iter().map(|&v| -v).collect();
            let mn = MonoImage::from_raw(width, height, negated).unwrap();
            let on = DemosaicVng
                .plan(&mn, BayerPattern::RGGB, split_green)
                .unwrap()
                .render()
                .unwrap();
            for (a, b) in on.as_raw().iter().zip(o32.as_raw().iter()) {
                assert!((*a + *b).abs() <= 1.0e-5, "sign symmetry: {a} vs -{b}");
            }

            let shift = 1.5_f32;
            let shifted = base_f32.iter().map(|&v| v + shift).collect();
            let msh = MonoImage::from_raw(width, height, shifted).unwrap();
            let osh = DemosaicVng
                .plan(&msh, BayerPattern::RGGB, split_green)
                .unwrap()
                .render()
                .unwrap();
            for (a, b) in osh.as_raw().iter().zip(o32.as_raw().iter()) {
                let expected = *b + shift;
                assert!((*a - expected).abs() <= 2.0e-5, "shift: {a} vs {expected}");
            }

            let m64 = MonoImage::from_raw(width, height, base_f64.clone()).unwrap();
            let o64 = DemosaicVng
                .plan(&m64, BayerPattern::GBRG, split_green)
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
            let os64 = DemosaicVng
                .plan(&ms64, BayerPattern::GBRG, split_green)
                .unwrap()
                .render()
                .unwrap();
            for (a, b) in os64.as_raw().iter().zip(o64.as_raw().iter()) {
                let expected = *b * scale64;
                let tol = 1.0e-11 * expected.abs().max(scale64);
                assert!((*a - expected).abs() <= tol, "f64 scale: {a} vs {expected}");
            }
        }
    }

    #[test]
    fn horizontal_and_vertical_flip_symmetry_hold() {
        let width = 20_usize;
        let height = 18_usize;
        let base = seeded_mosaic::<f32>(width, height, 0x464C_4950_5F56);
        let h_in = flip_h(&base, width, height);
        let v_in = flip_v(&base, width, height);
        let m_base = MonoImage::from_raw(width as u32, height as u32, base).unwrap();
        let m_h = MonoImage::from_raw(width as u32, height as u32, h_in).unwrap();
        let m_v = MonoImage::from_raw(width as u32, height as u32, v_in).unwrap();

        for split_green in [false, true] {
            for pattern in BayerPattern::ALL {
                let o_base = DemosaicVng
                    .plan(&m_base, pattern, split_green)
                    .unwrap()
                    .render()
                    .unwrap();
                let o_h = DemosaicVng
                    .plan(&m_h, flip_pattern_h(pattern), split_green)
                    .unwrap()
                    .render()
                    .unwrap();
                let o_v = DemosaicVng
                    .plan(&m_v, flip_pattern_v(pattern), split_green)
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
                                "H-flip split={split_green} {pattern} ({x},{y}) ch={ch}: {} vs {}",
                                pb[ch],
                                ph[ch]
                            );
                            assert!(
                                (pb[ch] - pv[ch]).abs() < 2.0e-4,
                                "V-flip split={split_green} {pattern} ({x},{y}) ch={ch}: {} vs {}",
                                pb[ch],
                                pv[ch]
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn tiny_images_and_row_chunking_are_consistent() {
        for split_green in [false, true] {
            for (w, h) in [(2_u32, 2_u32), (3, 3), (5, 7), (15, 11)] {
                let samples = seeded_mosaic::<f32>(w as usize, h as usize, 0x5449_4E59);
                let mosaic = MonoImage::from_raw(w, h, samples).unwrap();
                let plan = DemosaicVng
                    .plan(&mosaic, BayerPattern::GRBG, split_green)
                    .unwrap();

                let stride = w as usize * 3;
                let mut chunked = vec![0.0_f32; w as usize * h as usize * 3];
                for y0 in (0..h as usize).step_by(2) {
                    let rows = 2.min(h as usize - y0);
                    plan.fill_rows(y0, &mut chunked[y0 * stride..(y0 + rows) * stride]);
                }
                let full = plan.render().unwrap();
                assert!(full.as_raw().iter().all(|v| v.is_finite()));
                assert_eq!(full.as_raw(), &chunked);
            }

            for (w, h) in [(1_u32, 8_u32), (8, 1)] {
                let mosaic = MonoImage::from_raw(w, h, vec![0.0_f32; (w * h) as usize]).unwrap();
                assert!(matches!(
                    DemosaicVng.plan(&mosaic, BayerPattern::GBRG, split_green),
                    Err(DemosaicError::InvalidInput(_))
                ));
            }
        }
    }
}
