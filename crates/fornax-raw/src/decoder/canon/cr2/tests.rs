use fornax_tiff::constants::TiffTag;
use image::math::Rect;
use tempfile::NamedTempFile;

use super::*;
use crate::decoder::Decoder;
use crate::dng::dng_decoder::DngImage;
use crate::dng::writer::DngWriter;
use crate::metadata::MetadataSource;
use crate::postprocessor::PostProcessor;
use crate::preprocessor::Preprocessor;
use crate::protocol::{IDecoder, IPostProcessor, IPreprocessor};
use crate::{BayerPattern, RawFormat, RawMosaic};

/// Test-only lossless JPEG (SOF3, predictor 1, precision 8..=16) encoder.
pub(super) fn encode_ljpeg_p1(
    samples: &[u16],
    frame_width: u16,
    frame_height: u16,
    components: u8,
    precision: u8,
) -> Vec<u8> {
    assert_eq!(
        samples.len(),
        usize::from(frame_width) * usize::from(frame_height) * usize::from(components)
    );
    let mut out = Vec::new();
    // SOI
    out.extend_from_slice(&[0xff, 0xd8]);
    // SOF3
    let sof_len = 8 + u16::from(components) * 3;
    out.extend_from_slice(&[0xff, 0xc3]);
    out.extend_from_slice(&sof_len.to_be_bytes());
    out.push(precision);
    out.extend_from_slice(&frame_height.to_be_bytes());
    out.extend_from_slice(&frame_width.to_be_bytes());
    out.push(components);
    for id in 1..=components {
        out.push(id);
        out.push(0x11);
        out.push(0);
    }
    // DHT: single table 0 covering symbols 0..=16 (5-bit fixed codes for
    // 0..=15, 6-bit for 16)
    let mut counts = [0_u8; 16];
    counts[4] = 16; // 16 codes of length 5? Wait: 5 bits has 32 slots; 15 of len 5 + 2 of len 6 = 17 symbols.
    counts[4] = 15;
    counts[5] = 2;
    let symbols: [u8; 17] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let dht_len = 2 + 1 + 16 + symbols.len();
    out.extend_from_slice(&[0xff, 0xc4]);
    out.extend_from_slice(&(dht_len as u16).to_be_bytes());
    out.push(0x00);
    out.extend_from_slice(&counts);
    out.extend_from_slice(&symbols);

    // SOS
    let sos_len = 6 + u16::from(components) * 2;
    out.extend_from_slice(&[0xff, 0xda]);
    out.extend_from_slice(&sos_len.to_be_bytes());
    out.push(components);
    for id in 1..=components {
        out.push(id);
        out.push(0x00);
    }
    out.push(1); // predictor 1
    out.push(0);
    out.push(0); // point transform 0

    // Entropy stream
    let mut bit_buf = 0_u64;
    let mut bit_count = 0_u8;
    let push_bits = |buf: &mut u64, count: &mut u8, bits: u32, len: u8, dst: &mut Vec<u8>| {
        *buf = (*buf << len) | u64::from(bits);
        *count += len;
        while *count >= 8 {
            *count -= 8;
            let byte = ((*buf >> *count) & 0xff) as u8;
            dst.push(byte);
            if byte == 0xff {
                dst.push(0x00);
            }
        }
    };

    let mask = (1_i32 << precision) - 1;
    let initial = 1_i32 << (precision - 1);
    let comp_usize = usize::from(components);
    let row_stride = usize::from(frame_width) * comp_usize;

    for row in 0..usize::from(frame_height) {
        for col in 0..usize::from(frame_width) {
            for c in 0..comp_usize {
                let pred = if col == 0 {
                    if row == 0 {
                        initial
                    } else {
                        i32::from(samples[(row - 1) * row_stride + c])
                    }
                } else {
                    i32::from(samples[row * row_stride + (col - 1) * comp_usize + c])
                };
                let val = i32::from(samples[row * row_stride + col * comp_usize + c]) & mask;
                let diff = val - pred;
                let (sym, extra_bits, extra_len) = if diff == 0 {
                    (0_u8, 0_u32, 0_u8)
                } else if diff == -32_768 {
                    (16_u8, 0_u32, 0_u8)
                } else {
                    let abs = diff.unsigned_abs();
                    let s = (32 - abs.leading_zeros()) as u8;
                    let bits = if diff > 0 {
                        diff as u32
                    } else {
                        (diff + (1_i32 << s) - 1) as u32
                    };
                    (s, bits, s)
                };
                if sym < 15 {
                    push_bits(&mut bit_buf, &mut bit_count, u32::from(sym), 5, &mut out);
                } else {
                    // codes 0..14 are 0b00000..0b01110 (5 bits); 15 -> 0b011110
                    // (6 bits), 16 -> 0b011111 (6 bits)
                    let code = if sym == 15 { 0b011110 } else { 0b011111 };
                    push_bits(&mut bit_buf, &mut bit_count, code, 6, &mut out);
                }
                if extra_len > 0 {
                    push_bits(
                        &mut bit_buf,
                        &mut bit_count,
                        extra_bits,
                        extra_len,
                        &mut out,
                    );
                }
            }
        }
    }
    if bit_count > 0 {
        let pad = 8 - bit_count;
        push_bits(
            &mut bit_buf,
            &mut bit_count,
            (1_u32 << pad) - 1,
            pad,
            &mut out,
        );
    }
    // EOI
    out.extend_from_slice(&[0xff, 0xd9]);
    out
}

#[derive(Clone)]
struct IfdEntry {
    tag: u16,
    field_type: u16,
    count: u32,
    data: Vec<u8>,
}

impl IfdEntry {
    fn short(tag: u16, vals: &[u16]) -> Self {
        let data = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        Self {
            tag,
            field_type: 3,
            count: vals.len() as u32,
            data,
        }
    }

    fn long(tag: u16, vals: &[u32]) -> Self {
        let data = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        Self {
            tag,
            field_type: 4,
            count: vals.len() as u32,
            data,
        }
    }

    fn ascii(tag: u16, s: &str) -> Self {
        let mut data = s.as_bytes().to_vec();
        data.push(0);
        Self {
            tag,
            field_type: 2,
            count: data.len() as u32,
            data,
        }
    }

    fn undefined(tag: u16, bytes: &[u8]) -> Self {
        Self {
            tag,
            field_type: 7,
            count: bytes.len() as u32,
            data: bytes.to_vec(),
        }
    }
}

fn write_ifd(buf: &mut Vec<u8>, mut entries: Vec<IfdEntry>) -> usize {
    entries.sort_by_key(|e| e.tag);
    let ifd_start = buf.len();
    let count = entries.len() as u16;
    buf.extend_from_slice(&count.to_le_bytes());
    let entries_start = buf.len();
    buf.resize(entries_start + entries.len() * 12 + 4, 0);

    for (i, entry) in entries.into_iter().enumerate() {
        let pos = entries_start + i * 12;
        buf[pos..pos + 2].copy_from_slice(&entry.tag.to_le_bytes());
        buf[pos + 2..pos + 4].copy_from_slice(&entry.field_type.to_le_bytes());
        buf[pos + 4..pos + 8].copy_from_slice(&entry.count.to_le_bytes());
        if entry.data.len() <= 4 {
            buf[pos + 8..pos + 8 + entry.data.len()].copy_from_slice(&entry.data);
        } else {
            let data_off = buf.len() as u32;
            buf.extend_from_slice(&entry.data);
            buf[pos + 8..pos + 12].copy_from_slice(&data_off.to_le_bytes());
        }
    }
    ifd_start
}

fn build_synthetic_cr2(
    model: &str,
    ljpeg_bytes: &[u8],
    slices: Option<[u16; 3]>,
    sensor_info: Option<[u16; 9]>,
    color_data: Option<IfdEntry>,
    extra_maker_entries: Vec<IfdEntry>,
) -> Vec<u8> {
    let mut buf = vec![0_u8; 16];
    buf[0..2].copy_from_slice(b"II");
    buf[2..4].copy_from_slice(&42_u16.to_le_bytes());
    buf[4..8].copy_from_slice(&16_u32.to_le_bytes()); // IFD0 offset
    buf[8..10].copy_from_slice(b"CR");
    buf[10] = 2;
    buf[11] = 0;

    // Reserve IFD0 at offset 16 (we'll patch ExifIFDPointer and raw_ifd_offset
    // later)
    let mut mn_entries = extra_maker_entries;
    if let Some(si) = sensor_info {
        mn_entries.push(IfdEntry::short(0x00e0, &si));
    }
    if let Some(cd) = color_data {
        mn_entries.push(cd);
    }

    // Write MakerNote first? Let's write IFD0 placeholder, then MakerNote, then
    // Exif, then raw strip, then IFD3.
    let ifd0_entries = vec![
        IfdEntry::ascii(u16::from(TiffTag::Make), "Canon"),
        IfdEntry::ascii(u16::from(TiffTag::Model), model),
        IfdEntry::long(u16::from(TiffTag::ExifIfdPointer), &[0]), // placeholder
    ];
    let ifd0_off = write_ifd(&mut buf, ifd0_entries);
    assert_eq!(ifd0_off, 16);

    let mn_off = write_ifd(&mut buf, mn_entries) as u32;
    let exif_entries = vec![IfdEntry::undefined(
        u16::from(TiffTag::MakerNote),
        &mn_off.to_le_bytes(), /* Wait: count=4 would be inline; make count > 4 by using 8 dummy
                                * bytes? No, MakerNote in TIFF is UNDEFINED with count = byte
                                * len, offset = mn_off! */
    )];
    let _ = exif_entries;

    // Build Exif IFD with MakerNote entry having count = 64 (so value is
    // out-of-line at mn_off)
    let mut exif_entry = IfdEntry::undefined(u16::from(TiffTag::MakerNote), &[0; 8]);
    exif_entry.count = 64;
    let exif_off = buf.len() as u32;
    let exif_start = buf.len();
    buf.extend_from_slice(&1_u16.to_le_bytes());
    buf.extend_from_slice(&exif_entry.tag.to_le_bytes());
    buf.extend_from_slice(&exif_entry.field_type.to_le_bytes());
    buf.extend_from_slice(&exif_entry.count.to_le_bytes());
    buf.extend_from_slice(&mn_off.to_le_bytes());
    buf.extend_from_slice(&0_u32.to_le_bytes());
    let _ = exif_start;

    // Patch IFD0's ExifIfdPointer
    // IFD0 has 3 entries sorted: Make(271), Model(272), ExifIfdPointer(34665)
    // -> index 2
    let exif_ptr_pos = 16 + 2 + 2 * 12 + 8;
    buf[exif_ptr_pos..exif_ptr_pos + 4].copy_from_slice(&exif_off.to_le_bytes());

    let strip_off = buf.len() as u32;
    buf.extend_from_slice(ljpeg_bytes);
    let strip_len = ljpeg_bytes.len() as u32;

    let mut raw_entries = vec![
        IfdEntry::short(u16::from(TiffTag::Compression), &[6]),
        IfdEntry::long(u16::from(TiffTag::StripOffsets), &[strip_off]),
        IfdEntry::long(u16::from(TiffTag::StripByteCounts), &[strip_len]),
        IfdEntry::short(0xc5d8, &[1]),
    ];
    if let Some(s) = slices {
        raw_entries.push(IfdEntry::short(0xc640, &s));
    }
    let ifd3_off = write_ifd(&mut buf, raw_entries) as u32;
    buf[12..16].copy_from_slice(&ifd3_off.to_le_bytes());
    buf
}

fn make_colordata_v10(wb: [u16; 4], black: [u16; 4], white: u16) -> IfdEntry {
    let mut words = vec![0_u16; 1275];
    words[0] = 10;
    words[0x3f..0x43].copy_from_slice(&wb);
    words[0x1df..0x1e3].copy_from_slice(&black);
    words[0x1e4] = white;
    IfdEntry::short(0x4001, &words)
}

#[test]
fn unsliced_cr2_roundtrips_through_pipeline_and_dng_writer() {
    let width = 8_u16;
    let height = 6_u16;
    let samples: Vec<u16> = (0..usize::from(width) * usize::from(height))
        .map(|i| 512 + (i as u16) * 50)
        .collect();
    let ljpeg = encode_ljpeg_p1(&samples, width, height, 1, 14);
    let cr2_bytes = build_synthetic_cr2(
        "Canon EOS 6D",
        &ljpeg,
        None,
        Some([0, 8, 6, 0, 0, 0, 0, 7, 5]),
        Some(make_colordata_v10(
            [2048, 1024, 1024, 1536],
            [512; 4],
            15_000,
        )),
        Vec::new(),
    );

    let decoded = Cr2Image::parse(&cr2_bytes).unwrap();
    let mosaic = decoded.raw_mosaic().unwrap();
    assert_eq!(mosaic.dimensions(), (8, 6));
    let RawMosaic::U16(ref img) = mosaic else {
        panic!("expected U16 mosaic");
    };
    assert_eq!(img.as_raw(), &samples);

    let meta = decoded.process_metadata().unwrap();
    assert_eq!(meta.bayer_pattern, BayerPattern::RGGB);
    assert_eq!(meta.levels.white, 15_000.0);
    assert_eq!(
        meta.wb_source,
        MetadataSource::Tag {
            tag: 0x4001,
            version: Some(10)
        }
    );
    assert_eq!(
        meta.black_source,
        MetadataSource::Tag {
            tag: 0x4001,
            version: Some(10)
        }
    );

    let cropped = decoded.cropped_mosaic::<f32>().unwrap();
    let normalized = Preprocessor.process(cropped, &meta.levels).unwrap();
    let rgb = PostProcessor::default()
        .process(normalized.into_image(), &meta)
        .unwrap();
    assert_eq!(rgb.dimensions(), (8, 6));

    // DngWriter roundtrip
    let tmp = NamedTempFile::new().unwrap();
    DngWriter::default()
        .write(tmp.path(), mosaic, &decoded.dng_metadata().unwrap())
        .unwrap();
    let dng = DngImage::parse(&std::fs::read(tmp.path()).unwrap()).unwrap();
    let RawMosaic::U16(dng_img) = dng.raw_mosaic().unwrap() else {
        panic!("expected U16 DNG mosaic");
    };
    assert_eq!(dng_img.as_raw(), &samples);
}

#[test]
fn sliced_two_component_cr2_decodes_and_dispatches_via_decoder() {
    let width = 14_usize;
    let height = 6_usize;
    let expected: Vec<u16> = (0..width * height)
        .map(|i| 400 + ((i * 73) % 8000) as u16)
        .collect();
    // Slices: [2, 4, 6] -> 4 + 4 + 6 = 14
    let mut sliced = Vec::with_capacity(expected.len());
    for (x0, sw) in [(0, 4), (4, 4), (8, 6)] {
        for r in 0..height {
            sliced.extend_from_slice(&expected[r * width + x0..r * width + x0 + sw]);
        }
    }
    let ljpeg = encode_ljpeg_p1(&sliced, 7, 6, 2, 14);
    let cr2_bytes = build_synthetic_cr2(
        "Canon EOS 5D Mark III",
        &ljpeg,
        Some([2, 4, 6]),
        None,
        Some(make_colordata_v10(
            [2000, 1024, 1024, 1600],
            [512; 4],
            15_500,
        )),
        Vec::new(),
    );

    assert_eq!("CR2".parse(), Ok(RawFormat::Cr2));
    assert_eq!("cr2".parse(), Ok(RawFormat::Cr2));

    let tmp = tempfile::Builder::new().suffix(".CR2").tempfile().unwrap();
    std::fs::write(tmp.path(), &cr2_bytes).unwrap();
    let dec = Decoder::decode(tmp.path()).unwrap();
    assert!(matches!(dec, Decoder::Cr2(_)));
    assert_eq!(
        dec.encoding_metadata().compression_name,
        "canon-cr2-sliced-ljpeg"
    );
    let RawMosaic::U16(dec_img) = dec.raw_mosaic().unwrap() else {
        panic!("expected U16 mosaic");
    };
    assert_eq!(dec_img.as_raw(), &expected);
    assert!(!dec.dng_metadata().unwrap().is_empty());
}

#[test]
fn double_line_four_component_cr2_matches_rawler_ljpeg() {
    // 5D Mark IV / 5DS geometry: SOF3 frame 4x4 with 4 components ->
    // ljpeg_width=16, ljpeg_height=4. Slices [1, 4, 4] -> raw_width=8,
    // raw_height=8.
    let width = 8_usize;
    let height = 8_usize;
    let expected: Vec<u16> = (0..width * height)
        .map(|i| 2000 + ((i * 197) % 10_000) as u16)
        .collect();
    let mut sliced = Vec::with_capacity(expected.len());
    for x0 in [0_usize, 4] {
        for r in 0..height {
            sliced.extend_from_slice(&expected[r * width + x0..r * width + x0 + 4]);
        }
    }
    let ljpeg = encode_ljpeg_p1(&sliced, 4, 4, 4, 14);

    // Cross-check our LJPEG stream against Rawler's LjpegDecompressor
    let rawler_dec = rawler::decompressors::ljpeg::LjpegDecompressor::new(&ljpeg).unwrap();
    let mut rawler_out = vec![0_u16; 16 * 4];
    rawler_dec
        .decode(&mut rawler_out, 0, 16, 16, 4, false)
        .unwrap();
    assert_eq!(rawler_out, sliced);

    let cr2_bytes = build_synthetic_cr2(
        "Canon EOS 5D Mark IV",
        &ljpeg,
        Some([1, 4, 4]),
        None,
        Some(make_colordata_v10(
            [2000, 1024, 1024, 1500],
            [512; 4],
            15_000,
        )),
        Vec::new(),
    );
    let parsed = Cr2Image::parse(&cr2_bytes).unwrap();
    let mosaic = parsed.raw_mosaic().unwrap();
    assert_eq!(mosaic.dimensions(), (8, 8));
    let RawMosaic::U16(img) = mosaic else {
        panic!("expected U16 mosaic");
    };
    assert_eq!(img.as_raw(), &expected);
}

#[test]
fn sensor_info_inclusive_borders_shift_gbrg_bayer_pattern() {
    let samples = vec![1024_u16; 10 * 8];
    let ljpeg = encode_ljpeg_p1(&samples, 10, 8, 1, 14);

    // EOS 5D Mark II has full-frame GBRG; odd top border shifts it to RGGB.
    let odd_top = build_synthetic_cr2(
        "Canon EOS 5D Mark II",
        &ljpeg,
        None,
        Some([0, 10, 8, 0, 0, 2, 1, 7, 4]),
        Some(make_colordata_v10(
            [2000, 1024, 1024, 1500],
            [1024; 4],
            15_000,
        )),
        Vec::new(),
    );
    let meta_odd = Cr2Image::parse(&odd_top)
        .unwrap()
        .process_metadata()
        .unwrap();
    assert_eq!(
        meta_odd.active_area,
        Rect {
            x: 2,
            y: 1,
            width: 6,
            height: 4
        }
    );
    assert_eq!(meta_odd.bayer_pattern, BayerPattern::RGGB);

    let even_top = build_synthetic_cr2(
        "Canon EOS 5D Mark II",
        &ljpeg,
        None,
        Some([0, 10, 8, 0, 0, 2, 2, 7, 5]),
        Some(make_colordata_v10(
            [2000, 1024, 1024, 1500],
            [1024; 4],
            15_000,
        )),
        Vec::new(),
    );
    let meta_even = Cr2Image::parse(&even_top)
        .unwrap()
        .process_metadata()
        .unwrap();
    assert_eq!(meta_even.bayer_pattern, BayerPattern::GBRG);
}

#[test]
fn handles_legacy_colordata_undefined_bytes_powershot_wb_and_1000d_blacklevel() {
    let samples = vec![512_u16; 8 * 6];
    let ljpeg = encode_ljpeg_p1(&samples, 8, 6, 1, 12);

    // 1. Legacy 582-short ColorData (EOS 20D)
    let mut cd_582 = vec![0_u16; 582];
    cd_582[0x19..0x1d].copy_from_slice(&[2100, 1024, 1024, 1400]);
    let cr2_20d = build_synthetic_cr2(
        "Canon EOS 20D",
        &ljpeg,
        None,
        None,
        Some(IfdEntry::short(0x4001, &cd_582)),
        Vec::new(),
    );
    let meta_20d = Cr2Image::parse(&cr2_20d)
        .unwrap()
        .process_metadata()
        .unwrap();
    assert_eq!(meta_20d.levels.white, 4095.0);
    assert_eq!(meta_20d.levels.black.as_raw(), &[126.0]);
    assert_eq!(meta_20d.black_source, MetadataSource::Default);
    assert_eq!(
        meta_20d.wb_source,
        MetadataSource::Tag {
            tag: 0x4001,
            version: Some(0)
        }
    );

    // 2. UNDEFINED ColorData v-4 (EOS M5)
    let mut words_m5 = vec![0_u16; 0x056b];
    words_m5[0] = (-4_i16) as u16;
    words_m5[0x47..0x4b].copy_from_slice(&[2000, 1024, 1024, 1500]);
    words_m5[0x14d..0x151].fill(512);
    words_m5[0x056a] = 16_000;
    let bytes_m5: Vec<u8> = words_m5.into_iter().flat_map(u16::to_le_bytes).collect();
    let cr2_m5 = build_synthetic_cr2(
        "Canon EOS M5",
        &ljpeg,
        None,
        None,
        Some(IfdEntry::undefined(0x4001, &bytes_m5)),
        Vec::new(),
    );
    let meta_m5 = Cr2Image::parse(&cr2_m5)
        .unwrap()
        .process_metadata()
        .unwrap();
    assert_eq!(meta_m5.levels.white, 16_000.0);

    // 3. PowerShot 0x0029 WB fallback
    let cr2_ps = build_synthetic_cr2(
        "Canon PowerShot G15",
        &ljpeg,
        None,
        None,
        None,
        vec![IfdEntry::long(0x0029, &[0, 0, 1024, 2200, 1600])],
    );
    let meta_ps = Cr2Image::parse(&cr2_ps)
        .unwrap()
        .process_metadata()
        .unwrap();
    assert_eq!(meta_ps.bayer_pattern, BayerPattern::GBRG);
    assert_eq!(meta_ps.levels.white, 4000.0);
    assert_eq!(
        meta_ps.wb_source,
        MetadataSource::Tag {
            tag: 0x0029,
            version: None
        }
    );

    // 4. EOS 1000D invalid_black_level ignores corrupt ColorData black level
    let cr2_1000d = build_synthetic_cr2(
        "Canon EOS 1000D",
        &ljpeg,
        None,
        None,
        Some(make_colordata_v10(
            [2000, 1024, 1024, 1500],
            [9999; 4],
            4095,
        )),
        Vec::new(),
    );
    let meta_1000d = Cr2Image::parse(&cr2_1000d)
        .unwrap()
        .process_metadata()
        .unwrap();
    assert_eq!(meta_1000d.levels.black.as_raw(), &[256.0]);
    assert_eq!(meta_1000d.black_source, MetadataSource::Default);

    // 5. Unknown ColorData version returns Unsupported at process_metadata
    let cr2_unknown_cd = build_synthetic_cr2(
        "Canon EOS 6D",
        &ljpeg,
        None,
        None,
        Some(IfdEntry::short(0x4001, &[999, 0, 0, 0])),
        Vec::new(),
    );
    assert!(matches!(
        Cr2Image::parse(&cr2_unknown_cd).unwrap().process_metadata(),
        Err(DecodeError::Unsupported(_))
    ));
}

#[test]
fn rejects_sraw_mraw_crw_lossy_and_corrupt_inputs_without_panicking() {
    let samples = vec![512_u16; 8 * 4];
    let ljpeg = encode_ljpeg_p1(&samples, 8, 4, 1, 14);

    // 1. CameraSettings[46] = 1 (sRAW1)
    let mut cs = vec![0_u16; 50];
    cs[46] = 1;
    let sraw_cs = build_synthetic_cr2(
        "Canon EOS 5D Mark III",
        &ljpeg,
        None,
        None,
        None,
        vec![IfdEntry::short(0x0001, &cs)],
    );
    assert!(matches!(
        Cr2Image::parse(&sraw_cs),
        Err(DecodeError::Unsupported(_))
    ));

    // 2. Subsampled SOF3 (0x21)
    let subsampled_ljpeg = [
        0xff, 0xd8, 0xff, 0xc3, 0x00, 17, 14, 0x00, 0x04, 0x00, 0x08, 3, 1, 0x21, 0, 2, 0x11, 0, 3,
        0x11, 0, 0xff, 0xda, 0x00, 12, 3, 1, 0, 2, 0, 3, 0, 1, 0, 0,
    ];
    let sraw_sof3 = build_synthetic_cr2(
        "Canon EOS 7D",
        &subsampled_ljpeg,
        None,
        None,
        None,
        Vec::new(),
    );
    assert!(matches!(
        Cr2Image::parse(&sraw_sof3),
        Err(DecodeError::Unsupported(_))
    ));

    // 3. DRI restart interval
    let dri_ljpeg = [0xff, 0xd8, 0xff, 0xdd, 0x00, 0x04, 0x00, 0x10];
    let dri_cr2 = build_synthetic_cr2("Canon EOS 7D", &dri_ljpeg, None, None, None, Vec::new());
    assert!(matches!(
        Cr2Image::parse(&dri_cr2),
        Err(DecodeError::Unsupported(_))
    ));

    // 4. DQT lossy JPEG
    let dqt_ljpeg = [0xff, 0xd8, 0xff, 0xdb, 0x00, 0x04, 0x00, 0x00];
    let dqt_cr2 = build_synthetic_cr2("Canon EOS 7D", &dqt_ljpeg, None, None, None, Vec::new());
    assert!(matches!(
        Cr2Image::parse(&dqt_cr2),
        Err(DecodeError::Unsupported(_))
    ));

    // 5. Canon CIFF .CRW
    let crw = b"II\x1a\0\0\0HEAPCCDR\0\0";
    assert!(matches!(
        Cr2Image::parse(crw),
        Err(DecodeError::Unsupported(_))
    ));

    // 6. Non-CR2 TIFF or unsupported CR2 version
    let mut bad_ver = build_synthetic_cr2("Canon EOS 6D", &ljpeg, None, None, None, Vec::new());
    bad_ver[10] = 3;
    assert!(matches!(
        Cr2Image::parse(&bad_ver),
        Err(DecodeError::Unsupported(_))
    ));

    // 7. Truncation and single-byte bit flips never panic
    let valid = build_synthetic_cr2(
        "Canon EOS 6D",
        &ljpeg,
        None,
        Some([0, 8, 4, 0, 0, 0, 0, 7, 3]),
        Some(make_colordata_v10(
            [2000, 1024, 1024, 1500],
            [512; 4],
            15_000,
        )),
        Vec::new(),
    );
    for len in 0..valid.len() {
        let _ = Cr2Image::parse(&valid[..len]);
    }
    for i in 0..valid.len() {
        let mut mutated = valid.clone();
        mutated[i] ^= 0x80;
        let res = std::panic::catch_unwind(|| {
            if let Ok(img) = Cr2Image::parse(&mutated) {
                let _ = img.raw_mosaic();
                let _ = img.process_metadata();
            }
        });
        assert!(res.is_ok(), "CR2 parser panicked after flipping byte {i}");
    }
}
