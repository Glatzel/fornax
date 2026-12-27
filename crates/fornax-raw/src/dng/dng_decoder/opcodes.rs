#![allow(
    clippy::suboptimal_flops,
    reason = "DNG opcode parity requires the specified f32 operation order"
)]

use super::corrupt;
use crate::error::DecodeError;

const MAX_OPCODES: usize = 4096;
const MAX_ELEMENTS: usize = 1 << 24;
const BAYER_PERIOD: usize = 2;

#[derive(Debug, Clone, Copy)]
struct Region {
    top: u32,
    left: u32,
    bottom: u32,
    right: u32,
    plane: u32,
    planes: u32,
    row_pitch: u32,
    col_pitch: u32,
}

#[derive(Debug)]
enum Opcode {
    Unsupported(&'static str),
    FixVignetteRadial {
        coefficients: [f64; 5],
        center_x: f64,
        center_y: f64,
    },
    FixBadPixelsConstant {
        constant: u32,
    },
    FixBadPixelsList {
        points: Vec<(u32, u32)>,
        rectangles: Vec<(u32, u32, u32, u32)>,
    },
    MapTable {
        region: Region,
        table: Vec<u16>,
    },
    MapPolynomial {
        region: Region,
        coefficients: Vec<f64>,
    },
    GainMap {
        region: Region,
        points_v: u32,
        points_h: u32,
        spacing_v: f64,
        spacing_h: f64,
        origin_v: f64,
        origin_h: f64,
        map_planes: u32,
        gains: Vec<f32>,
    },
    DeltaPerRow {
        region: Region,
        values: Vec<f32>,
    },
    DeltaPerColumn {
        region: Region,
        values: Vec<f32>,
    },
    ScalePerRow {
        region: Region,
        values: Vec<f32>,
    },
    ScalePerColumn {
        region: Region,
        values: Vec<f32>,
    },
}

#[derive(Debug, Clone, Copy)]
pub(super) enum SampleDomain {
    /// Exact integer samples in `0..=max_sample` (`max_sample <= 1 << 24`).
    Integer { max_sample: u32 },
    /// Floating-point samples (may include `-0.0`, subnormals, or `NaN`).
    Float,
}

impl SampleDomain {
    const fn is_integer(self) -> bool { matches!(self, Self::Integer { .. }) }
}

impl Opcode {
    const fn unsupported_name(&self) -> Option<&'static str> {
        match self {
            Self::Unsupported(name) => Some(name),
            _ => None,
        }
    }

    const fn is_neighborhood(&self) -> bool {
        matches!(
            self,
            Self::FixBadPixelsConstant { .. } | Self::FixBadPixelsList { .. }
        )
    }

    /// Returns `true` only when applying this opcode in `f32` (with round-trip
    /// back to the stored domain) is guaranteed to leave every sample
    /// bit-identical.
    fn is_exact_identity(&self, domain: SampleDomain, width: usize, height: usize) -> bool {
        let integer = domain.is_integer();
        match self {
            Self::Unsupported(_) => false,
            Self::FixVignetteRadial {
                coefficients,
                center_x,
                center_y,
            } => {
                integer
                    && center_x.is_finite()
                    && center_y.is_finite()
                    && coefficients.iter().all(|&c| c == 0.0)
            }
            Self::FixBadPixelsConstant { .. } => false,
            Self::FixBadPixelsList { points, rectangles } => {
                let has_point = points
                    .iter()
                    .any(|&(row, col)| (row as usize) < height && (col as usize) < width);
                let has_rect = rectangles.iter().any(|&(top, left, bottom, right)| {
                    (top as usize) < (bottom as usize).min(height)
                        && (left as usize) < (right as usize).min(width)
                });
                !has_point && !has_rect
            }
            Self::MapTable { region, table } => {
                if region.is_empty(width, height) || table.is_empty() {
                    return true;
                }
                let SampleDomain::Integer { max_sample } = domain else {
                    return false;
                };
                let max_index = usize::try_from(max_sample).unwrap_or(usize::MAX);
                table.len() > max_index
                    && table[..=max_index]
                        .iter()
                        .enumerate()
                        .all(|(index, &value)| usize::from(value) == index)
            }
            Self::MapPolynomial { .. } => false,
            Self::GainMap {
                region,
                points_v,
                points_h,
                spacing_v,
                spacing_h,
                origin_v,
                origin_h,
                map_planes,
                gains,
            } => {
                if region.is_empty(width, height) {
                    return true;
                }
                let pv = *points_v as usize;
                let ph = *points_h as usize;
                let mp = *map_planes as usize;
                if pv == 0 || ph == 0 || mp == 0 || gains.len() < pv * ph * mp {
                    return true;
                }
                integer
                    && spacing_v.is_finite()
                    && spacing_h.is_finite()
                    && origin_v.is_finite()
                    && origin_h.is_finite()
                    && gains.iter().step_by(mp).take(pv * ph).all(|&g| g == 1.0)
            }
            Self::DeltaPerRow { region, values } | Self::DeltaPerColumn { region, values } => {
                if region.is_empty(width, height) {
                    return true;
                }
                integer && values.iter().all(|&v| v == 0.0)
            }
            Self::ScalePerRow { region, values } | Self::ScalePerColumn { region, values } => {
                if region.is_empty(width, height) {
                    return true;
                }
                integer && values.iter().all(|&v| v == 1.0)
            }
        }
    }
}

impl Region {
    fn is_empty(self, width: usize, height: usize) -> bool {
        if self.plane != 0 || self.planes == 0 {
            return true;
        }
        let top = self.top as usize;
        let bottom = (self.bottom as usize).min(height);
        let left = self.left as usize;
        let right = (self.right as usize).min(width);
        top >= bottom || left >= right
    }
}

pub(super) struct OpcodeList {
    opcodes: Vec<Opcode>,
}

impl OpcodeList {
    pub(super) fn is_exact_identity(
        &self,
        domain: SampleDomain,
        width: usize,
        height: usize,
    ) -> bool {
        self.opcodes
            .iter()
            .all(|opcode| opcode.is_exact_identity(domain, width, height))
    }

    pub(super) fn neighborhood_barriers(&self) -> usize {
        self.opcodes
            .iter()
            .filter(|opcode| opcode.is_neighborhood())
            .count()
    }

    pub(super) const fn single_bad_pixels_constant(&self) -> Option<u32> {
        match self.opcodes.as_slice() {
            [Opcode::FixBadPixelsConstant { constant }] => Some(*constant),
            _ => None,
        }
    }

    pub(super) fn apply_full(&self, samples: &mut [f32], width: usize, height: usize) {
        self.apply_band(samples, width, height, 0, 0, height);
    }

    pub(super) fn apply_band(
        &self,
        samples: &mut [f32],
        image_width: usize,
        image_height: usize,
        scratch_start_row: usize,
        target_start_row: usize,
        target_rows: usize,
    ) {
        for opcode in &self.opcodes {
            apply_opcode_band(
                opcode,
                samples,
                image_width,
                image_height,
                scratch_start_row,
                target_start_row,
                target_rows,
            );
        }
    }
}

#[cfg(test)]
fn apply(
    bytes: &[u8],
    samples: &mut [f32],
    width: usize,
    height: usize,
) -> Result<(), DecodeError> {
    let expected = width
        .checked_mul(height)
        .ok_or_else(|| corrupt("opcode image sample count overflows"))?;
    if width == 0
        || height == 0
        || samples.len() != expected
        || samples.iter().any(|sample| !sample.is_finite())
    {
        return Err(corrupt("opcode image geometry or samples are invalid"));
    }

    parse(bytes)?.apply_full(samples, width, height);
    Ok(())
}

pub(super) fn parse(bytes: &[u8]) -> Result<OpcodeList, DecodeError> {
    let mut cursor = Cursor::new(bytes);
    let count = cursor.u32()? as usize;
    if count > MAX_OPCODES {
        return Err(corrupt(format!(
            "invalid DNG opcode list with {count} opcodes"
        )));
    }
    let mut opcodes = Vec::with_capacity(count);
    for _ in 0..count {
        let id = cursor.u32()?;
        let _version = cursor.u32()?;
        let _flags = cursor.u32()?;
        let length = cursor.u32()? as usize;
        let body = cursor.take(length)?;
        let mut body = Cursor::new(body);
        opcodes.push(match id {
            1 => Opcode::Unsupported("WarpRectilinear"),
            2 => Opcode::Unsupported("WarpFisheye"),
            3 => {
                let mut values = [0.0; 7];
                for value in &mut values {
                    *value = body.f64()?;
                }
                Opcode::FixVignetteRadial {
                    coefficients: [values[0], values[1], values[2], values[3], values[4]],
                    center_x: values[5],
                    center_y: values[6],
                }
            }
            4 => Opcode::FixBadPixelsConstant {
                constant: body.u32()?,
            },
            5 => {
                let _bayer_phase = body.u32()?;
                let point_count = body.u32()? as usize;
                let rectangle_count = body.u32()? as usize;
                let point_bytes = point_count
                    .checked_mul(8)
                    .ok_or_else(|| corrupt("FixBadPixelsList element count overflows"))?;
                let rectangle_bytes = rectangle_count
                    .checked_mul(16)
                    .ok_or_else(|| corrupt("FixBadPixelsList element count overflows"))?;
                let required = point_bytes
                    .checked_add(rectangle_bytes)
                    .ok_or_else(|| corrupt("FixBadPixelsList element count overflows"))?;
                if required > body.remaining() {
                    return Err(corrupt("FixBadPixelsList counts exceed opcode size"));
                }
                let points = (0..point_count)
                    .map(|_| Ok((body.u32()?, body.u32()?)))
                    .collect::<Result<Vec<_>, DecodeError>>()?;
                let rectangles = (0..rectangle_count)
                    .map(|_| Ok((body.u32()?, body.u32()?, body.u32()?, body.u32()?)))
                    .collect::<Result<Vec<_>, DecodeError>>()?;
                Opcode::FixBadPixelsList { points, rectangles }
            }
            6 => Opcode::Unsupported("TrimBounds"),
            7 => {
                let region = body.region()?;
                let count = body.count(2)?;
                let table = (0..count)
                    .map(|_| body.u16())
                    .collect::<Result<Vec<_>, DecodeError>>()?;
                Opcode::MapTable { region, table }
            }
            8 => {
                let region = body.region()?;
                let degree = body.u32()? as usize;
                if degree > 8 || (degree + 1) * 8 > body.remaining() {
                    return Err(corrupt("invalid MapPolynomial degree"));
                }
                let coefficients = (0..=degree)
                    .map(|_| body.f64())
                    .collect::<Result<Vec<_>, DecodeError>>()?;
                Opcode::MapPolynomial {
                    region,
                    coefficients,
                }
            }
            9 => {
                let region = body.region()?;
                let points_v = body.u32()?;
                let points_h = body.u32()?;
                let spacing_v = body.f64()?;
                let spacing_h = body.f64()?;
                let origin_v = body.f64()?;
                let origin_h = body.f64()?;
                let map_planes = body.u32()?.max(1);
                let total = (points_v as usize)
                    .checked_mul(points_h as usize)
                    .and_then(|points| points.checked_mul(map_planes as usize))
                    .ok_or_else(|| corrupt("invalid GainMap dimensions"))?;
                if total == 0 || total > MAX_ELEMENTS || total.saturating_mul(4) > body.remaining()
                {
                    return Err(corrupt("invalid GainMap dimensions"));
                }
                let gains = (0..total)
                    .map(|_| body.f32())
                    .collect::<Result<Vec<_>, DecodeError>>()?;
                Opcode::GainMap {
                    region,
                    points_v,
                    points_h,
                    spacing_v,
                    spacing_h,
                    origin_v,
                    origin_h,
                    map_planes,
                    gains,
                }
            }
            10..=13 => {
                let region = body.region()?;
                let count = body.count(4)?;
                let values = (0..count)
                    .map(|_| body.f32())
                    .collect::<Result<Vec<_>, DecodeError>>()?;
                match id {
                    10 => Opcode::DeltaPerRow { region, values },
                    11 => Opcode::DeltaPerColumn { region, values },
                    12 => Opcode::ScalePerRow { region, values },
                    _ => Opcode::ScalePerColumn { region, values },
                }
            }
            _ => Opcode::Unsupported("Other"),
        });
    }
    let unsupported = opcodes
        .iter()
        .filter_map(Opcode::unsupported_name)
        .collect::<Vec<_>>();
    if !unsupported.is_empty() {
        return Err(corrupt(format!(
            "OpcodeList1 contains operations outside the Bayer raw domain: {}",
            unsupported.join(", ")
        )));
    }
    Ok(OpcodeList { opcodes })
}

fn apply_opcode_band(
    opcode: &Opcode,
    samples: &mut [f32],
    width: usize,
    height: usize,
    scratch_start_row: usize,
    target_start_row: usize,
    target_rows: usize,
) {
    let scratch_rows = samples.len() / width;
    let scratch_end_row = scratch_start_row + scratch_rows;
    let target_end_row = target_start_row + target_rows;
    match opcode {
        Opcode::Unsupported(_) => {
            unreachable!("unsupported opcodes are rejected before application")
        }
        Opcode::FixVignetteRadial {
            coefficients,
            center_x,
            center_y,
        } => apply_vignette(
            samples,
            width,
            height,
            scratch_start_row,
            scratch_end_row,
            coefficients,
            *center_x,
            *center_y,
        ),
        Opcode::FixBadPixelsConstant { constant } => {
            let constant = *constant as f32;
            let bad = samples
                .iter()
                .enumerate()
                .filter_map(|(index, sample)| (*sample == constant).then_some(index))
                .collect();
            repair_bad_pixels(
                samples,
                width,
                scratch_rows,
                bad,
                target_start_row,
                target_end_row,
            );
        }
        Opcode::FixBadPixelsList { points, rectangles } => {
            let mut bad = Vec::new();
            for &(row, column) in points {
                if (row as usize) >= scratch_start_row
                    && (row as usize) < scratch_end_row
                    && (column as usize) < width
                {
                    bad.push((row as usize - scratch_start_row) * width + column as usize);
                }
            }
            for &(top, left, bottom, right) in rectangles {
                for row in top.max(scratch_start_row as u32)
                    ..bottom.min(scratch_end_row as u32).min(height as u32)
                {
                    for column in left..right.min(width as u32) {
                        bad.push((row as usize - scratch_start_row) * width + column as usize);
                    }
                }
            }
            repair_bad_pixels(
                samples,
                width,
                scratch_rows,
                bad,
                target_start_row,
                target_end_row,
            );
        }
        Opcode::MapTable { region, table } if !table.is_empty() => {
            let last = (table.len() - 1) as f32;
            for_each_region_band(
                *region,
                width,
                height,
                scratch_start_row,
                scratch_end_row,
                |index, _, _| {
                    let table_index = samples[index].round().clamp(0.0, last) as usize;
                    samples[index] = table[table_index] as f32;
                },
            );
        }
        Opcode::MapTable { .. } => {}
        Opcode::MapPolynomial {
            region,
            coefficients,
        } => {
            for_each_region_band(
                *region,
                width,
                height,
                scratch_start_row,
                scratch_end_row,
                |index, _, _| {
                    let x = samples[index] as f64 / 65_535.0;
                    let mut value = 0.0;
                    for coefficient in coefficients.iter().rev() {
                        value = value * x + coefficient;
                    }
                    samples[index] = (value * 65_535.0) as f32;
                },
            );
        }
        Opcode::GainMap {
            region,
            points_v,
            points_h,
            spacing_v,
            spacing_h,
            origin_v,
            origin_h,
            map_planes,
            gains,
        } => apply_gain_map(
            samples,
            width,
            height,
            scratch_start_row,
            scratch_end_row,
            *region,
            *points_v,
            *points_h,
            *spacing_v,
            *spacing_h,
            *origin_v,
            *origin_h,
            *map_planes,
            gains,
        ),
        Opcode::DeltaPerRow { region, values } => {
            if region.plane == 0 && region.planes > 0 && region.col_pitch == 1 {
                let top = (region.top as usize).max(scratch_start_row);
                let bottom = (region.bottom as usize).min(height).min(scratch_end_row);
                let left = region.left as usize;
                let right = (region.right as usize).min(width);
                if top < bottom && left < right {
                    for row in (top..bottom).step_by(region.row_pitch as usize) {
                        let offset = (row - region.top as usize) / region.row_pitch as usize;
                        let delta = values.get(offset).copied().unwrap_or(0.0) * 65_535.0;
                        let row_base = (row - scratch_start_row) * width;
                        for s in &mut samples[row_base + left..row_base + right] {
                            *s += delta;
                        }
                    }
                }
            } else {
                for_each_region_band(
                    *region,
                    width,
                    height,
                    scratch_start_row,
                    scratch_end_row,
                    |index, _, row| {
                        let offset = (row - region.top as usize) / region.row_pitch as usize;
                        samples[index] += values.get(offset).copied().unwrap_or(0.0) * 65_535.0;
                    },
                );
            }
        }
        Opcode::DeltaPerColumn { region, values } => {
            for_each_region_band(
                *region,
                width,
                height,
                scratch_start_row,
                scratch_end_row,
                |index, column, _| {
                    let offset = (column - region.left as usize) / region.col_pitch as usize;
                    samples[index] += values.get(offset).copied().unwrap_or(0.0) * 65_535.0;
                },
            );
        }
        Opcode::ScalePerRow { region, values } => {
            if region.plane == 0 && region.planes > 0 && region.col_pitch == 1 {
                let top = (region.top as usize).max(scratch_start_row);
                let bottom = (region.bottom as usize).min(height).min(scratch_end_row);
                let left = region.left as usize;
                let right = (region.right as usize).min(width);
                if top < bottom && left < right {
                    for row in (top..bottom).step_by(region.row_pitch as usize) {
                        let offset = (row - region.top as usize) / region.row_pitch as usize;
                        let scale = values.get(offset).copied().unwrap_or(1.0);
                        let row_base = (row - scratch_start_row) * width;
                        for s in &mut samples[row_base + left..row_base + right] {
                            *s *= scale;
                        }
                    }
                }
            } else {
                for_each_region_band(
                    *region,
                    width,
                    height,
                    scratch_start_row,
                    scratch_end_row,
                    |index, _, row| {
                        let offset = (row - region.top as usize) / region.row_pitch as usize;
                        samples[index] *= values.get(offset).copied().unwrap_or(1.0);
                    },
                );
            }
        }
        Opcode::ScalePerColumn { region, values } => {
            for_each_region_band(
                *region,
                width,
                height,
                scratch_start_row,
                scratch_end_row,
                |index, column, _| {
                    let offset = (column - region.left as usize) / region.col_pitch as usize;
                    samples[index] *= values.get(offset).copied().unwrap_or(1.0);
                },
            );
        }
    }
}

fn for_each_region_band(
    region: Region,
    width: usize,
    height: usize,
    scratch_start_row: usize,
    scratch_end_row: usize,
    mut operation: impl FnMut(usize, usize, usize),
) {
    if region.plane != 0 || region.planes == 0 {
        return;
    }
    let top = (region.top as usize).max(scratch_start_row);
    let bottom = (region.bottom as usize).min(height);
    let bottom = bottom.min(scratch_end_row);
    let left = region.left as usize;
    let right = (region.right as usize).min(width);
    for row in (top..bottom).step_by(region.row_pitch as usize) {
        for column in (left..right).step_by(region.col_pitch as usize) {
            operation((row - scratch_start_row) * width + column, column, row);
        }
    }
}

fn apply_vignette(
    samples: &mut [f32],
    width: usize,
    height: usize,
    scratch_start_row: usize,
    scratch_end_row: usize,
    coefficients: &[f64; 5],
    center_x: f64,
    center_y: f64,
) {
    let center_x = center_x * width as f64;
    let center_y = center_y * height as f64;
    let max_distance_squared = [
        (0.0, 0.0),
        (width as f64, 0.0),
        (0.0, height as f64),
        (width as f64, height as f64),
    ]
    .into_iter()
    .map(|(x, y)| (x - center_x).powi(2) + (y - center_y).powi(2))
    .fold(0.0_f64, f64::max);
    if max_distance_squared <= 0.0 || !max_distance_squared.is_finite() {
        return;
    }
    let inv_max_d2 = 1.0 / max_distance_squared;
    for row in scratch_start_row..scratch_end_row {
        let row_distance = (row as f64 - center_y).powi(2);
        let row_base = (row - scratch_start_row) * width;
        crate::simd::apply_vignette_row_f32(
            &mut samples[row_base..row_base + width],
            row_distance,
            center_x,
            inv_max_d2,
            coefficients,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_gain_map(
    samples: &mut [f32],
    width: usize,
    height: usize,
    scratch_start_row: usize,
    scratch_end_row: usize,
    region: Region,
    points_v: u32,
    points_h: u32,
    spacing_v: f64,
    spacing_h: f64,
    origin_v: f64,
    origin_h: f64,
    map_planes: u32,
    gains: &[f32],
) {
    let points_v = points_v as usize;
    let points_h = points_h as usize;
    let map_planes = map_planes as usize;
    if points_v == 0
        || points_h == 0
        || map_planes == 0
        || gains.len() < points_v * points_h * map_planes
        || region.plane != 0
        || region.planes == 0
    {
        return;
    }
    let top = (region.top as usize).max(scratch_start_row);
    let bottom = (region.bottom as usize).min(height).min(scratch_end_row);
    let left = region.left as usize;
    let right = (region.right as usize).min(width);
    if top >= bottom || left >= right {
        return;
    }

    let mut row_gain = vec![0.0_f32; points_h];
    let mut row_dg = vec![0.0_f32; points_h];

    if region.col_pitch == 1 {
        let row_span = right - left;
        let mut hw_buf = Vec::with_capacity(row_span);
        let mut runs: Vec<(usize, usize, usize)> = Vec::new();
        for (local_col, column) in (left..right).enumerate() {
            let (h0, _h1, hw) =
                interpolate_index(column as f64 / width as f64, origin_h, spacing_h, points_h);
            hw_buf.push(hw);
            if let Some(last) = runs.last_mut()
                && last.2 == h0
            {
                last.1 = local_col + 1;
            } else {
                runs.push((local_col, local_col + 1, h0));
            }
        }

        for row in (top..bottom).step_by(region.row_pitch as usize) {
            let (v0, v1, vw) =
                interpolate_index(row as f64 / height as f64, origin_v, spacing_v, points_v);
            let row0 = v0 * points_h;
            let row1 = v1 * points_h;
            for h in 0..points_h {
                let tl = gains[(row0 + h) * map_planes];
                let bl = gains[(row1 + h) * map_planes];
                row_gain[h] = tl + (bl - tl) * vw;
            }
            for h in 0..points_h - 1 {
                row_dg[h] = row_gain[h + 1] - row_gain[h];
            }
            row_dg[points_h - 1] = 0.0;

            let row_base = (row - scratch_start_row) * width;
            crate::simd::apply_gain_map_row_runs(
                &mut samples[row_base + left..row_base + right],
                &hw_buf,
                &runs,
                &row_gain,
                &row_dg,
            );
        }
    } else {
        let h_table: Vec<(usize, usize, f32)> = (left..right)
            .step_by(region.col_pitch as usize)
            .map(|column| {
                let (h0, _h1, hw) =
                    interpolate_index(column as f64 / width as f64, origin_h, spacing_h, points_h);
                (column, h0, hw)
            })
            .collect();

        for row in (top..bottom).step_by(region.row_pitch as usize) {
            let (v0, v1, vw) =
                interpolate_index(row as f64 / height as f64, origin_v, spacing_v, points_v);
            let row0 = v0 * points_h;
            let row1 = v1 * points_h;
            for h in 0..points_h {
                let tl = gains[(row0 + h) * map_planes];
                let bl = gains[(row1 + h) * map_planes];
                row_gain[h] = tl + (bl - tl) * vw;
            }
            for h in 0..points_h - 1 {
                row_dg[h] = row_gain[h + 1] - row_gain[h];
            }
            row_dg[points_h - 1] = 0.0;

            let row_base = (row - scratch_start_row) * width;
            for &(column, h0, hw) in &h_table {
                samples[row_base + column] *= row_gain[h0] + row_dg[h0] * hw;
            }
        }
    }
}

fn interpolate_index(
    position: f64,
    origin: f64,
    spacing: f64,
    count: usize,
) -> (usize, usize, f32) {
    let coordinate = if spacing > 0.0 {
        ((position - origin) / spacing).clamp(0.0, (count - 1) as f64)
    } else {
        0.0
    };
    let lower = (coordinate.floor() as usize).min(count - 1);
    (
        lower,
        (lower + 1).min(count - 1),
        (coordinate - lower as f64) as f32,
    )
}

fn repair_bad_pixels(
    samples: &mut [f32],
    width: usize,
    height: usize,
    mut bad: Vec<usize>,
    repair_start_row: usize,
    repair_end_row: usize,
) {
    bad.sort_unstable();
    bad.dedup();
    let mut is_bad = vec![false; samples.len()];
    for &index in &bad {
        if let Some(entry) = is_bad.get_mut(index) {
            *entry = true;
        }
    }
    let mut fixes = Vec::with_capacity(bad.len());
    for index in bad {
        let repair_row = index / width;
        if repair_row < repair_start_row || repair_row >= repair_end_row {
            continue;
        }
        let row = index / width;
        let column = index % width;
        let mut sum = 0.0;
        let mut count = 0.0;
        for (dx, dy) in [
            (-1_isize, 0_isize),
            (1, 0),
            (0, -1),
            (0, 1),
            (-1, -1),
            (1, 1),
            (-1, 1),
            (1, -1),
        ] {
            let neighbor_x = column as isize + dx * BAYER_PERIOD as isize;
            let neighbor_y = row as isize + dy * BAYER_PERIOD as isize;
            if neighbor_x < 0
                || neighbor_y < 0
                || neighbor_x as usize >= width
                || neighbor_y as usize >= height
            {
                continue;
            }
            let neighbor = neighbor_y as usize * width + neighbor_x as usize;
            if !is_bad[neighbor] {
                sum += samples[neighbor];
                count += 1.0;
            }
        }
        if count > 0.0 {
            fixes.push((index, sum / count));
        }
    }
    for (index, value) in fixes {
        samples[index] = value;
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Cursor<'a> {
    const fn new(bytes: &'a [u8]) -> Self { Self { bytes, position: 0 } }

    const fn remaining(&self) -> usize { self.bytes.len().saturating_sub(self.position) }

    fn take(&mut self, count: usize) -> Result<&'a [u8], DecodeError> {
        let end = self
            .position
            .checked_add(count)
            .ok_or_else(|| corrupt("DNG opcode byte range overflows"))?;
        let bytes = self
            .bytes
            .get(self.position..end)
            .ok_or_else(|| corrupt("DNG opcode body is truncated"))?;
        self.position = end;
        Ok(bytes)
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_be_bytes(
            self.take(2)?.try_into().expect("two bytes"),
        ))
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_be_bytes(
            self.take(4)?.try_into().expect("four bytes"),
        ))
    }

    fn f32(&mut self) -> Result<f32, DecodeError> { Ok(f32::from_bits(self.u32()?)) }

    fn f64(&mut self) -> Result<f64, DecodeError> {
        let bytes = self.take(8)?.try_into().expect("eight bytes");
        Ok(f64::from_bits(u64::from_be_bytes(bytes)))
    }

    fn count(&mut self, element_bytes: usize) -> Result<usize, DecodeError> {
        let count = self.u32()? as usize;
        if count > MAX_ELEMENTS || count.saturating_mul(element_bytes) > self.remaining() {
            return Err(corrupt(format!("invalid DNG opcode with {count} elements")));
        }
        Ok(count)
    }

    fn region(&mut self) -> Result<Region, DecodeError> {
        Ok(Region {
            top: self.u32()?,
            left: self.u32()?,
            bottom: self.u32()?,
            right: self.u32()?,
            plane: self.u32()?,
            planes: self.u32()?,
            row_pitch: self.u32()?.max(1),
            col_pitch: self.u32()?.max(1),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{apply, parse};

    fn opcode(id: u32, body: &[u8]) -> Vec<u8> {
        let mut bytes = id.to_be_bytes().to_vec();
        bytes.extend_from_slice(&0x0103_0000_u32.to_be_bytes());
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(&u32::try_from(body.len()).unwrap().to_be_bytes());
        bytes.extend_from_slice(body);
        bytes
    }

    fn list(opcodes: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = u32::try_from(opcodes.len()).unwrap().to_be_bytes().to_vec();
        for opcode in opcodes {
            bytes.extend_from_slice(opcode);
        }
        bytes
    }

    fn region(top: u32, left: u32, bottom: u32, right: u32, pitch: u32) -> Vec<u8> {
        [top, left, bottom, right, 0, 1, pitch, pitch]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect()
    }

    fn all_region() -> Vec<u8> { region(0, 0, u32::MAX, u32::MAX, 1) }

    #[test]
    fn map_table_rounds_and_clamps_indices() {
        let mut body = all_region();
        body.extend_from_slice(&3_u32.to_be_bytes());
        for value in [10_u16, 20, 30] {
            body.extend_from_slice(&value.to_be_bytes());
        }
        let mut samples = [0.49, 1.49, 2.5, 100.0];

        apply(&list(&[opcode(7, &body)]), &mut samples, 4, 1).unwrap();

        assert_eq!(samples, [10.0, 20.0, 30.0, 30.0]);
    }

    #[test]
    fn map_polynomial_uses_the_sixteen_bit_sample_domain() {
        let mut body = all_region();
        body.extend_from_slice(&1_u32.to_be_bytes());
        for coefficient in [0.25_f64, 0.5] {
            body.extend_from_slice(&coefficient.to_bits().to_be_bytes());
        }
        let mut samples = [0.0, 32_768.0];

        apply(&list(&[opcode(8, &body)]), &mut samples, 2, 1).unwrap();

        assert!((samples[0] - 16_383.75).abs() < 0.001, "{samples:?}");
        assert!((samples[1] - 32_767.75).abs() < 0.001, "{samples:?}");
    }

    #[test]
    fn gain_map_interpolates_before_scale() {
        let mut gain = region(0, 0, 2, 2, 1);
        gain.extend_from_slice(&2_u32.to_be_bytes());
        gain.extend_from_slice(&2_u32.to_be_bytes());
        for value in [1.0_f64, 1.0, 0.0, 0.0] {
            gain.extend_from_slice(&value.to_bits().to_be_bytes());
        }
        gain.extend_from_slice(&1_u32.to_be_bytes());
        for value in [1.0_f32, 2.0, 3.0, 4.0] {
            gain.extend_from_slice(&value.to_bits().to_be_bytes());
        }

        let mut scale = region(0, 0, 2, 2, 1);
        scale.extend_from_slice(&2_u32.to_be_bytes());
        scale.extend_from_slice(&1.0_f32.to_bits().to_be_bytes());
        scale.extend_from_slice(&0.5_f32.to_bits().to_be_bytes());

        let mut samples = [1.0; 4];
        apply(
            &list(&[opcode(9, &gain), opcode(12, &scale)]),
            &mut samples,
            2,
            2,
        )
        .unwrap();

        assert_eq!(samples, [1.0, 1.5, 1.0, 1.25]);
    }

    #[test]
    fn row_and_column_deltas_use_the_region_origin() {
        let mut rows = region(0, 0, 2, 2, 1);
        rows.extend_from_slice(&2_u32.to_be_bytes());
        for value in [0.0001_f32, 0.0002] {
            rows.extend_from_slice(&value.to_bits().to_be_bytes());
        }
        let mut columns = region(0, 0, 2, 2, 1);
        columns.extend_from_slice(&2_u32.to_be_bytes());
        for value in [0.0003_f32, 0.0004] {
            columns.extend_from_slice(&value.to_bits().to_be_bytes());
        }
        let mut samples = [0.0; 4];

        apply(
            &list(&[opcode(10, &rows), opcode(11, &columns)]),
            &mut samples,
            2,
            2,
        )
        .unwrap();

        for (actual, expected) in samples
            .into_iter()
            .zip([26.214, 32.767_5, 32.767_5, 39.321])
        {
            assert!((actual - expected).abs() < 0.02, "{actual} != {expected}");
        }
    }

    #[test]
    fn vignette_normalizes_to_the_farthest_corner() {
        let mut body = Vec::new();
        for value in [0.5_f64, 0.0, 0.0, 0.0, 0.0, 0.5, 0.5] {
            body.extend_from_slice(&value.to_bits().to_be_bytes());
        }
        let mut samples = [1.0; 16];

        apply(&list(&[opcode(3, &body)]), &mut samples, 4, 4).unwrap();

        assert!((samples[0] - 1.5).abs() < 1e-6);
        assert!((samples[2 * 4 + 2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn bad_pixel_repairs_use_nearest_same_colour_neighbours() {
        let mut body = 0_u32.to_be_bytes().to_vec();
        body.extend_from_slice(&1_u32.to_be_bytes());
        body.extend_from_slice(&0_u32.to_be_bytes());
        body.extend_from_slice(&2_u32.to_be_bytes());
        body.extend_from_slice(&2_u32.to_be_bytes());
        let mut samples = [10.0; 36];
        samples[2 * 6 + 2] = 1000.0;

        apply(&list(&[opcode(5, &body)]), &mut samples, 6, 6).unwrap();

        assert_eq!(samples[2 * 6 + 2], 10.0);
    }

    #[test]
    fn unsupported_operations_are_reported() {
        let error = apply(&list(&[opcode(1, &[])]), &mut [1.0], 1, 1).unwrap_err();
        assert!(error.to_string().contains("WarpRectilinear"));

        let error = apply(&list(&[opcode(99, &[])]), &mut [1.0], 1, 1).unwrap_err();
        assert!(error.to_string().contains("Other"));
    }

    #[test]
    fn malformed_lists_are_rejected() {
        assert!(apply(&[0, 0, 0, 1], &mut [1.0], 1, 1).is_err());

        let mut oversized = 4097_u32.to_be_bytes().to_vec();
        oversized.extend_from_slice(&opcode(4, &[0; 8]));
        assert!(apply(&oversized, &mut [1.0], 1, 1).is_err());

        let mut body = all_region();
        body.extend_from_slice(&u32::MAX.to_be_bytes());
        assert!(apply(&list(&[opcode(10, &body)]), &mut [1.0], 1, 1).is_err());
    }

    #[test]
    fn row_bands_preserve_neighborhood_halo_and_operation_order() {
        let mut table = region(0, 0, u32::MAX, u32::MAX, 1);
        table.extend_from_slice(&8_u32.to_be_bytes());
        for value in [0_u16, 1, 2, 3, 4, 5, 6, 7] {
            table.extend_from_slice(&value.to_be_bytes());
        }
        let bad = 0_u32.to_be_bytes().to_vec();
        let mut scale = region(0, 0, u32::MAX, u32::MAX, 1);
        scale.extend_from_slice(&2_u32.to_be_bytes());
        for value in [1.0_f32, 2.0] {
            scale.extend_from_slice(&value.to_bits().to_be_bytes());
        }

        let width = 8;
        let height = 6;
        let mut samples = (0..width * height)
            .map(|index| ((index % 7) + 1) as f32)
            .collect::<Vec<_>>();
        samples[3 * width + 4] = 0.0;

        let bytes = list(&[opcode(7, &table), opcode(4, &bad), opcode(12, &scale)]);
        let parsed = parse(&bytes).unwrap();
        let mut expected = samples.clone();
        parsed.apply_full(&mut expected, width, height);

        let source = samples.clone();
        let mut actual = samples;
        for start in (0..height).step_by(2) {
            let rows = 2;
            let top_halo = start.min(2);
            let bottom_halo = (height - start - rows).min(2);
            let scratch_start = start - top_halo;
            let scratch_rows = top_halo + rows + bottom_halo;
            let mut scratch =
                source[scratch_start * width..(scratch_start + scratch_rows) * width].to_vec();
            parsed.apply_band(&mut scratch, width, height, scratch_start, top_halo, rows);
            actual[start * width..(start + rows) * width]
                .copy_from_slice(&scratch[top_halo * width..(top_halo + rows) * width]);
        }

        assert_eq!(actual, expected);
    }

    #[test]
    fn identity_predicate_is_conservative_for_nan_region_and_bounds() {
        use super::SampleDomain;

        // Delta 0.0 is identity on integers, never on Float (-0.0 + 0.0 = +0.0)
        // or NaN.
        let mut delta_zero = all_region();
        delta_zero.extend_from_slice(&1_u32.to_be_bytes());
        delta_zero.extend_from_slice(&0.0_f32.to_bits().to_be_bytes());
        let parsed = parse(&list(&[opcode(10, &delta_zero)])).unwrap();
        assert!(parsed.is_exact_identity(SampleDomain::Integer { max_sample: 65535 }, 4, 4));
        assert!(!parsed.is_exact_identity(SampleDomain::Float, 4, 4));

        // NaN delta is never identity.
        let mut delta_nan = all_region();
        delta_nan.extend_from_slice(&1_u32.to_be_bytes());
        delta_nan.extend_from_slice(&f32::NAN.to_bits().to_be_bytes());
        let parsed = parse(&list(&[opcode(10, &delta_nan)])).unwrap();
        assert!(!parsed.is_exact_identity(SampleDomain::Integer { max_sample: 255 }, 4, 4));

        // Out-of-bounds region is identity even for non-1.0 scale.
        let mut empty_scale = region(10, 0, 20, 4, 1);
        empty_scale.extend_from_slice(&1_u32.to_be_bytes());
        empty_scale.extend_from_slice(&2.5_f32.to_bits().to_be_bytes());
        let parsed = parse(&list(&[opcode(12, &empty_scale)])).unwrap();
        assert!(parsed.is_exact_identity(SampleDomain::Integer { max_sample: 65535 }, 4, 4));

        // Vignette with zero coefficients and finite center is identity; NaN
        // center is not.
        let mut vig_ok = Vec::new();
        for v in [0.0_f64, 0.0, 0.0, 0.0, 0.0, 0.5, 0.5] {
            vig_ok.extend_from_slice(&v.to_bits().to_be_bytes());
        }
        let parsed = parse(&list(&[opcode(3, &vig_ok)])).unwrap();
        assert!(parsed.is_exact_identity(SampleDomain::Integer { max_sample: 65535 }, 4, 4));

        let mut vig_nan = Vec::new();
        for v in [0.0_f64, 0.0, 0.0, 0.0, 0.0, f64::NAN, 0.5] {
            vig_nan.extend_from_slice(&v.to_bits().to_be_bytes());
        }
        let parsed = parse(&list(&[opcode(3, &vig_nan)])).unwrap();
        assert!(!parsed.is_exact_identity(SampleDomain::Integer { max_sample: 65535 }, 4, 4));

        // GainMap all 1.0 across plane 0 is identity; non-1.0 is not.
        let mut gain = all_region();
        gain.extend_from_slice(&2_u32.to_be_bytes());
        gain.extend_from_slice(&2_u32.to_be_bytes());
        for v in [1.0_f64, 1.0, 0.0, 0.0] {
            gain.extend_from_slice(&v.to_bits().to_be_bytes());
        }
        gain.extend_from_slice(&2_u32.to_be_bytes());
        for v in [1.0_f32, 9.0, 1.0, 9.0, 1.0, 9.0, 1.0, 9.0] {
            gain.extend_from_slice(&v.to_bits().to_be_bytes());
        }
        let parsed = parse(&list(&[opcode(9, &gain)])).unwrap();
        assert!(parsed.is_exact_identity(SampleDomain::Integer { max_sample: 16383 }, 4, 4));

        // FixBadPixelsList outside image is identity; inside is not.
        let mut bad_out = 0_u32.to_be_bytes().to_vec();
        bad_out.extend_from_slice(&1_u32.to_be_bytes());
        bad_out.extend_from_slice(&0_u32.to_be_bytes());
        bad_out.extend_from_slice(&10_u32.to_be_bytes());
        bad_out.extend_from_slice(&0_u32.to_be_bytes());
        let parsed = parse(&list(&[opcode(5, &bad_out)])).unwrap();
        assert!(parsed.is_exact_identity(SampleDomain::Integer { max_sample: 16383 }, 4, 4));
        assert!(!parsed.is_exact_identity(SampleDomain::Integer { max_sample: 16383 }, 4, 11));
    }

    #[test]
    fn simd_vignette_and_gain_map_match_scalar_oracle() {
        let w = 37_usize;
        let h = 23_usize;
        let coeffs = [0.12_f64, -0.04, 0.015, -0.003, 0.0005];
        let mut got_vig: Vec<f32> = (0..w * h).map(|i| 100.0 + (i % 97) as f32).collect();
        let mut exp_vig = got_vig.clone();
        super::apply_vignette(&mut got_vig, w, h, 0, h, &coeffs, 0.45, 0.55);
        let cx = 0.45 * w as f64;
        let cy = 0.55 * h as f64;
        let max_d2 = [
            (0.0, 0.0),
            (w as f64, 0.0),
            (0.0, h as f64),
            (w as f64, h as f64),
        ]
        .into_iter()
        .map(|(x, y)| (x - cx).powi(2) + (y - cy).powi(2))
        .fold(0.0_f64, f64::max);
        for r in 0..h {
            for c in 0..w {
                let r2 = ((c as f64 - cx).powi(2) + (r as f64 - cy).powi(2)) / max_d2;
                let g = 1.0
                    + r2 * (coeffs[0]
                        + r2 * (coeffs[1] + r2 * (coeffs[2] + r2 * (coeffs[3] + r2 * coeffs[4]))));
                exp_vig[r * w + c] *= g as f32;
            }
        }
        for (i, (&a, &e)) in got_vig.iter().zip(&exp_vig).enumerate() {
            assert!(
                (a - e).abs() <= 1e-4,
                "vignette mismatch at {i}: {a} vs {e}"
            );
        }

        let gains: Vec<f32> = (0..5 * 17).map(|i| 0.9 + (i % 13) as f32 * 0.03).collect();
        for col_pitch in [1_u32, 2_u32] {
            for &(pv, ph, sv, sh, ov, oh) in &[
                (5_u32, 17_u32, 0.25_f64, 0.0625_f64, 0.0_f64, 0.0_f64),
                (5_u32, 1_u32, 0.25_f64, 0.0_f64, -0.1_f64, 0.5_f64),
            ] {
                let reg = super::Region {
                    top: 1,
                    left: 2,
                    bottom: h as u32 - 1,
                    right: w as u32 - 1,
                    plane: 0,
                    planes: 1,
                    row_pitch: 1,
                    col_pitch,
                };
                let mut got: Vec<f32> = (0..w * h).map(|i| 500.0 + (i % 53) as f32).collect();
                let mut exp = got.clone();
                super::apply_gain_map(&mut got, w, h, 0, h, reg, pv, ph, sv, sh, ov, oh, 1, &gains);
                for r in (reg.top as usize..reg.bottom as usize).step_by(reg.row_pitch as usize) {
                    let (v0, v1, vw) =
                        super::interpolate_index(r as f64 / h as f64, ov, sv, pv as usize);
                    for c in (reg.left as usize..reg.right as usize).step_by(col_pitch as usize) {
                        let (h0, h1, hw) =
                            super::interpolate_index(c as f64 / w as f64, oh, sh, ph as usize);
                        let tl = gains[v0 * ph as usize + h0];
                        let tr = gains[v0 * ph as usize + h1];
                        let bl = gains[v1 * ph as usize + h0];
                        let br = gains[v1 * ph as usize + h1];
                        let tg = tl + (tr - tl) * hw;
                        let bg = bl + (br - bl) * hw;
                        exp[r * w + c] *= tg + (bg - tg) * vw;
                    }
                }
                for (i, (&a, &e)) in got.iter().zip(&exp).enumerate() {
                    assert!(
                        (a - e).abs() <= 1e-3,
                        "gain_map mismatch pitch={col_pitch} ph={ph} at {i}: {a} vs {e}"
                    );
                }
            }
        }
    }
}
