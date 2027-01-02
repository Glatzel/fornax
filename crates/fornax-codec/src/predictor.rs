//! Reversible sample predictors used by compressed chunks.

use crate::CodecError;
use crate::error::invalid;
use crate::request::{ByteOrder, SampleFormat};

/// Reversible per-chunk predictor applied before sample reconstruction.
///
/// # Examples
///
/// ```
/// assert_eq!(fornax_codec::Predictor::None, fornax_codec::Predictor::None);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Predictor {
    /// Samples are not predicted.
    None,
    /// Horizontal integer differencing using the previous sample.
    HorizontalInteger,
    /// Horizontal integer differencing with a per-channel sample stride.
    ///
    /// In chunky multi-sample images, each channel is differenced against the
    /// same channel of the previous pixel (`samples_per_pixel` scalar samples
    /// earlier).
    HorizontalIntegerStrided {
        /// Number of interleaved scalar samples per pixel.
        samples_per_pixel: usize,
    },
    /// TIFF floating-point byte shuffling and differencing.
    FloatingPoint {
        /// Distance between differenced bytes.
        byte_stride: usize,
    },
}

/// Row geometry shared by `reverse` and `apply`.
struct Layout {
    bytes_per_sample: usize,
    row_bytes: usize,
    needed: usize,
}

fn layout(width: usize, height: usize, bits: u16) -> Result<Layout, CodecError> {
    let bytes_per_sample = usize::from(bits.div_ceil(8));
    let row_bytes = width
        .checked_mul(bytes_per_sample)
        .ok_or_else(|| invalid("predictor row size overflow"))?;
    let needed = row_bytes
        .checked_mul(height)
        .ok_or_else(|| invalid("predictor payload size overflow"))?;
    Ok(Layout {
        bytes_per_sample,
        row_bytes,
        needed,
    })
}

fn check_horizontal(sample_format: SampleFormat, bits: u16) -> Result<(), CodecError> {
    if sample_format != SampleFormat::Integer || !matches!(bits, 8 | 16 | 32) {
        return Err(invalid(
            "horizontal prediction requires 8/16/32-bit integers",
        ));
    }
    Ok(())
}

fn check_horizontal_strided(
    sample_format: SampleFormat,
    bits: u16,
    width: usize,
    samples_per_pixel: usize,
) -> Result<(), CodecError> {
    check_horizontal(sample_format, bits)?;
    if samples_per_pixel == 0 {
        return Err(invalid(
            "horizontal prediction requires at least one sample per pixel",
        ));
    }
    if !width.is_multiple_of(samples_per_pixel) {
        return Err(invalid(
            "horizontal prediction row width must be a multiple of samples per pixel",
        ));
    }
    Ok(())
}

fn check_floating_point(
    sample_format: SampleFormat,
    bits: u16,
    byte_stride: usize,
) -> Result<(), CodecError> {
    if sample_format != SampleFormat::Float
        || !matches!(bits, 16 | 24 | 32 | 64)
        || byte_stride == 0
    {
        return Err(invalid(
            "floating-point prediction requires 16/24/32/64-bit floats and non-zero stride",
        ));
    }
    Ok(())
}

pub fn reverse_floating_row(
    inflated: &[u8],
    output: &mut [u8],
    width: usize,
    bits: u16,
    byte_stride: usize,
) -> Result<(), CodecError> {
    check_floating_point(SampleFormat::Float, bits, byte_stride)?;
    let row_bytes = width
        .checked_mul(usize::from(bits.div_ceil(8)))
        .ok_or_else(|| invalid("predictor row size overflow"))?;
    if inflated.len() < row_bytes || output.len() < row_bytes {
        return Err(invalid("predicted payload is truncated"));
    }
    output[..row_bytes].copy_from_slice(&inflated[..row_bytes]);
    let row = &mut output[..row_bytes];
    if !crate::simd::undiff_u8_strided(row, byte_stride) {
        if byte_stride == 1 {
            crate::simd::undiff_u8(row);
        } else {
            for index in byte_stride..row_bytes {
                row[index] = row[index].wrapping_add(row[index - byte_stride]);
            }
        }
    }
    Ok(())
}

pub fn reverse(
    payload: &mut [u8],
    predictor: Predictor,
    width: usize,
    height: usize,
    bits: u16,
    sample_format: SampleFormat,
    byte_order: ByteOrder,
) -> Result<(), CodecError> {
    if predictor == Predictor::None {
        return Ok(());
    }
    let Layout {
        bytes_per_sample,
        row_bytes,
        needed,
    } = layout(width, height, bits)?;
    if payload.len() < needed {
        return Err(invalid("predicted payload is truncated"));
    }

    match predictor {
        Predictor::None => {}
        Predictor::HorizontalInteger => {
            check_horizontal(sample_format, bits)?;
            if needed == 0 {
                return Ok(());
            }
            integer_rows::<true>(
                &mut payload[..needed],
                row_bytes,
                bytes_per_sample,
                byte_order,
            );
        }
        Predictor::HorizontalIntegerStrided { samples_per_pixel } => {
            check_horizontal_strided(sample_format, bits, width, samples_per_pixel)?;
            if needed == 0 {
                return Ok(());
            }
            integer_rows_strided::<true>(
                &mut payload[..needed],
                row_bytes,
                bytes_per_sample,
                byte_order,
                samples_per_pixel,
            );
        }
        Predictor::FloatingPoint { byte_stride } => {
            check_floating_point(sample_format, bits, byte_stride)?;
            if needed == 0 {
                return Ok(());
            }
            let little = byte_order == ByteOrder::Little;
            let mut scratch = vec![0_u8; row_bytes];
            for row in payload[..needed].chunks_exact_mut(row_bytes) {
                if byte_stride == 1 {
                    crate::simd::undiff_u8(row);
                } else if !crate::simd::undiff_u8_strided(row, byte_stride) {
                    for index in byte_stride..row_bytes {
                        row[index] = row[index].wrapping_add(row[index - byte_stride]);
                    }
                }
                scratch.copy_from_slice(row);
                match bytes_per_sample {
                    2 => crate::simd::unshuffle_bytes_2(&scratch, row, width, little),
                    4 => crate::simd::unshuffle_bytes_4(&scratch, row, width, little),
                    _ => {
                        for byte in 0..bytes_per_sample {
                            let dst = if little {
                                bytes_per_sample - 1 - byte
                            } else {
                                byte
                            };
                            let plane = &scratch[byte * width..][..width];
                            for (sample, &value) in
                                row.chunks_exact_mut(bytes_per_sample).zip(plane)
                            {
                                sample[dst] = value;
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn apply(
    payload: &mut [u8],
    predictor: Predictor,
    width: usize,
    height: usize,
    bits: u16,
    sample_format: SampleFormat,
    byte_order: ByteOrder,
) -> Result<(), CodecError> {
    if predictor == Predictor::None {
        return Ok(());
    }
    let Layout {
        bytes_per_sample,
        row_bytes,
        needed,
    } = layout(width, height, bits)?;
    if payload.len() != needed {
        return Err(invalid("predictor payload size does not match the tile"));
    }

    match predictor {
        Predictor::None => {}
        Predictor::HorizontalInteger => {
            check_horizontal(sample_format, bits)?;
            if needed == 0 {
                return Ok(());
            }
            integer_rows::<false>(payload, row_bytes, bytes_per_sample, byte_order);
        }
        Predictor::HorizontalIntegerStrided { samples_per_pixel } => {
            check_horizontal_strided(sample_format, bits, width, samples_per_pixel)?;
            if needed == 0 {
                return Ok(());
            }
            integer_rows_strided::<false>(
                payload,
                row_bytes,
                bytes_per_sample,
                byte_order,
                samples_per_pixel,
            );
        }
        Predictor::FloatingPoint { byte_stride } => {
            check_floating_point(sample_format, bits, byte_stride)?;
            if needed == 0 {
                return Ok(());
            }
            let little = byte_order == ByteOrder::Little;
            let head = byte_stride.min(row_bytes);
            let mut scratch = vec![0_u8; row_bytes];
            for row in payload.chunks_exact_mut(row_bytes) {
                match bytes_per_sample {
                    2 => crate::simd::shuffle_bytes_2(row, &mut scratch, width, little),
                    4 => crate::simd::shuffle_bytes_4(row, &mut scratch, width, little),
                    _ => {
                        for byte in 0..bytes_per_sample {
                            let src = if little {
                                bytes_per_sample - 1 - byte
                            } else {
                                byte
                            };
                            let plane = &mut scratch[byte * width..][..width];
                            for (out, sample) in
                                plane.iter_mut().zip(row.chunks_exact(bytes_per_sample))
                            {
                                *out = sample[src];
                            }
                        }
                    }
                }
                row[..head].copy_from_slice(&scratch[..head]);
                if row_bytes > byte_stride {
                    crate::simd::sub_bytes_slice(
                        &scratch[byte_stride..],
                        &scratch,
                        &mut row[byte_stride..],
                    );
                }
            }
        }
    }
    Ok(())
}

/// Dispatches once on sample width and byte order, then runs a tight per-row
/// loop.
///
/// `ADD = true` reverses horizontal differencing, `ADD = false` applies it.
fn integer_rows<const ADD: bool>(
    payload: &mut [u8],
    row_bytes: usize,
    bytes_per_sample: usize,
    byte_order: ByteOrder,
) {
    let swap_bytes = (byte_order == ByteOrder::Big) != cfg!(target_endian = "big");
    match bytes_per_sample {
        1 => {
            if ADD {
                crate::simd::undiff_u8_rows(payload, row_bytes);
            } else {
                crate::simd::diff_u8_rows(payload, row_bytes);
            }
        }
        2 => {
            if ADD {
                crate::simd::undiff_u16_rows(payload, row_bytes, swap_bytes);
            } else {
                crate::simd::diff_u16_rows(payload, row_bytes, swap_bytes);
            }
        }
        4 => {
            if ADD {
                crate::simd::undiff_u32_rows(payload, row_bytes, swap_bytes);
            } else {
                crate::simd::diff_u32_rows(payload, row_bytes, swap_bytes);
            }
        }
        _ => unreachable!("the sample width is validated by the caller"),
    }
}

fn integer_rows_strided<const ADD: bool>(
    payload: &mut [u8],
    row_bytes: usize,
    bytes_per_sample: usize,
    byte_order: ByteOrder,
    stride: usize,
) {
    if stride == 1 {
        integer_rows::<ADD>(payload, row_bytes, bytes_per_sample, byte_order);
        return;
    }

    let swap_bytes = (byte_order == ByteOrder::Big) != cfg!(target_endian = "big");
    if bytes_per_sample == 1 {
        if ADD {
            for row in payload.chunks_exact_mut(row_bytes) {
                if !crate::simd::undiff_u8_strided(row, stride) {
                    for index in stride..row_bytes {
                        row[index] = row[index].wrapping_add(row[index - stride]);
                    }
                }
            }
        } else {
            for row in payload.chunks_exact_mut(row_bytes) {
                crate::simd::diff_u8_strided(row, stride);
            }
        }
        return;
    }
    if bytes_per_sample == 2 {
        if !ADD {
            for row in payload.chunks_exact_mut(row_bytes) {
                crate::simd::diff_u16_strided(row, stride, swap_bytes);
            }
            return;
        }
        if !swap_bytes && matches!(stride, 2..=4) {
            let mut scratch = [0_u16; 4];
            for row in payload.chunks_exact_mut(row_bytes) {
                if !crate::simd::undiff_u16_strided(row, stride, swap_bytes) {
                    let acc = &mut scratch[..stride];
                    acc.fill(0);
                    match byte_order {
                        ByteOrder::Little => undiff_row_strided(
                            row,
                            acc,
                            u16::from_le_bytes,
                            u16::to_le_bytes,
                            u16::wrapping_add,
                        ),
                        ByteOrder::Big => undiff_row_strided(
                            row,
                            acc,
                            u16::from_be_bytes,
                            u16::to_be_bytes,
                            u16::wrapping_add,
                        ),
                    }
                }
            }
            return;
        }
    }

    macro_rules! run {
        ($zero:expr, $from:expr, $to:expr, $add:expr, $sub:expr) => {{
            let mut scratch = vec![$zero; stride];
            for row in payload.chunks_exact_mut(row_bytes) {
                scratch.fill($zero);
                if ADD {
                    undiff_row_strided(row, &mut scratch, $from, $to, $add);
                } else {
                    diff_row_strided(row, &mut scratch, $from, $to, $sub);
                }
            }
        }};
    }

    match (bytes_per_sample, byte_order) {
        (1, _) => run!(
            0_u8,
            u8::from_le_bytes,
            u8::to_le_bytes,
            u8::wrapping_add,
            u8::wrapping_sub
        ),
        (2, ByteOrder::Little) => run!(
            0_u16,
            u16::from_le_bytes,
            u16::to_le_bytes,
            u16::wrapping_add,
            u16::wrapping_sub
        ),
        (2, ByteOrder::Big) => run!(
            0_u16,
            u16::from_be_bytes,
            u16::to_be_bytes,
            u16::wrapping_add,
            u16::wrapping_sub
        ),
        (4, ByteOrder::Little) => run!(
            0_u32,
            u32::from_le_bytes,
            u32::to_le_bytes,
            u32::wrapping_add,
            u32::wrapping_sub
        ),
        (4, ByteOrder::Big) => run!(
            0_u32,
            u32::from_be_bytes,
            u32::to_be_bytes,
            u32::wrapping_add,
            u32::wrapping_sub
        ),
        _ => unreachable!("the sample width is validated by the caller"),
    }
}

#[inline(always)]
fn undiff_row_strided<T, const N: usize>(
    row: &mut [u8],
    acc: &mut [T],
    from: impl Fn([u8; N]) -> T,
    to: impl Fn(T) -> [u8; N],
    add: impl Fn(T, T) -> T,
) where
    T: Copy,
{
    let stride = acc.len();
    for (index, chunk) in row.as_chunks_mut::<N>().0.iter_mut().enumerate() {
        let channel = index % stride;
        acc[channel] = add(acc[channel], from(*chunk));
        chunk.copy_from_slice(&to(acc[channel]));
    }
}

#[inline(always)]
fn diff_row_strided<T, const N: usize>(
    row: &mut [u8],
    previous: &mut [T],
    from: impl Fn([u8; N]) -> T,
    to: impl Fn(T) -> [u8; N],
    sub: impl Fn(T, T) -> T,
) where
    T: Copy,
{
    let stride = previous.len();
    for (index, chunk) in row.as_chunks_mut::<N>().0.iter_mut().enumerate() {
        let channel = index % stride;
        let current = from(*chunk);
        chunk.copy_from_slice(&to(sub(current, previous[channel])));
        previous[channel] = current;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Chunk, DecodeCompression, DecodeRequest, EncodeCompression, EncodeRequest, ICodecDecode,
        ICodecEncode, SampleBuffer,
    };

    #[test]
    fn strided_horizontal_integer_round_trips_across_channels_and_bit_depths() {
        for samples_per_pixel in [2_usize, 3, 4, 5] {
            let pixel_width = 7;
            let height = 3;
            let width = pixel_width * samples_per_pixel;
            let predictor = Predictor::HorizontalIntegerStrided { samples_per_pixel };
            for bits in [8_u16, 16, 32] {
                let bytes_per_sample = usize::from(bits / 8);
                for byte_order in [ByteOrder::Little, ByteOrder::Big] {
                    let original = (0..width * height * bytes_per_sample)
                        .map(|index| ((index * 37 + 13) & 0xff) as u8)
                        .collect::<Vec<_>>();
                    let mut encoded = original.clone();
                    apply(
                        &mut encoded,
                        predictor,
                        width,
                        height,
                        bits,
                        SampleFormat::Integer,
                        byte_order,
                    )
                    .unwrap();
                    reverse(
                        &mut encoded,
                        predictor,
                        width,
                        height,
                        bits,
                        SampleFormat::Integer,
                        byte_order,
                    )
                    .unwrap();
                    assert_eq!(
                        encoded, original,
                        "spp={samples_per_pixel} bits={bits} {byte_order:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn floating_point_predictor_supports_rgb_and_multiplane_strides() {
        for byte_stride in [3_usize, 5] {
            let width = 6 * byte_stride;
            let height = 2;
            let predictor = Predictor::FloatingPoint { byte_stride };
            for bits in [16_u16, 24, 32, 64] {
                let bytes_per_sample = usize::from(bits / 8);
                for byte_order in [ByteOrder::Little, ByteOrder::Big] {
                    let original = (0..width * height * bytes_per_sample)
                        .map(|index| ((index * 53 + 7) & 0xff) as u8)
                        .collect::<Vec<_>>();
                    let mut encoded = original.clone();
                    apply(
                        &mut encoded,
                        predictor,
                        width,
                        height,
                        bits,
                        SampleFormat::Float,
                        byte_order,
                    )
                    .unwrap();
                    reverse(
                        &mut encoded,
                        predictor,
                        width,
                        height,
                        bits,
                        SampleFormat::Float,
                        byte_order,
                    )
                    .unwrap();
                    assert_eq!(
                        encoded, original,
                        "stride={byte_stride} bits={bits} {byte_order:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn partial_final_strip_round_trips_with_predictors() {
        let width = 9_usize;
        let height = 5_usize;
        let rows_per_strip = 2_usize;
        let u16_image = SampleBuffer::from_u16(
            width as u32,
            height as u32,
            (0..width * height)
                .map(|index| ((index * 197 + 17) & 0xffff) as u16)
                .collect(),
        )
        .unwrap();
        let f32_image = SampleBuffer::from_f32(
            width as u32,
            height as u32,
            (0..width * height)
                .map(|index| (index as f32).mul_add(0.25, -2.5))
                .collect(),
        )
        .unwrap();

        let compressions = [
            (
                EncodeCompression::Deflate,
                DecodeCompression::Deflate,
                "deflate",
            ),
            (EncodeCompression::Lzw, DecodeCompression::Lzw, "lzw"),
            (
                EncodeCompression::PackBits,
                DecodeCompression::PackBits,
                "packbits",
            ),
            (
                EncodeCompression::Zstd { level: 1 },
                DecodeCompression::Zstd,
                "zstd",
            ),
        ];

        for (encode_comp, decode_comp, label) in compressions {
            for (image, predictor, sample_format, bits) in [
                (
                    &u16_image,
                    Predictor::HorizontalIntegerStrided {
                        samples_per_pixel: 3,
                    },
                    SampleFormat::Integer,
                    16_u16,
                ),
                (
                    &f32_image,
                    Predictor::FloatingPoint { byte_stride: 3 },
                    SampleFormat::Float,
                    32_u16,
                ),
            ] {
                let encoded = encode_comp
                    .encode(&EncodeRequest {
                        image,
                        chunk_width: width,
                        chunk_height: rows_per_strip,
                        byte_order: ByteOrder::Little,
                        predictor,
                    })
                    .unwrap();
                assert_eq!(encoded.chunks.len(), 3, "{label}");
                let mut source = Vec::new();
                let mut chunks = Vec::new();
                for bytes in encoded.chunks {
                    let offset = source.len();
                    source.extend_from_slice(&bytes);
                    chunks.push(Chunk {
                        offset,
                        byte_count: bytes.len(),
                    });
                }
                let decoded = decode_comp
                    .decode(&DecodeRequest {
                        source: &source,
                        width,
                        height,
                        chunk_width: width,
                        chunk_height: rows_per_strip,
                        chunks: &chunks,
                        bits_per_sample: bits,
                        sample_format,
                        byte_order: ByteOrder::Little,
                        predictor,
                    })
                    .unwrap();
                assert_eq!(&decoded, image, "{label} {predictor:?}");
            }
        }
    }
}
