use fornax_codec::SampleFormat;
use fornax_large_alloc::zeroed_samples;
use rayon::prelude::*;

use crate::decoder::sony::error::invalid;
use crate::decoder::sony::samples::{Geometry, buffer_u16, chunk};
use crate::decoder::sony::{CodecError, DecodeRequest, SampleBuffer};

pub fn curve(knots: Option<[u16; 4]>) -> Vec<u16> {
    let Some(knots) = knots else {
        return (0..4096_u32)
            .map(|value| value.min(u32::from(u16::MAX)) as u16)
            .collect();
    };
    let mut points = [0_u32; 6];
    points[5] = 4095;
    for (index, knot) in knots.into_iter().enumerate() {
        points[index + 1] = (u32::from(knot) >> 2) & 0x0fff;
    }
    let mut values = (0..4096_u32)
        .map(|value| value.min(u32::from(u16::MAX)) as u16)
        .collect::<Vec<_>>();
    for level in 0..5 {
        let start = points[level] + 1;
        let end = points[level + 1].min(4095);
        for index in start..=end {
            values[index as usize] = values[index as usize - 1].wrapping_add(1_u16 << level);
        }
    }
    values
}

pub fn white_level(knots: Option<[u16; 4]>) -> u16 {
    curve(knots).last().copied().unwrap_or(16_383)
}

pub fn decode(
    request: &DecodeRequest<'_>,
    curve_knots: Option<[u16; 4]>,
) -> Result<SampleBuffer, CodecError> {
    if request.sample_format != SampleFormat::Integer {
        return Err(invalid("Sony ARW2 requires integer samples"));
    }
    let geometry = Geometry::new(
        request.width,
        request.height,
        request.chunk_width,
        request.chunk_height,
        request.chunks.len(),
    )?;
    if geometry.chunk_width != geometry.width || geometry.chunk_height != geometry.height {
        return Err(invalid("Sony ARW2 requires one whole-image chunk"));
    }
    let encoded = chunk(request.source, request.chunks[0])?;
    let sample_count = geometry
        .width
        .checked_mul(geometry.height)
        .ok_or_else(|| invalid("Sony ARW2 sample count overflows"))?;
    if encoded.len() < sample_count {
        return Err(invalid(format!(
            "Sony ARW2 strip is truncated: {} bytes, expected {sample_count}",
            encoded.len()
        )));
    }
    let curve = Curve::new(curve_knots);
    let mut output = zeroed_samples::<u16>(sample_count).map_err(|e| invalid(e.to_string()))?;
    const BAND_ROWS: usize = 32;
    let width = geometry.width;
    output
        .par_chunks_mut(width * BAND_ROWS)
        .enumerate()
        .for_each(|(band_idx, band)| {
            let start_row = band_idx * BAND_ROWS;
            for (local_row, values) in band.chunks_exact_mut(width).enumerate() {
                let start = (start_row + local_row) * width;
                curve.decode_row(&encoded[start..start + width], values);
            }
        });
    buffer_u16(geometry.width, geometry.height, output)
}

struct Curve {
    even_table: Box<[(u16, u16); 2048]>,
}

impl Curve {
    fn new(knots: Option<[u16; 4]>) -> Self {
        let curve = curve(knots);
        let mut even_table = vec![(0_u16, 0_u16); 2048];
        for (i, slot) in even_table.iter_mut().enumerate() {
            let index = i << 1;
            let center = curve[index];
            let lower = if index > 0 { curve[index - 1] } else { center };
            let upper = curve.get(index + 1).copied().unwrap_or(center);
            let base = if center == 0 {
                0
            } else {
                center - (upper - lower + 2) / 4
            };
            *slot = (base, upper - lower);
        }
        Self {
            even_table: even_table.into_boxed_slice().try_into().unwrap(),
        }
    }

    fn decode_row(&self, source: &[u8], output: &mut [u16]) {
        let mut random = u32::from(u16::from_le_bytes([
            source.first().copied().unwrap_or(0),
            source.get(1).copied().unwrap_or(0),
        ]));
        let mut column = 0_usize;
        let mut offset = 0_usize;
        while column + 30 < output.len() {
            if let Some(bytes16) = source.get(offset..offset + 16) {
                let raw = u128::from_le_bytes(bytes16.try_into().expect("16 bytes"));
                let header = raw as u32;
                let maximum_index = ((header >> 22) & 0x0f) as usize;
                let minimum_index = ((header >> 26) & 0x0f) as usize;
                if maximum_index != minimum_index {
                    let maximum = (header & 0x7ff) as u16;
                    let minimum = ((header >> 11) & 0x7ff) as u16;
                    let diff = i32::from(maximum) - i32::from(minimum);
                    let shift = u32::from(diff >= 0x80)
                        + u32::from(diff >= 0x100)
                        + u32::from(diff >= 0x200)
                        + u32::from(diff >= 0x400);
                    let mut bits = raw >> 30;
                    let dst = &mut output[column..column + 31];
                    for index in 0..16 {
                        let raw_val = if index == maximum_index {
                            maximum
                        } else if index == minimum_index {
                            minimum
                        } else {
                            let delta = (bits & 0x7f) as u16;
                            bits >>= 7;
                            ((delta << shift) + minimum).min(0x7ff)
                        };
                        let (base, delta) = self.even_table[usize::from(raw_val & 0x7ff)];
                        let value =
                            u32::from(base) + ((u32::from(delta) * (random & 2047) + 1024) >> 12);
                        random = 15_700_u32
                            .wrapping_mul(random & 0xffff)
                            .wrapping_add(random >> 16);
                        dst[index * 2] = value.min(u32::from(u16::MAX)) as u16;
                    }
                    column += 32;
                    column -= if column & 1 == 1 { 1 } else { 31 };
                    offset += 16;
                    continue;
                }
            }
            let mut block = [0_u8; 18];
            if let Some(bytes) = source.get(offset..offset + 18) {
                block.copy_from_slice(bytes);
            } else if let Some(bytes) = source.get(offset..) {
                let count = bytes.len().min(18);
                block[..count].copy_from_slice(&bytes[..count]);
            }
            let pixels = decode_block(&block);
            let dst = &mut output[column..column + 31];
            for (index, pixel) in pixels.into_iter().enumerate() {
                let (base, delta) = self.even_table[usize::from(pixel & 0x7ff)];
                let value = u32::from(base) + ((u32::from(delta) * (random & 2047) + 1024) >> 12);
                random = 15_700_u32
                    .wrapping_mul(random & 0xffff)
                    .wrapping_add(random >> 16);
                dst[index * 2] = value.min(u32::from(u16::MAX)) as u16;
            }
            column += 32;
            column -= if column & 1 == 1 { 1 } else { 31 };
            offset += 16;
        }
    }
}

fn decode_block(block: &[u8; 18]) -> [u16; 16] {
    let header = u32::from_le_bytes([block[0], block[1], block[2], block[3]]);
    let maximum = (header & 0x7ff) as i32;
    let minimum = ((header >> 11) & 0x7ff) as i32;
    let maximum_index = ((header >> 22) & 0x0f) as usize;
    let minimum_index = ((header >> 26) & 0x0f) as usize;
    let diff = maximum - minimum;
    let shift = u32::from(diff >= 0x80)
        + u32::from(diff >= 0x100)
        + u32::from(diff >= 0x200)
        + u32::from(diff >= 0x400);
    let mut bit = 30_usize;
    let mut pixels = [0_u16; 16];
    for (index, pixel) in pixels.iter_mut().enumerate() {
        let value = if index == maximum_index {
            maximum
        } else if index == minimum_index {
            minimum
        } else {
            let word = u16::from_le_bytes([block[bit >> 3], block[(bit >> 3) + 1]]);
            let delta = i32::from((word >> (bit & 7)) & 0x7f);
            bit += 7;
            ((delta << shift) + minimum).min(0x7ff)
        };
        *pixel = value as u16;
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::{curve, decode_block};

    #[test]
    fn curve_applies_knots_and_preserves_the_top_level() {
        let values = curve(Some([8000, 10400, 12900, 14100]));
        assert_eq!(values[0], 0);
        assert_eq!(values[2000], 2000);
        assert_eq!(values[2001], 2002);
        assert_eq!(values[4095], *values.iter().max().unwrap());
        assert!(
            curve(None)
                .iter()
                .enumerate()
                .all(|(i, v)| *v as usize == i)
        );
    }

    #[test]
    fn zero_block_keeps_extrema_and_fills_deltas_with_the_minimum() {
        let pixels = decode_block(&[0; 18]);
        assert_eq!(pixels, [0; 16]);
    }

    #[test]
    fn extrema_indices_replace_delta_slots() {
        let maximum = 100_u32;
        let minimum = 50_u32;
        let maximum_index = 0_u32;
        let minimum_index = 1_u32;
        let mut block = [0_u8; 18];
        let header = maximum | (minimum << 11) | (maximum_index << 22) | (minimum_index << 26);
        block[..4].copy_from_slice(&header.to_le_bytes());

        let pixels = decode_block(&block);

        assert_eq!(pixels[0], 100);
        assert_eq!(pixels[1], 50);
        assert!(pixels[2..].iter().all(|value| *value == 50));
    }

    #[test]
    fn decode_row_fast_path_matches_scalar_decode_block() {
        let knots = Some([8000_u16, 10400, 12900, 14100]);
        let curve_obj = super::Curve::new(knots);
        let full_curve = curve(knots);
        let full_table: Vec<(u16, u16)> = full_curve
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let l = if i > 0 { full_curve[i - 1] } else { *c };
                let u = full_curve.get(i + 1).copied().unwrap_or(*c);
                let base = if *c == 0 { 0 } else { *c - (u - l + 2) / 4 };
                (base, u - l)
            })
            .collect();

        for width in [64_usize, 97, 128] {
            let mut src: Vec<u8> = (0..width + 4)
                .map(|i| ((i * 179 + 29) & 0xff) as u8)
                .collect();
            // Force a block with max_idx == min_idx and a block with max < min.
            src[0..4].fill(0);
            if src.len() >= 20 {
                let hdr = 10_u32 | (500_u32 << 11) | (3 << 22) | (7 << 26);
                src[16..20].copy_from_slice(&hdr.to_le_bytes());
            }

            let mut got = vec![0_u16; width];
            curve_obj.decode_row(&src[..width], &mut got);

            let mut exp = vec![0_u16; width];
            let mut random = u32::from(u16::from_le_bytes([src[0], src[1]]));
            let mut col = 0_usize;
            let mut off = 0_usize;
            while col + 30 < width {
                let mut block = [0_u8; 18];
                let avail = src[..width]
                    .get(off..off + 18)
                    .unwrap_or_else(|| &src[off..width]);
                block[..avail.len()].copy_from_slice(avail);
                for (i, px) in decode_block(&block).into_iter().enumerate() {
                    let (base, delta) = full_table[usize::from(px << 1)];
                    let v = u32::from(base) + ((u32::from(delta) * (random & 2047) + 1024) >> 12);
                    random = 15_700_u32
                        .wrapping_mul(random & 0xffff)
                        .wrapping_add(random >> 16);
                    exp[col + i * 2] = v.min(u32::from(u16::MAX)) as u16;
                }
                col += 32;
                col -= if col & 1 == 1 { 1 } else { 31 };
                off += 16;
            }
            assert_eq!(got, exp, "arw2 row mismatch for width={width}");
        }
    }
}
