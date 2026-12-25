use generic_num::num;

use super::protocol::{IDemosaicPlan, render_row_streaming, render_row_streaming_mapped};
use crate::error::DemosaicError;
use crate::{BayerChannel, BayerPattern, MonoImage, RawFloat};

const CH_R: u8 = BayerChannel::R as u8;
const CH_G: u8 = BayerChannel::GRedRow as u8;
const CH_B: u8 = BayerChannel::B as u8;

pub struct LinearPlan<'a, T> {
    raw: &'a [T],
    width: u32,
    height: u32,
    pattern: BayerPattern,
}

impl<T: RawFloat + Send + Sync> IDemosaicPlan<T> for LinearPlan<'_, T> {
    fn dimensions(&self) -> (u32, u32) { (self.width, self.height) }

    fn render_into(
        self,
        dst: &mut [T],
        post: impl Fn(&mut [T]) + Sync,
    ) -> Result<(), DemosaicError> {
        render_row_streaming(
            self.width,
            self.height,
            dst,
            |y0, out| self.fill_rows(y0, out),
            post,
        )
    }

    fn render_into_mapped<Out: Send>(
        self,
        dst: &mut [Out],
        write_segment: impl Fn(&mut [T], &mut [Out]) + Sync,
    ) -> Result<(), DemosaicError> {
        render_row_streaming_mapped(
            self.width,
            self.height,
            dst,
            |y0, out| self.fill_rows(y0, out),
            write_segment,
        )
    }
}

impl<T: RawFloat + Send + Sync> LinearPlan<'_, T> {
    fn fill_rows(&self, y0: usize, out: &mut [T]) {
        let row_stride = self.width as usize * 3;
        for (dy, row) in out.chunks_exact_mut(row_stride).enumerate() {
            self.fill_row(y0 + dy, row);
        }
    }

    fn fill_row(&self, y: usize, out: &mut [T]) {
        let (width, height) = (self.width, self.height);
        let (w, h) = (width as usize, height as usize);
        let yu = y as u32;
        let pattern = self.pattern;
        let raw = self.raw;

        if y == 0 || y == h - 1 {
            for x in 0..width {
                write_pixel_checked(raw, width, height, x, yu, pattern.channel_at(x, yu), out);
            }
            return;
        }

        let prev = &raw[(y - 1) * w..y * w];
        let cur = &raw[y * w..(y + 1) * w];
        let next = &raw[(y + 1) * w..(y + 2) * w];

        match (pattern.channel_at(0, yu), pattern.channel_at(1, yu)) {
            (BayerChannel::R, BayerChannel::GRedRow) => {
                interior_row::<T, CH_R, CH_G>(prev, cur, next, out);
            }
            (BayerChannel::GRedRow, BayerChannel::R) => {
                interior_row::<T, CH_G, CH_R>(prev, cur, next, out);
            }
            (BayerChannel::GBlueRow, BayerChannel::B) => {
                interior_row::<T, { BayerChannel::GBlueRow as u8 }, CH_B>(prev, cur, next, out);
            }
            (BayerChannel::B, BayerChannel::GBlueRow) => {
                interior_row::<T, CH_B, { BayerChannel::GBlueRow as u8 }>(prev, cur, next, out);
            }
            _ => unreachable!("rows in a Bayer tile are always R/G or G/B"),
        }

        write_pixel_checked(raw, width, height, 0, yu, pattern.channel_at(0, yu), out);
        if width > 1 {
            let x = width - 1;
            write_pixel_checked(raw, width, height, x, yu, pattern.channel_at(x, yu), out);
        }
    }
}
#[inline(always)]
const fn idx(width: u32, x: u32, y: u32) -> usize { y as usize * width as usize + x as usize }

// ---------- Checked path: used only for border rows/columns ----------

fn diagonal_checked<T>(raw: &[T], width: u32, height: u32, x: u32, y: u32) -> T
where
    T: RawFloat,
{
    let mut count = 0_u32;
    let mut sum = T::zero();
    if x > 0 && y > 0 {
        sum = sum + raw[idx(width, x - 1, y - 1)];
        count += 1;
    }
    if x + 1 < width && y > 0 {
        sum = sum + raw[idx(width, x + 1, y - 1)];
        count += 1;
    }
    if x > 0 && y + 1 < height {
        sum = sum + raw[idx(width, x - 1, y + 1)];
        count += 1;
    }
    if x + 1 < width && y + 1 < height {
        sum = sum + raw[idx(width, x + 1, y + 1)];
        count += 1;
    }
    sum / num!(count.max(1))
}

fn neighbour_checked<T>(raw: &[T], width: u32, height: u32, x: u32, y: u32) -> T
where
    T: RawFloat,
{
    let mut count = 0_u32;
    let mut sum = T::zero();
    if x > 0 {
        sum = sum + raw[idx(width, x - 1, y)];
        count += 1;
    }
    if x + 1 < width {
        sum = sum + raw[idx(width, x + 1, y)];
        count += 1;
    }
    if y > 0 {
        sum = sum + raw[idx(width, x, y - 1)];
        count += 1;
    }
    if y + 1 < height {
        sum = sum + raw[idx(width, x, y + 1)];
        count += 1;
    }
    sum / num!(count.max(1))
}

fn left_right_checked<T>(raw: &[T], width: u32, x: u32, y: u32) -> T
where
    T: RawFloat,
{
    let mut count = 0_u32;
    let mut sum = T::zero();
    if x > 0 {
        sum = sum + raw[idx(width, x - 1, y)];
        count += 1;
    }
    if x + 1 < width {
        sum = sum + raw[idx(width, x + 1, y)];
        count += 1;
    }
    sum / num!(count.max(1))
}

fn top_down_checked<T>(raw: &[T], width: u32, height: u32, x: u32, y: u32) -> T
where
    T: RawFloat,
{
    let mut count = 0_u32;
    let mut sum = T::zero();
    if y > 0 {
        sum = sum + raw[idx(width, x, y - 1)];
        count += 1;
    }
    if y + 1 < height {
        sum = sum + raw[idx(width, x, y + 1)];
        count += 1;
    }
    sum / num!(count.max(1))
}

#[inline(always)]
fn write_pixel_checked<T>(
    raw_mosaic: &[T],
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    channel: BayerChannel,
    out_row: &mut [T],
) where
    T: RawFloat,
{
    let o = x as usize * 3;
    let centre = raw_mosaic[idx(width, x, y)];
    match channel {
        BayerChannel::R => {
            out_row[o] = centre;
            out_row[o + 1] = neighbour_checked(raw_mosaic, width, height, x, y);
            out_row[o + 2] = diagonal_checked(raw_mosaic, width, height, x, y);
        }
        BayerChannel::GRedRow => {
            out_row[o] = left_right_checked(raw_mosaic, width, x, y);
            out_row[o + 1] = centre;
            out_row[o + 2] = top_down_checked(raw_mosaic, width, height, x, y);
        }
        BayerChannel::B => {
            out_row[o] = diagonal_checked(raw_mosaic, width, height, x, y);
            out_row[o + 1] = neighbour_checked(raw_mosaic, width, height, x, y);
            out_row[o + 2] = centre;
        }
        BayerChannel::GBlueRow => {
            out_row[o] = top_down_checked(raw_mosaic, width, height, x, y);
            out_row[o + 1] = centre;
            out_row[o + 2] = left_right_checked(raw_mosaic, width, x, y);
        }
    }
}

// ---------- Fast path: interior pixels, channel known at compile time
// ----------

/// Interpolates one interior pixel (`1 <= x < w-1`) of channel `CH`.
/// `p`, `c`, `n` are the previous, current and next mosaic rows.
#[inline(always)]
fn interior_px<T, const CH: u8>(p: &[T], c: &[T], n: &[T], x: usize, out: &mut [T])
where
    T: RawFloat,
{
    let two = num!(2);
    let four = num!(4);
    let (l, r, t, b) = (c[x - 1], c[x + 1], p[x], n[x]);
    let ctr = c[x];
    let rgb = match CH {
        CH_R | CH_B => {
            let cross = (l + r + t + b) / four;
            let diag = (p[x - 1] + p[x + 1] + n[x - 1] + n[x + 1]) / four;
            if CH == CH_R {
                [ctr, cross, diag]
            } else {
                [diag, cross, ctr]
            }
        }
        CH_G => [(l + r) / two, ctr, (t + b) / two],
        // G2
        _ => [(t + b) / two, ctr, (l + r) / two],
    };
    out[x * 3..x * 3 + 3].copy_from_slice(&rgb);
}

/// Fills `x` in `1..w-1` of one row. `CE` / `CO` are the channels at even /
/// odd `x`.
#[inline(always)]
fn interior_row<T, const CE: u8, const CO: u8>(prev: &[T], cur: &[T], next: &[T], out: &mut [T])
where
    T: RawFloat,
{
    let w = cur.len();
    assert!(prev.len() == w && next.len() == w && out.len() == 3 * w);
    let mut x = 1; // odd -> CO, then even -> CE, ...
    while x + 2 < w {
        interior_px::<T, CO>(prev, cur, next, x, out);
        interior_px::<T, CE>(prev, cur, next, x + 1, out);
        x += 2;
    }
    if x + 1 < w {
        interior_px::<T, CO>(prev, cur, next, x, out);
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DemosaicLinear;

impl DemosaicLinear {
    pub fn plan<'a, T>(
        &self,
        bayer: &'a MonoImage<T>,
        pattern: BayerPattern,
    ) -> Result<LinearPlan<'a, T>, DemosaicError>
    where
        T: RawFloat + Send + Sync,
    {
        Ok(LinearPlan {
            raw: bayer.as_raw(),
            width: bayer.width(),
            height: bayer.height(),
            pattern,
        })
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64", test))]
mod tests {
    use super::*;

    fn image_3x3() -> MonoImage<f32> {
        MonoImage::from_raw(3, 3, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]).unwrap()
    }

    #[test]
    fn test_linear_rggb() -> mischief::Result<()> {
        let output = DemosaicLinear
            .plan(&image_3x3(), BayerPattern::RGGB)?
            .render()?;
        insta::assert_snapshot!(crate::demosaic::test_support::format_rgb_3dp(&output));
        Ok(())
    }

    #[test]
    fn test_linear_bggr() -> mischief::Result<()> {
        let output = DemosaicLinear
            .plan(&image_3x3(), BayerPattern::BGGR)?
            .render()?;
        insta::assert_snapshot!(crate::demosaic::test_support::format_rgb_3dp(&output));
        Ok(())
    }

    #[test]
    fn test_linear_grbg() -> mischief::Result<()> {
        let output = DemosaicLinear
            .plan(&image_3x3(), BayerPattern::GRBG)?
            .render()?;
        insta::assert_snapshot!(crate::demosaic::test_support::format_rgb_3dp(&output));
        Ok(())
    }

    #[test]
    fn test_linear_gbrg() -> mischief::Result<()> {
        let output = DemosaicLinear
            .plan(&image_3x3(), BayerPattern::GBRG)?
            .render()?;
        insta::assert_snapshot!(crate::demosaic::test_support::format_rgb_3dp(&output));
        Ok(())
    }
}
