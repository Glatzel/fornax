use fornax_codec::{DecodeRequest, ICodecDecode, Predictor, SampleBuffer, SampleFormat};
use fornax_core::MonoImage;
use rayon::prelude::*;

use crate::decoder::canon::cr2::container::Cr2Slices;
use crate::decoder::canon::error::{CodecError, invalid};

#[derive(Clone, Copy, Debug)]
pub struct CanonCr2Codec {
    pub slices: Option<Cr2Slices>,
    pub ljpeg_width: usize,
    pub ljpeg_height: usize,
}

impl ICodecDecode for CanonCr2Codec {
    fn decode(&self, request: &DecodeRequest<'_>) -> Result<SampleBuffer, CodecError> {
        if request.sample_format != SampleFormat::Integer
            || !(2..=16).contains(&request.bits_per_sample)
        {
            return Err(invalid("Canon CR2 requires 2-16-bit integer samples"));
        }
        if request.predictor != Predictor::None {
            return Err(invalid(
                "Canon CR2 prediction is encoded in the lossless JPEG stream",
            ));
        }
        if request.chunks.len() != 1 {
            return Err(invalid("Canon CR2 requires exactly one raw strip"));
        }
        if request.width == 0
            || request.height == 0
            || request.chunk_width != request.width
            || request.chunk_height != request.height
        {
            return Err(invalid("Canon CR2 decode geometry is invalid"));
        }
        let chunk = request.chunks[0];
        let end = chunk
            .offset
            .checked_add(chunk.byte_count)
            .ok_or_else(|| invalid("Canon CR2 strip range overflow"))?;
        let encoded = request
            .source
            .get(chunk.offset..end)
            .ok_or_else(|| invalid("Canon CR2 strip data is truncated"))?;
        let precision = u8::try_from(request.bits_per_sample)
            .map_err(|_| invalid("Canon CR2 bit depth exceeds u8"))?;

        let decoded =
            fornax_codec::ljpeg::decode_interleaved(encoded, precision).map_err(map_ljpeg_error)?;
        if decoded.width != self.ljpeg_width || decoded.height != self.ljpeg_height {
            return Err(invalid(format!(
                "Canon CR2 LJPEG decoded {}x{}, expected {}x{}",
                decoded.width, decoded.height, self.ljpeg_width, self.ljpeg_height
            )));
        }
        let sample_count = request
            .width
            .checked_mul(request.height)
            .ok_or_else(|| invalid("Canon CR2 mosaic sample count overflow"))?;
        if decoded.samples.len() != sample_count {
            return Err(invalid(format!(
                "Canon CR2 LJPEG sample count {} disagrees with {}x{}",
                decoded.samples.len(),
                request.width,
                request.height
            )));
        }

        let samples = match self.slices {
            None => decoded.samples,
            Some(slices) => unslice(&decoded.samples, request.width, request.height, slices)?,
        };

        let width =
            u32::try_from(request.width).map_err(|_| invalid("Canon CR2 width exceeds u32"))?;
        let height =
            u32::try_from(request.height).map_err(|_| invalid("Canon CR2 height exceeds u32"))?;
        MonoImage::from_raw(width, height, samples)
            .map(SampleBuffer::U16)
            .ok_or_else(|| invalid("Canon CR2 decoded dimensions are invalid"))
    }
}

fn unslice(
    src: &[u16],
    width: usize,
    height: usize,
    slices: Cr2Slices,
) -> Result<Vec<u16>, CodecError> {
    let total_slice_width = slices
        .count
        .checked_mul(slices.regular_width)
        .and_then(|value| value.checked_add(slices.last_width))
        .ok_or_else(|| invalid("Canon CR2 slice width overflow"))?;
    if total_slice_width != width {
        return Err(invalid(format!(
            "Canon CR2 slice widths sum to {total_slice_width}, expected {width}"
        )));
    }

    let mut plan = Vec::with_capacity(slices.count + 1);
    let mut src_base = 0_usize;
    let mut dst_x = 0_usize;
    for index in 0..=slices.count {
        let slice_w = if index < slices.count {
            slices.regular_width
        } else {
            slices.last_width
        };
        let slice_samples = slice_w
            .checked_mul(height)
            .ok_or_else(|| invalid("Canon CR2 slice sample count overflow"))?;
        let src_end = src_base
            .checked_add(slice_samples)
            .ok_or_else(|| invalid("Canon CR2 slice offset overflow"))?;
        if src_end > src.len() {
            return Err(invalid("Canon CR2 slice data exceeds decoded stream"));
        }
        plan.push((src_base, dst_x, slice_w));
        src_base = src_end;
        dst_x += slice_w;
    }

    let mut output = vec![0_u16; width * height];
    if output.len() < 65_536 {
        for (row, row_out) in output.chunks_exact_mut(width).enumerate() {
            copy_row_slices(src, row, row_out, &plan);
        }
    } else {
        output
            .par_chunks_exact_mut(width)
            .enumerate()
            .for_each(|(row, row_out)| {
                copy_row_slices(src, row, row_out, &plan);
            });
    }
    Ok(output)
}

#[inline(always)]
fn copy_row_slices(src: &[u16], row: usize, row_out: &mut [u16], plan: &[(usize, usize, usize)]) {
    for &(src_base, dst_x, slice_w) in plan {
        let start = src_base + row * slice_w;
        row_out[dst_x..dst_x + slice_w].copy_from_slice(&src[start..start + slice_w]);
    }
}

fn map_ljpeg_error(detail: String) -> CodecError {
    if detail.contains("restart intervals are unsupported") || detail.contains("sampling") {
        CodecError::Unsupported(detail.into())
    } else {
        CodecError::InvalidInput(detail.into())
    }
}
