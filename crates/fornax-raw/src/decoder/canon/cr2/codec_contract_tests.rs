use fornax_codec::{
    ByteOrder, Chunk, CodecError, DecodeRequest, ICodecDecode, Predictor, SampleBuffer,
    SampleFormat,
};

use crate::decoder::canon::cr2::codec::CanonCr2Codec;
use crate::decoder::canon::cr2::container::Cr2Slices;
use crate::decoder::canon::cr2::tests::encode_ljpeg_p1;

fn decode_with_codec(
    encoded: &[u8],
    width: usize,
    height: usize,
    ljpeg_width: usize,
    ljpeg_height: usize,
    slices: Option<Cr2Slices>,
    bits: u16,
) -> Result<Vec<u16>, CodecError> {
    let chunks = [Chunk {
        offset: 0,
        byte_count: encoded.len(),
    }];
    let request = DecodeRequest {
        source: encoded,
        width,
        height,
        chunk_width: width,
        chunk_height: height,
        chunks: &chunks,
        bits_per_sample: bits,
        sample_format: SampleFormat::Integer,
        byte_order: ByteOrder::Big,
        predictor: Predictor::None,
    };
    let codec = CanonCr2Codec {
        slices,
        ljpeg_width,
        ljpeg_height,
    };
    let SampleBuffer::U16(image) = codec.decode(&request)? else {
        panic!("CanonCr2Codec must return u16 samples");
    };
    Ok(image.into_raw())
}

#[test]
fn decodes_unsliced_one_component_stream() {
    let samples: Vec<u16> = (0..12 * 8)
        .map(|i| ((i * 193 + 500) & 0x3fff) as u16)
        .collect();
    let encoded = encode_ljpeg_p1(&samples, 12, 8, 1, 14);
    let out = decode_with_codec(&encoded, 12, 8, 12, 8, None, 14).unwrap();
    assert_eq!(out, samples);
}

#[test]
fn decodes_sliced_and_double_line_streams_with_parallel_parity() {
    // 8x8 mosaic packed as 4x4 with 4 components (ljpeg_width = 16,
    // ljpeg_height = 4) and slices [1, 4, 4] -> width = 8, height = 8.
    let width = 8_usize;
    let height = 8_usize;
    let slices = Cr2Slices {
        count: 1,
        regular_width: 4,
        last_width: 4,
    };
    let expected: Vec<u16> = (0..width * height)
        .map(|i| ((i * 257 + 100) & 0x3fff) as u16)
        .collect();

    let mut sliced_stream = Vec::with_capacity(expected.len());
    for slice_idx in 0..=slices.count {
        let slice_w = if slice_idx < slices.count {
            slices.regular_width
        } else {
            slices.last_width
        };
        let x0 = slice_idx * slices.regular_width;
        for row in 0..height {
            sliced_stream
                .extend_from_slice(&expected[row * width + x0..row * width + x0 + slice_w]);
        }
    }

    let encoded = encode_ljpeg_p1(&sliced_stream, 4, 4, 4, 14);
    let single = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap()
        .install(|| decode_with_codec(&encoded, width, height, 16, 4, Some(slices), 14).unwrap());
    let multi = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap()
        .install(|| decode_with_codec(&encoded, width, height, 16, 4, Some(slices), 14).unwrap());

    assert_eq!(single, expected);
    assert_eq!(multi, expected);
}

#[test]
fn rejects_invalid_slice_sum_chunk_count_and_sample_format() {
    let samples = vec![100_u16; 8 * 4];
    let encoded = encode_ljpeg_p1(&samples, 8, 4, 1, 14);

    let bad_slices = Cr2Slices {
        count: 1,
        regular_width: 3,
        last_width: 3,
    };
    assert!(matches!(
        decode_with_codec(&encoded, 8, 4, 8, 4, Some(bad_slices), 14),
        Err(CodecError::InvalidInput(_))
    ));

    let chunks = [
        Chunk {
            offset: 0,
            byte_count: encoded.len(),
        },
        Chunk {
            offset: 0,
            byte_count: encoded.len(),
        },
    ];
    let request = DecodeRequest {
        source: &encoded,
        width: 8,
        height: 4,
        chunk_width: 8,
        chunk_height: 4,
        chunks: &chunks,
        bits_per_sample: 14,
        sample_format: SampleFormat::Integer,
        byte_order: ByteOrder::Big,
        predictor: Predictor::None,
    };
    let codec = CanonCr2Codec {
        slices: None,
        ljpeg_width: 8,
        ljpeg_height: 4,
    };
    assert!(matches!(
        codec.decode(&request),
        Err(CodecError::InvalidInput(_))
    ));

    let float_req = DecodeRequest {
        chunks: &chunks[..1],
        sample_format: SampleFormat::Float,
        ..request
    };
    assert!(matches!(
        codec.decode(&float_req),
        Err(CodecError::InvalidInput(_))
    ));
}
