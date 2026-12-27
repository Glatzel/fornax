use rayon::prelude::*;

use crate::decoder::phase_one::container::{MakerNote, RawLayout, SENSOR_CORRECTION};
use crate::decoder::phase_one::invalid;
use crate::error::DecodeError;

const SENSOR_TEMPERATURE: u32 = 0x0210;
const SPLIT_COL: u32 = 0x0222;
const BLACK_COL: u32 = 0x0223;
const SPLIT_ROW: u32 = 0x0224;
const BLACK_ROW: u32 = 0x0225;

const DEFECTS: u32 = 0x0400;
const FLOAT_FLAT: u32 = 0x0401;
const CHROMA_FLAT: u32 = 0x040b;
const LUMA_FLAT: u32 = 0x0410;
const LUMA_FLAT_2: u32 = 0x0416;
const POLY_HALF: u32 = 0x0419;
const POLY_FULL: u32 = 0x041a;
const QUADRANT_MULTIPLIERS: u32 = 0x041e;
const QUADRANT_LINEARIZATION: u32 = 0x041f;
const QUADRANT_COMBINED: u32 = 0x0431;

const MAX_CORRECTION_ENTRIES: u32 = 8192;

pub fn apply(
    pixels: &mut [u16],
    maker: &MakerNote,
    layout: &RawLayout,
    cfa: [u8; 4],
) -> Result<(), DecodeError> {
    let expected = layout
        .width
        .checked_mul(layout.height)
        .ok_or_else(|| invalid("IIQ correction sample count overflow"))?;
    if pixels.len() != expected {
        return Err(invalid(format!(
            "IIQ correction received {} samples, expected {expected}",
            pixels.len()
        )));
    }
    let black = layout.black_level(maker)?;
    apply_black(pixels, layout, maker, black)?;
    let block = CorrectionBlock::parse(maker)?;
    for (tag, data) in block.entries.iter().copied() {
        if tag == POLY_HALF {
            apply_poly_half(pixels, layout, maker, data)?;
        }
    }
    for (tag, data) in block.entries.iter().copied() {
        if tag == POLY_FULL {
            apply_poly_full(pixels, data)?;
        }
    }
    for (tag, data) in block.entries.iter().copied() {
        if tag == QUADRANT_MULTIPLIERS {
            apply_quadrant_multipliers(pixels, layout, maker, data)?;
        }
    }
    for (tag, data) in block.entries.iter().copied() {
        if tag == QUADRANT_COMBINED {
            apply_quadrant_combined(pixels, layout, maker, data)?;
        }
    }
    for (tag, data) in block.entries.iter().copied() {
        if tag == QUADRANT_LINEARIZATION {
            apply_quadrant_linearization(pixels, layout, maker, data)?;
            break;
        }
    }
    for (tag, data) in block.entries.iter().copied() {
        if tag == DEFECTS {
            apply_defects(pixels, layout.width, layout.height, cfa, data)?;
        }
    }
    for (tag, data) in block.entries.iter().copied() {
        if matches!(tag, FLOAT_FLAT | CHROMA_FLAT | LUMA_FLAT | LUMA_FLAT_2) {
            let (left, top) = layout.sensor_margins(maker)?;
            apply_flat(
                pixels,
                layout.width,
                layout.height,
                cfa,
                (left, top),
                tag,
                data,
            )?;
        }
    }
    Ok(())
}

fn apply_black(
    pixels: &mut [u16],
    layout: &RawLayout,
    maker: &MakerNote,
    black: u16,
) -> Result<(), DecodeError> {
    let split = split_blacks(maker, layout.width, layout.height)?;
    if let Some(split) = split {
        let width = layout.width;
        let rows_top: Vec<i32> = split
            .rows
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i32::from(pair[0]))
            .collect();
        let rows_bot: Vec<i32> = split
            .rows
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i32::from(pair[1]))
            .collect();
        let split_col = split.split_col;
        let split_row = split.split_row;
        let black_i32 = i32::from(black);
        const BAND_ROWS: usize = 32;
        pixels
            .par_chunks_mut(width * BAND_ROWS)
            .enumerate()
            .for_each(|(band_idx, band)| {
                let start_row = band_idx * BAND_ROWS;
                for (local_row, row_px) in band.chunks_exact_mut(width).enumerate() {
                    let row = start_row + local_row;
                    let row_offs = if row >= split_row {
                        &rows_bot
                    } else {
                        &rows_top
                    };
                    let (left, right) = row_px.split_at_mut(split_col);
                    let base_l = i32::from(split.columns[row * 2]) - black_i32;
                    let base_r = i32::from(split.columns[row * 2 + 1]) - black_i32;
                    crate::simd::add_i32_offset_clamp_u16(left, &row_offs[..split_col], base_l);
                    crate::simd::add_i32_offset_clamp_u16(right, &row_offs[split_col..], base_r);
                }
            });
    } else {
        pixels
            .par_chunks_mut(65_536)
            .for_each(|chunk| crate::simd::sub_u16_saturating(chunk, black));
    }
    Ok(())
}

fn split_blacks(
    maker: &MakerNote,
    width: usize,
    height: usize,
) -> Result<Option<SplitBlacks>, DecodeError> {
    let columns = maker.optional_u32(BLACK_COL)?;
    let rows = maker.optional_u32(BLACK_ROW)?;
    match (columns, rows) {
        (Some(_), Some(_)) => {
            let split_col = maker.required_u32(SPLIT_COL, "split column")?;
            let split_row = maker.required_u32(SPLIT_ROW, "split row")?;
            let split_col = usize::try_from(split_col)
                .map_err(|_| invalid("IIQ split column exceeds the address space"))?;
            let split_row = usize::try_from(split_row)
                .map_err(|_| invalid("IIQ split row exceeds the address space"))?;
            if split_col > width || split_row > height {
                return Err(invalid("IIQ split offsets are outside the raw image"));
            }
            let column_values = i16_values(maker.bytes(BLACK_COL)?, "column black offsets")?;
            let row_values = i16_values(maker.bytes(BLACK_ROW)?, "row black offsets")?;
            if column_values.len() != height * 2 || row_values.len() != width * 2 {
                return Err(invalid("IIQ split-black tables have invalid lengths"));
            }
            Ok(Some(SplitBlacks {
                columns: column_values,
                rows: row_values,
                split_col,
                split_row,
            }))
        }
        _ => Ok(None),
    }
}

#[allow(
    clippy::suboptimal_flops,
    reason = "preserve the reference decoder's operation order and rounding"
)]
fn apply_poly_half(
    pixels: &mut [u16],
    layout: &RawLayout,
    maker: &MakerNote,
    data: &[u8],
) -> Result<(), DecodeError> {
    let mut polynomial = f32_array::<8>(data, "half polynomial")?;
    let temperature = maker
        .optional_u32(SENSOR_TEMPERATURE)?
        .ok_or_else(|| invalid("IIQ half polynomial requires a sensor temperature"))?;
    let temperature = f32::from_bits(temperature);
    polynomial[3] += (temperature - polynomial[7]) * polynomial[6] + 1.0;
    let split_col = usize::try_from(maker.required_u32(SPLIT_COL, "split column")?)
        .map_err(|_| invalid("IIQ split column exceeds the address space"))?;
    if split_col > layout.width {
        return Err(invalid("IIQ split column is outside the raw image"));
    }
    let curve: Vec<u16> = (0_u32..=u16::MAX as u32)
        .map(|value| {
            let value = value as f32;
            clamp_f32((polynomial[5] * value + polynomial[3]) * value + polynomial[1])
        })
        .collect();
    let width = layout.width;
    const BAND_ROWS: usize = 32;
    pixels
        .par_chunks_mut(width * BAND_ROWS)
        .enumerate()
        .for_each(|(band_idx, band)| {
            let start_row = band_idx * BAND_ROWS;
            for (local_row, row_px) in band.chunks_exact_mut(width).enumerate() {
                if start_row + local_row < layout.height {
                    for pixel in &mut row_px[split_col..width] {
                        *pixel = curve[usize::from(*pixel)];
                    }
                }
            }
        });
    Ok(())
}

#[allow(
    clippy::suboptimal_flops,
    reason = "preserve the reference decoder's operation order and rounding"
)]
fn apply_poly_full(pixels: &mut [u16], data: &[u8]) -> Result<(), DecodeError> {
    let polynomial = f32_array::<4>(data, "full polynomial")?;
    let curve: Vec<u16> = (0_u32..=u16::MAX as u32)
        .map(|value| {
            let mut result = 0.0_f32;
            for coefficient in polynomial.iter().rev() {
                result = result * value as f32 + coefficient;
            }
            clamp_f32(result + value as f32)
        })
        .collect();
    pixels.par_chunks_mut(65_536).for_each(|chunk| {
        for pixel in chunk {
            *pixel = curve[usize::from(*pixel)];
        }
    });
    Ok(())
}

fn apply_quadrant_multipliers(
    pixels: &mut [u16],
    layout: &RawLayout,
    maker: &MakerNote,
    data: &[u8],
) -> Result<(), DecodeError> {
    let multipliers = f32_array::<19>(data, "quadrant multipliers")?;
    let (split_col, split_row) = split_offsets(maker, layout)?;
    let gains = [
        1.0 + multipliers[4],
        1.0 + multipliers[10],
        1.0 + multipliers[14],
        1.0 + multipliers[18],
    ];
    let width = layout.width;
    const BAND_ROWS: usize = 32;
    pixels
        .par_chunks_mut(width * BAND_ROWS)
        .enumerate()
        .for_each(|(band_idx, band)| {
            let start_row = band_idx * BAND_ROWS;
            for (local_row, row_px) in band.chunks_exact_mut(width).enumerate() {
                let row_gain = usize::from(start_row + local_row >= split_row) * 2;
                let (left, right) = row_px.split_at_mut(split_col);
                crate::simd::scale_u16_clamp_f32(left, gains[row_gain]);
                crate::simd::scale_u16_clamp_f32(right, gains[row_gain + 1]);
            }
        });
    Ok(())
}

fn apply_quadrant_combined(
    pixels: &mut [u16],
    layout: &RawLayout,
    maker: &MakerNote,
    data: &[u8],
) -> Result<(), DecodeError> {
    if data.len() < 140 {
        return Err(invalid("IIQ combined quadrant data is truncated"));
    }
    let coordinates: [u16; 7] = std::array::from_fn(|index| {
        let start = index * 4;
        u32::from_le_bytes(data[start..start + 4].try_into().expect("four bytes")) as u16
    });
    let values: [u16; 28] = std::array::from_fn(|index| {
        let start = 28 + index * 4;
        u32::from_le_bytes(data[start..start + 4].try_into().expect("four bytes")) as u16
    });
    let (split_col, split_row) = split_offsets(maker, layout)?;
    for quadrant_row in 0..2 {
        for quadrant_col in 0..2 {
            let mut points = vec![(0_u16, 0_u16)];
            for index in 0..7 {
                points.push((
                    coordinates[index],
                    ((u32::from(coordinates[index])
                        * u32::from(values[quadrant_row * 14 + quadrant_col * 7 + index]))
                        / 10_000) as u16,
                ));
            }
            points.push((u16::MAX, u16::MAX));
            apply_curve_region(
                pixels,
                layout.width,
                layout.height,
                split_col,
                split_row,
                quadrant_row,
                quadrant_col,
                &linear_curve(&points)?,
            );
        }
    }
    Ok(())
}

fn apply_quadrant_linearization(
    pixels: &mut [u16],
    layout: &RawLayout,
    maker: &MakerNote,
    data: &[u8],
) -> Result<(), DecodeError> {
    if data.len() < 256 * 4 {
        return Err(DecodeError::Unsupported(
            format!(
                "IIQ quadrant linearization payload has unsupported {} byte layout",
                data.len()
            )
            .into(),
        ));
    }
    let mut tables = [[[0_u16; 16]; 2]; 2];
    for (index, table) in tables.iter_mut().flatten().flatten().enumerate() {
        let start = index * 4;
        *table = u32::from_le_bytes(data[start..start + 4].try_into().expect("four bytes")) as u16;
    }
    if tables
        .iter()
        .any(|quadrant| quadrant.iter().any(|table| table[15] == 0))
    {
        return Err(invalid(
            "IIQ quadrant linearization contains a zero control point",
        ));
    }
    let (split_col, split_row) = split_offsets(maker, layout)?;
    for quadrant_row in 0..2 {
        for quadrant_col in 0..2 {
            let table = tables[quadrant_row][quadrant_col];
            let mut reference = [0_u16; 16];
            for index in 0..16 {
                let total: u32 = tables
                    .iter()
                    .flatten()
                    .map(|table| u32::from(table[index]))
                    .sum();
                reference[index] = ((total + 2) >> 2) as u16;
            }
            let mut points = vec![(0_u16, 0_u16)];
            points.extend(table.into_iter().zip(reference));
            let scaled =
                ((u32::from(reference[15]) * u32::from(u16::MAX)) / u32::from(table[15])) as u16;
            points.push((scaled, scaled));
            points.push((u16::MAX, u16::MAX));
            apply_curve_region(
                pixels,
                layout.width,
                layout.height,
                split_col,
                split_row,
                quadrant_row,
                quadrant_col,
                &linear_curve(&points)?,
            );
        }
    }
    Ok(())
}

fn apply_curve_region(
    pixels: &mut [u16],
    width: usize,
    height: usize,
    split_col: usize,
    split_row: usize,
    quadrant_row: usize,
    quadrant_col: usize,
    curve: &[u16],
) {
    let (row_start, row_end) = if quadrant_row == 0 {
        (0, split_row)
    } else {
        (split_row, height)
    };
    let (column_start, column_end) = if quadrant_col == 0 {
        (0, split_col)
    } else {
        (split_col, width)
    };
    if row_start >= row_end || column_start >= column_end {
        return;
    }
    const BAND_ROWS: usize = 32;
    pixels[row_start * width..row_end * width]
        .par_chunks_mut(width * BAND_ROWS)
        .for_each(|band| {
            for row_px in band.chunks_exact_mut(width) {
                for pixel in &mut row_px[column_start..column_end] {
                    *pixel = curve[usize::from(*pixel)];
                }
            }
        });
}

#[allow(
    clippy::suboptimal_flops,
    reason = "preserve the reference decoder's operation order and rounding"
)]
fn apply_defects(
    pixels: &mut [u16],
    width: usize,
    height: usize,
    cfa: [u8; 4],
    data: &[u8],
) -> Result<(), DecodeError> {
    if !data.len().is_multiple_of(8) {
        return Err(invalid("IIQ defect table has a partial entry"));
    }
    for defect in data.as_chunks::<8>().0 {
        let column = usize::from(u16::from_le_bytes([defect[0], defect[1]]));
        let kind = u16::from_le_bytes([defect[4], defect[5]]);
        if column >= width || !matches!(kind, 131 | 137) {
            continue;
        }
        for row in 2..height.saturating_sub(2) {
            let index = row * width + column;
            if color_at(cfa, row, column) == 1 {
                let values = [
                    pixels[(row - 1) * width + column - 1],
                    pixels[(row + 1) * width + column - 1],
                    pixels[(row - 1) * width + column + 1],
                    pixels[(row + 1) * width + column + 1],
                ];
                let sum: i32 = values.iter().map(|value| i32::from(*value)).sum();
                let deviations = values.map(|value| (i32::from(value) * 4 - sum).abs());
                let mut largest = 0;
                for index in 1..deviations.len() {
                    if deviations[largest] < deviations[index] {
                        largest = index;
                    }
                }
                pixels[index] = ((sum - i32::from(values[largest]) + 1) / 3) as u16;
            } else {
                let diagonals = u32::from(pixels[(row - 2) * width + column - 2])
                    + u32::from(pixels[(row - 2) * width + column + 2])
                    + u32::from(pixels[(row + 2) * width + column - 2])
                    + u32::from(pixels[(row + 2) * width + column + 2]);
                let horizontal = u32::from(pixels[row * width + column - 2])
                    + u32::from(pixels[row * width + column + 2]);
                pixels[index] = (diagonals as f32 * 0.073_223_3 + horizontal as f32 * 0.353_553_4)
                    .round() as u16;
            }
        }
    }
    Ok(())
}

fn apply_flat(
    pixels: &mut [u16],
    width: usize,
    height: usize,
    cfa: [u8; 4],
    margins: (usize, usize),
    tag: u32,
    data: &[u8],
) -> Result<(), DecodeError> {
    if data.len() < 16 {
        return Err(invalid(format!(
            "IIQ flat-field tag 0x{tag:04x} is truncated"
        )));
    }
    let head: [u16; 4] =
        std::array::from_fn(|index| u16::from_le_bytes([data[index * 2], data[index * 2 + 1]]));
    let [start_x, start_y, flat_width, flat_height] = head.map(usize::from);
    let step_x = usize::from(u16::from_le_bytes([data[8], data[9]]));
    let step_y = usize::from(u16::from_le_bytes([data[10], data[11]]));
    if step_x == 0 || step_y == 0 || flat_width == 0 || flat_height == 0 {
        return Ok(());
    }
    let colors = if tag == CHROMA_FLAT { 4 } else { 2 };
    let wide = flat_width.div_ceil(step_x);
    let high = flat_height.div_ceil(step_y);
    let count = high
        .checked_mul(wide)
        .and_then(|count| count.checked_mul(colors / 2))
        .ok_or_else(|| invalid("IIQ flat-field table size overflow"))?;
    let mut values = Vec::with_capacity(count);
    if tag == FLOAT_FLAT {
        if data.len() < 16 + count * 4 {
            return Err(invalid("IIQ floating-point flat field is truncated"));
        }
        for index in 0..count {
            let start = 16 + index * 4;
            values.push(f32::from_le_bytes(
                data[start..start + 4].try_into().expect("four bytes"),
            ));
        }
    } else {
        if data.len() < 16 + count * 2 {
            return Err(invalid("IIQ integer flat field is truncated"));
        }
        for index in 0..count {
            let start = 16 + index * 2;
            values.push(f32::from(u16::from_le_bytes([data[start], data[start + 1]])) / 32768.0);
        }
    }
    let mut rows = vec![0.0_f32; colors * wide];
    let mut value = values.into_iter();
    let mut multipliers = [0.0_f32; 4];
    for y in 0..high {
        for x in 0..wide {
            for color in (0..colors).step_by(2) {
                let next = value
                    .next()
                    .ok_or_else(|| invalid("IIQ flat field consumes beyond its table"))?;
                if y == 0 {
                    rows[color * wide + x] = next;
                } else {
                    rows[(color + 1) * wide + x] = (next - rows[color * wide + x]) / step_y as f32;
                }
            }
        }
        if y == 0 {
            continue;
        }
        let row_end = start_y + y * step_y;
        let row_limit = start_y
            .checked_add(flat_height)
            .and_then(|end| end.checked_sub(step_y))
            .ok_or_else(|| invalid("IIQ flat-field row range underflow"))?;
        for row in (row_end - step_y)..row_end.min(height).min(row_limit) {
            for x in 1..wide {
                for color in (0..colors).step_by(2) {
                    multipliers[color] = rows[color * wide + x - 1];
                    multipliers[color + 1] =
                        (rows[color * wide + x] - multipliers[color]) / step_x as f32;
                }
                let column_end = start_x + x * step_x;
                let column_limit = start_x
                    .checked_add(flat_width)
                    .and_then(|end| end.checked_sub(step_x))
                    .ok_or_else(|| invalid("IIQ flat-field column range underflow"))?;
                let col_start = column_end - step_x;
                let col_stop = column_end.min(width).min(column_limit);
                let row_base = row * width;
                if colors > 2 {
                    if row < margins.1 || col_start < margins.0 {
                        return Err(invalid("IIQ flat field begins inside the sensor margin"));
                    }
                    let row_cfa = row - margins.1;
                    for column in col_start..col_stop {
                        let color = usize::from(color_at(cfa, row_cfa, column - margins.0));
                        if color & 1 == 0 {
                            let index = row_base + column;
                            pixels[index] =
                                clamp_f32(f32::from(pixels[index]) * multipliers[color]);
                        }
                        multipliers[0] += multipliers[1];
                        multipliers[2] += multipliers[3];
                    }
                } else {
                    for column in col_start..col_stop {
                        let index = row_base + column;
                        pixels[index] = clamp_f32(f32::from(pixels[index]) * multipliers[0]);
                        multipliers[0] += multipliers[1];
                    }
                }
            }
            for x in 0..wide {
                for color in (0..colors).step_by(2) {
                    rows[color * wide + x] += rows[(color + 1) * wide + x];
                }
            }
        }
    }
    Ok(())
}

fn split_offsets(maker: &MakerNote, layout: &RawLayout) -> Result<(usize, usize), DecodeError> {
    let split_col = usize::try_from(maker.required_u32(SPLIT_COL, "split column")?)
        .map_err(|_| invalid("IIQ split column exceeds the address space"))?;
    let split_row = usize::try_from(maker.required_u32(SPLIT_ROW, "split row")?)
        .map_err(|_| invalid("IIQ split row exceeds the address space"))?;
    if split_col > layout.width || split_row > layout.height {
        return Err(invalid("IIQ split offsets are outside the raw image"));
    }
    Ok((split_col, split_row))
}

#[allow(
    clippy::suboptimal_flops,
    reason = "preserve the reference decoder's operation order and rounding"
)]
fn linear_curve(points: &[(u16, u16)]) -> Result<Vec<u16>, DecodeError> {
    if points.len() < 2
        || points.first() != Some(&(0, 0))
        || points.last() != Some(&(u16::MAX, u16::MAX))
    {
        return Err(invalid("IIQ correction curve endpoints are invalid"));
    }
    let mut curve = vec![0_u16; usize::from(u16::MAX) + 1];
    for pair in points.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        if x1 < x0 {
            return Err(invalid("IIQ correction curve coordinates are unordered"));
        }
        if x0 == x1 {
            continue;
        }
        let slope = (f32::from(y1) - f32::from(y0)) / (f32::from(x1) - f32::from(x0));
        for x in x0..=x1 {
            curve[usize::from(x)] = (f32::from(y0) + slope * f32::from(x - x0)) as u16;
        }
    }
    Ok(curve)
}

fn f32_array<const N: usize>(data: &[u8], name: &str) -> Result<[f32; N], DecodeError> {
    if data.len() < N * 4 {
        return Err(invalid(format!("IIQ {name} is truncated")));
    }
    Ok(std::array::from_fn(|index| {
        let start = index * 4;
        f32::from_le_bytes(data[start..start + 4].try_into().expect("four bytes"))
    }))
}

fn i16_values(data: &[u8], name: &str) -> Result<Vec<i16>, DecodeError> {
    if !data.len().is_multiple_of(2) {
        return Err(invalid(format!("IIQ {name} contain a partial value")));
    }
    Ok(data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|bytes| i16::from_le_bytes(*bytes))
        .collect())
}

const fn color_at(cfa: [u8; 4], row: usize, column: usize) -> u8 {
    cfa[(row & 1) * 2 + (column & 1)]
}

#[cfg(test)]
fn clamp(value: i32) -> u16 { value.clamp(0, i32::from(u16::MAX)) as u16 }

fn clamp_f32(value: f32) -> u16 { value.clamp(0.0, f32::from(u16::MAX)) as u16 }

struct CorrectionBlock<'a> {
    entries: Vec<(u32, &'a [u8])>,
}

struct SplitBlacks {
    columns: Vec<i16>,
    rows: Vec<i16>,
    split_col: usize,
    split_row: usize,
}

impl<'a> CorrectionBlock<'a> {
    fn parse(maker: &'a MakerNote) -> Result<Self, DecodeError> {
        let Ok(block) = maker.bytes(SENSOR_CORRECTION) else {
            return Ok(Self {
                entries: Vec::new(),
            });
        };
        if block.len() < 12 {
            return Err(invalid("IIQ sensor correction header is truncated"));
        }
        let entries_relative =
            u32::from_le_bytes(block[8..12].try_into().expect("four bytes")) as usize;
        let entries_start = entries_relative;
        let count = u32::from_le_bytes(
            block
                .get(entries_start..entries_start + 4)
                .ok_or_else(|| invalid("IIQ sensor correction table is truncated"))?
                .try_into()
                .expect("four bytes"),
        );
        if count > MAX_CORRECTION_ENTRIES {
            return Err(invalid(format!(
                "IIQ sensor correction entry count {count} exceeds {MAX_CORRECTION_ENTRIES}"
            )));
        }
        let table_start = entries_start + 8;
        let table = block
            .get(
                table_start
                    ..table_start
                        + usize::try_from(count)
                            .ok()
                            .and_then(|count| count.checked_mul(12))
                            .ok_or_else(|| invalid("IIQ correction table size overflow"))?,
            )
            .ok_or_else(|| invalid("IIQ sensor correction table is truncated"))?;
        let mut entries = Vec::with_capacity(count as usize);
        for entry in table.as_chunks::<12>().0 {
            let tag = u32::from_le_bytes(entry[0..4].try_into().expect("four bytes"));
            if !matches!(
                tag,
                DEFECTS
                    | FLOAT_FLAT
                    | CHROMA_FLAT
                    | LUMA_FLAT
                    | LUMA_FLAT_2
                    | POLY_HALF
                    | POLY_FULL
                    | QUADRANT_MULTIPLIERS
                    | QUADRANT_LINEARIZATION
                    | QUADRANT_COMBINED
            ) {
                continue;
            }
            let length = u32::from_le_bytes(entry[4..8].try_into().expect("four bytes")) as usize;
            let offset = u32::from_le_bytes(entry[8..12].try_into().expect("four bytes")) as usize;
            let end = offset
                .checked_add(length)
                .ok_or_else(|| invalid("IIQ correction entry range overflow"))?;
            let data = block.get(offset..end).ok_or_else(|| {
                invalid(format!("IIQ correction tag 0x{tag:04x} is out of bounds"))
            })?;
            entries.push((tag, data));
        }
        Ok(Self { entries })
    }
}

#[cfg(test)]
mod tests {
    use fornax_tiff::TiffSource;

    use super::*;
    use crate::decoder::phase_one::container::{Compression, MakerNote, RawLayout};

    fn make_maker(
        w: usize,
        h: usize,
        split_col: u32,
        split_row: u32,
        with_split_tables: bool,
    ) -> MakerNote {
        // Build minimal IIQ private block at PRIVATE_BASE=8: "IIII",
        // magic=0x0052_6177<<8, ifd_rel=12. IFD has 4-byte count + 4-byte
        // reserved (table_start = ifd + 8) + 16-byte entries.
        let n_entries = if with_split_tables { 4 } else { 2 };
        let extra = if with_split_tables { h * 4 + w * 4 } else { 0 };
        let mut buf = vec![0_u8; 8 + 12 + 8 + n_entries * 16 + extra];
        let p = 8;
        buf[p..p + 4].copy_from_slice(b"IIII");
        buf[p + 4..p + 8].copy_from_slice(&(0x0052_6177_u32 << 8).to_le_bytes());
        buf[p + 8..p + 12].copy_from_slice(&12_u32.to_le_bytes());
        let ifd = p + 12;
        buf[ifd..ifd + 4].copy_from_slice(&(n_entries as u32).to_le_bytes());
        let col_off = (ifd - p + 8 + n_entries * 16) as u32;
        let row_off = col_off + (h * 4) as u32;
        let entries = [
            (SPLIT_COL, 4_u32, split_col),
            (SPLIT_ROW, 4_u32, split_row),
            (BLACK_COL, (h * 4) as u32, col_off),
            (BLACK_ROW, (w * 4) as u32, row_off),
        ];
        for (i, &(tag, size, val)) in entries[..n_entries].iter().enumerate() {
            let e = ifd + 8 + i * 16;
            buf[e..e + 4].copy_from_slice(&tag.to_le_bytes());
            buf[e + 4..e + 8].copy_from_slice(&4_u32.to_le_bytes());
            buf[e + 8..e + 12].copy_from_slice(&size.to_le_bytes());
            buf[e + 12..e + 16].copy_from_slice(&val.to_le_bytes());
        }
        MakerNote::parse(TiffSource::from_vec(buf)).unwrap()
    }

    #[test]
    fn simd_and_parallel_corrections_match_scalar_oracle() {
        let w = 37_usize;
        let h = 29_usize;
        let split_col = 19_u32;
        let split_row = 13_u32;
        let maker_split = make_maker(w, h, split_col, split_row, true);
        let maker_uniform = make_maker(w, h, split_col, split_row, false);
        let layout = RawLayout {
            width: w,
            height: h,
            compression: Compression::Lossless14,
            data_offset: 0,
            data_size: 0,
            strip_offset: None,
            strip_size: None,
        };
        let initial: Vec<u16> = (0..w * h)
            .map(|i| match i % 7 {
                0 => 0,
                1 => 65_535,
                _ => ((i * 977) & 0xffff) as u16,
            })
            .collect();

        // 1. Uniform black
        let mut got_u = initial.clone();
        apply_black(&mut got_u, &layout, &maker_uniform, 512).unwrap();
        let exp_u: Vec<u16> = initial.iter().map(|&p| p.saturating_sub(512)).collect();
        assert_eq!(got_u, exp_u);

        // 2. Split black
        let mut got_s = initial.clone();
        apply_black(&mut got_s, &layout, &maker_split, 512).unwrap();
        let split = split_blacks(&maker_split, w, h).unwrap().unwrap();
        let mut exp_s = initial.clone();
        for r in 0..h {
            for c in 0..w {
                let idx = r * w + c;
                let v = i32::from(exp_s[idx]) - 512
                    + i32::from(split.columns[r * 2 + usize::from(c >= split.split_col)])
                    + i32::from(split.rows[c * 2 + usize::from(r >= split.split_row)]);
                exp_s[idx] = clamp(v);
            }
        }
        assert_eq!(got_s, exp_s);

        // 3. Quadrant multipliers
        let mut quad_data = [0_u8; 19 * 4];
        for i in 0..19 {
            let v = match i {
                4 => -1.5_f32,
                10 => 0.25,
                14 => 2.5,
                _ => 0.05,
            };
            quad_data[i * 4..(i + 1) * 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut got_q = initial.clone();
        apply_quadrant_multipliers(&mut got_q, &layout, &maker_split, &quad_data).unwrap();
        let mults = f32_array::<19>(&quad_data, "q").unwrap();
        let gains = [
            1.0 + mults[4],
            1.0 + mults[10],
            1.0 + mults[14],
            1.0 + mults[18],
        ];
        let mut exp_q = initial.clone();
        for r in 0..h {
            let rg = usize::from(r >= split_row as usize) * 2;
            for c in 0..w {
                let g = gains[rg + usize::from(c >= split_col as usize)];
                exp_q[r * w + c] = clamp_f32(f32::from(exp_q[r * w + c]) * g);
            }
        }
        assert_eq!(got_q, exp_q);
    }
}
