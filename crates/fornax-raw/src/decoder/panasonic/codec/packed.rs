use fornax_large_alloc::zeroed_samples;
use rayon::prelude::*;

use super::{finish_buffer, pixels, single_payload};
use crate::decoder::panasonic::error::invalid;
use crate::decoder::panasonic::{CodecError, DecodeRequest, SampleBuffer, SampleFormat};

pub fn decode_unpacked_12(request: &DecodeRequest<'_>) -> Result<SampleBuffer, CodecError> {
    validate(request, "Panasonic unpacked 12-bit")?;
    let sample_count = pixels(request, "Panasonic unpacked 12-bit")?;
    let required = sample_count
        .checked_mul(2)
        .ok_or_else(|| invalid("Panasonic unpacked 12-bit payload size overflow"))?;
    let payload = single_payload(request, "Panasonic unpacked 12-bit")?;
    if payload.len() < required {
        return Err(invalid(format!(
            "Panasonic unpacked 12-bit payload has {} bytes, {required} required",
            payload.len()
        )));
    }
    let mut output = zeroed_samples::<u16>(sample_count).map_err(|e| invalid(e.to_string()))?;
    output
        .par_chunks_mut(65_536)
        .zip(payload[..required].par_chunks(131_072))
        .for_each(|(dst, src)| crate::simd::unpack_u16_le_shr4(src, dst));
    finish_buffer(request, output)
}

#[inline(always)]
fn unpack_pair(b0: u8, b1: u8, b2: u8) -> (u16, u16) {
    let p0 = u16::from(b0) | (u16::from(b1 & 0x0f) << 8);
    let p1 = (u16::from(b1) >> 4) | (u16::from(b2) << 4);
    (p0, p1)
}

pub fn decode_packed_12_control(request: &DecodeRequest<'_>) -> Result<SampleBuffer, CodecError> {
    validate(request, "Panasonic packed 12-bit control")?;
    let sample_count = pixels(request, "Panasonic packed 12-bit control")?;
    let mut output = zeroed_samples::<u16>(sample_count).map_err(|e| invalid(e.to_string()))?;
    let payload = single_payload(request, "Panasonic packed 12-bit control")?;

    if request.width == 0 || request.height == 0 {
        return finish_buffer(request, output);
    }

    let full_groups = request.width / 10;
    let rem_cols = request.width % 10;
    let rem_bytes = if rem_cols == 0 {
        0
    } else {
        rem_cols
            .checked_mul(3)
            .map(|bits| bits.div_ceil(2))
            .ok_or_else(|| invalid("Panasonic packed group size overflow"))?
    };
    let row_bytes = full_groups
        .checked_mul(16)
        .and_then(|b| b.checked_add(rem_bytes))
        .ok_or_else(|| invalid("Panasonic packed payload offset overflow"))?;
    let total_bytes = row_bytes
        .checked_mul(request.height)
        .ok_or_else(|| invalid("Panasonic packed payload offset overflow"))?;
    if payload.len() < total_bytes {
        return Err(invalid("Panasonic packed payload is truncated"));
    }

    const BAND_ROWS: usize = 32;
    let width = request.width;
    let full_cols = full_groups * 10;
    let full_bytes = full_groups * 16;

    output
        .par_chunks_mut(width * BAND_ROWS)
        .zip(payload[..total_bytes].par_chunks(row_bytes * BAND_ROWS))
        .for_each(|(out_band, src_band)| {
            for (out_row, src_row) in out_band
                .chunks_exact_mut(width)
                .zip(src_band.chunks_exact(row_bytes))
            {
                let (dst_full, dst_rem) = out_row.split_at_mut(full_cols);
                let (src_full, src_rem) = src_row.split_at(full_bytes);
                for (dg, sg) in dst_full
                    .as_chunks_mut::<10>()
                    .0
                    .iter_mut()
                    .zip(src_full.as_chunks::<16>().0)
                {
                    let (a, b) = unpack_pair(sg[0], sg[1], sg[2]);
                    let (c, d) = unpack_pair(sg[3], sg[4], sg[5]);
                    let (e, f) = unpack_pair(sg[6], sg[7], sg[8]);
                    let (g, h) = unpack_pair(sg[9], sg[10], sg[11]);
                    let (i, j) = unpack_pair(sg[12], sg[13], sg[14]);
                    *dg = [a, b, c, d, e, f, g, h, i, j];
                }
                if rem_cols > 0 {
                    for (dp, sp) in dst_rem
                        .as_chunks_mut::<2>()
                        .0
                        .iter_mut()
                        .zip(src_rem.as_chunks::<3>().0)
                    {
                        let (p0, p1) = unpack_pair(sp[0], sp[1], sp[2]);
                        *dp = [p0, p1];
                    }
                    if rem_cols % 2 == 1 {
                        dst_rem[rem_cols - 1] = u16::from(src_rem[rem_bytes - 2])
                            | (u16::from(src_rem[rem_bytes - 1] & 0x0f) << 8);
                    }
                }
            }
        });

    finish_buffer(request, output)
}

fn validate(request: &DecodeRequest<'_>, format: &str) -> Result<(), CodecError> {
    if request.sample_format != SampleFormat::Integer || request.bits_per_sample != 12 {
        return Err(invalid(format!("{format} requires 12-bit integer samples")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use fornax_codec::{ByteOrder, Chunk, Predictor};

    use super::*;

    #[test]
    fn unpacked_and_packed_12_match_scalar_across_widths() {
        for w in 1_usize..=35 {
            let h = 4_usize;
            let pixels = w * h;
            let u_src: Vec<u8> = (0..pixels * 2)
                .map(|i| ((i * 37 + 5) & 0xff) as u8)
                .collect();
            let u_chunks = [Chunk {
                offset: 0,
                byte_count: u_src.len(),
            }];
            let u_req = DecodeRequest {
                source: &u_src,
                width: w,
                height: h,
                chunk_width: w,
                chunk_height: h,
                chunks: &u_chunks,
                bits_per_sample: 12,
                sample_format: SampleFormat::Integer,
                byte_order: ByteOrder::Little,
                predictor: Predictor::None,
            };
            let u_got = decode_unpacked_12(&u_req).unwrap();
            let u_exp: Vec<u16> = u_src
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes(*b) >> 4)
                .collect();
            let SampleBuffer::U16(u_img) = u_got else {
                panic!("expected U16 sample buffer");
            };
            assert_eq!(u_img.into_raw(), u_exp, "unpacked w={w}");

            let full_groups = w / 10;
            let rem_cols = w % 10;
            let rem_bytes = if rem_cols == 0 {
                0
            } else {
                (rem_cols * 3).div_ceil(2)
            };
            let row_bytes = full_groups * 16 + rem_bytes;
            let p_src: Vec<u8> = (0..row_bytes * h)
                .map(|i| ((i * 91 + 3) & 0xff) as u8)
                .collect();
            let p_chunks = [Chunk {
                offset: 0,
                byte_count: p_src.len(),
            }];
            let p_req = DecodeRequest {
                source: &p_src,
                width: w,
                height: h,
                chunk_width: w,
                chunk_height: h,
                chunks: &p_chunks,
                bits_per_sample: 12,
                sample_format: SampleFormat::Integer,
                byte_order: ByteOrder::Little,
                predictor: Predictor::None,
            };
            let p_got = decode_packed_12_control(&p_req).unwrap();
            let mut p_exp = vec![0_u16; pixels];
            let mut pos = 0;
            for r in 0..h {
                let mut c = 0;
                while c < w {
                    let count = (w - c).min(10);
                    let data_bytes = if count == 10 {
                        15
                    } else {
                        (count * 3).div_ceil(2)
                    };
                    let group_bytes = data_bytes + usize::from(count == 10);
                    let group = &p_src[pos..pos + group_bytes];
                    for (pi, pair) in group[..data_bytes].as_chunks::<3>().0.iter().enumerate() {
                        let first = c + pi * 2;
                        if first >= c + count {
                            break;
                        }
                        p_exp[r * w + first] =
                            u16::from(pair[0]) | (u16::from(pair[1] & 0x0f) << 8);
                        if first + 1 < c + count {
                            p_exp[r * w + first + 1] =
                                (u16::from(pair[1]) >> 4) | (u16::from(pair[2]) << 4);
                        }
                    }
                    if count % 2 == 1 {
                        p_exp[r * w + c + count - 1] = u16::from(group[data_bytes - 2])
                            | (u16::from(group[data_bytes - 1] & 0x0f) << 8);
                    }
                    pos += group_bytes;
                    c += count;
                }
            }
            let SampleBuffer::U16(p_img) = p_got else {
                panic!("expected U16 sample buffer");
            };
            assert_eq!(p_img.into_raw(), p_exp, "packed w={w}");
        }
    }
}
