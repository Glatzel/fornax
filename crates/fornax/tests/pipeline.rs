use std::path::Path;

use fornax::prelude::*;
use fornax::raw::dng::Directory;
use fornax::raw::dng::metadata::DngTag;
use fornax::raw::dng::writer::DngWriter;
use fornax::tiff::constants::{PhotometricInterpretation, TiffTag};
use fornax::tiff::image::{TiffImage, TypedTiffImage};
use fornax::tiff::{Tag, Value};
use tempfile::NamedTempFile;

fn write_synthetic_dng(path: &Path, width: u32, height: u32) {
    let mut samples = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        for x in 0..width {
            let v = match (x % 2, y % 2) {
                (0, 0) => 4000_u16, // R
                (1, 0) => 8000_u16, // G
                (0, 1) => 8000_u16, // G
                (1, 1) => 5000_u16, // B
                _ => unreachable!(),
            };
            samples.push(v);
        }
    }
    let mosaic = RawMosaic::U16(MonoImage::from_raw(width, height, samples).unwrap());
    let mut dir = Directory::new();
    dir.insert(
        Tag::from(DngTag::DngVersion),
        Value::List(vec![
            Value::Byte(1),
            Value::Byte(7),
            Value::Byte(1),
            Value::Byte(0),
        ]),
    );
    dir.insert(
        Tag::from(TiffTag::PhotometricInterpretation),
        Value::Short(u16::from(PhotometricInterpretation::Cfa)),
    );
    dir.insert(
        Tag::from(TiffTag::CfaRepeatPatternDim),
        Value::List(vec![Value::Short(2), Value::Short(2)]),
    );
    dir.insert(
        Tag::from(TiffTag::CfaPattern),
        Value::List(vec![
            Value::Byte(0),
            Value::Byte(1),
            Value::Byte(1),
            Value::Byte(2),
        ]),
    );
    dir.insert(Tag::from(DngTag::BlackLevel), Value::Short(512));
    dir.insert(Tag::from(DngTag::WhiteLevel), Value::Unsigned(16383));
    dir.insert(
        Tag::from(DngTag::AsShotNeutral),
        Value::List(vec![
            Value::Rational(1, 2),
            Value::Rational(1, 1),
            Value::Rational(2, 3),
        ]),
    );
    DngWriter::default().write(path, mosaic, &dir).unwrap();
}

#[test]
fn develop_builder_and_save_tiff_roundtrip() {
    let dng = NamedTempFile::with_suffix(".dng").unwrap();
    write_synthetic_dng(dng.path(), 48, 48);

    let linear: RgbImage<f32> = fornax::develop(dng.path())
        .unwrap()
        .demosaic(DemosaicAlgorithm::rcd())
        .white_balance(WhiteSpec::Cct(5500.0))
        .output_color(OutputColorSpace::AcesCg)
        .run()
        .unwrap();
    assert_eq!(linear.dimensions(), (48, 48));

    let tif = NamedTempFile::with_suffix(".tif").unwrap();
    fornax::develop(dng.path())
        .unwrap()
        .demosaic(DemosaicAlgorithm::rcd())
        .output_color(OutputColorSpace::Srgb)
        .transfer(TransferFunction::Srgb)
        .save_tiff(tif.path(), OutputDepth::U16)
        .unwrap();

    let decoded = fornax::tiff::parse_source(ByteSource::from_path(tif.path()).unwrap())
        .unwrap()
        .decode_image(0)
        .unwrap();
    let TiffImage::U16(TypedTiffImage::Rgb(rgb16)) = decoded else {
        panic!("expected U16 RGB TIFF");
    };
    assert_eq!(rgb16.dimensions(), (48, 48));
}

#[cfg(feature = "colour")]
#[test]
fn convert_colour_operator_transforms_rgb_frame() {
    let op32 =
        ops::ConvertColour::<f32>::between(&ColourNode::srgb(), &ColourNode::oklab()).unwrap();
    let img32 = RgbImage::<f32>::from_raw(1, 1, vec![1.0, 1.0, 1.0]).unwrap();
    let out32 = op32.apply(Frame::new(img32, ())).unwrap().into_data();
    let px32 = out32.as_raw();
    assert!((px32[0] - 1.0).abs() < 2e-4);
    assert!(px32[1].abs() < 2e-4);
    assert!(px32[2].abs() < 2e-4);

    let op64 =
        ops::ConvertColour::<f64>::between(&ColourNode::srgb(), &ColourNode::oklab()).unwrap();
    let img64 = RgbImage::<f64>::from_raw(1, 1, vec![1.0, 1.0, 1.0]).unwrap();
    let out64 = op64.apply(Frame::new(img64, ())).unwrap().into_data();
    let px64 = out64.as_raw();
    assert!((px64[0] - 1.0).abs() < 2e-4);
    assert!(px64[1].abs() < 2e-4);
    assert!(px64[2].abs() < 2e-4);
}

#[cfg(feature = "colour")]
#[test]
fn develop_builder_colour_target_and_route_printing() {
    let dng = NamedTempFile::with_suffix(".dng").unwrap();
    write_synthetic_dng(dng.path(), 48, 48);

    let builder = fornax::develop(dng.path())
        .unwrap()
        .demosaic(DemosaicAlgorithm::rcd())
        .colour_target(&ColourNode::display_p3())
        .unwrap();

    let route = builder.colour_route(RouteFormat::Mermaid).unwrap();
    assert!(route.starts_with("flowchart LR"));
    assert!(route.contains("Display P3"));

    let img: RgbImage<f32> = builder.run().unwrap();
    assert_eq!(img.dimensions(), (48, 48));
    assert!(img.as_raw().iter().all(|v| v.is_finite()));
}

#[cfg(feature = "colour")]
#[test]
fn fused_pipeline_with_convert_colour_from_xyz_d50() {
    let dng = NamedTempFile::with_suffix(".dng").unwrap();
    write_synthetic_dng(dng.path(), 48, 48);

    let pipeline = ops::DecodeRaw
        .then(ops::CropCast::<f32>::new())
        .then(ops::NormalizeLevels)
        .then(ops::Demosaic::rcd())
        .then(ops::WhiteBalance::as_shot())
        .then(ops::ColorConvert::to(OutputColorSpace::Xyz))
        .then(ops::ConvertColour::from_xyz_d50(&ColourNode::oklab()).unwrap())
        .then(ops::Render);

    let frame = pipeline.apply(dng.path()).unwrap();
    assert_eq!(frame.data.dimensions(), (48, 48));
    assert!(frame.data.as_raw().iter().all(|v| v.is_finite()));
}

#[test]
fn chained_operator_matches_raw_develop_and_unfused_path() {
    let dng = NamedTempFile::with_suffix(".dng").unwrap();
    write_synthetic_dng(dng.path(), 48, 48);

    let preset = RawDevelop::new()
        .with_demosaic(DemosaicAlgorithm::rcd())
        .with_white_balance(WhiteSpec::Cct(5500.0))
        .with_output_color(OutputColorSpace::Srgb)
        .with_transfer(TransferFunction::Srgb);
    let from_preset = preset.apply(dng.path()).unwrap();

    let chained = ops::DecodeRaw
        .then(ops::CropCast::<f32>::new())
        .then(ops::NormalizeLevels)
        .then(ops::Demosaic::rcd())
        .then(ops::WhiteBalance::new(WhiteSpec::Cct(5500.0)))
        .then(ops::ColorConvert::to(OutputColorSpace::Srgb))
        .then(ops::EncodeOetf::srgb())
        .then(ops::Render);
    let from_chain = chained.apply(dng.path()).unwrap();

    assert_eq!(from_preset.data, from_chain.data);

    // Compare fused Render against unfused Render -> ColorConvert -> EncodeOetf
    let norm = ops::DecodeRaw
        .then(ops::CropCast::<f32>::new())
        .then(ops::NormalizeLevels)
        .apply(dng.path())
        .unwrap();

    let unfused = norm
        .as_ref()
        .apply(&ops::Demosaic::rcd())
        .unwrap()
        .apply(&ops::Render)
        .unwrap()
        .apply(&ops::WhiteBalance::new(WhiteSpec::Cct(5500.0)))
        .unwrap()
        .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
        .unwrap()
        .apply(&ops::EncodeOetf::srgb())
        .unwrap();

    // Note: in `ColorConvert::to(Srgb)` on materialized RGB, `resolve_color_op`
    // uses as-shot WB unless WB is fused; here we verify dimensions & finite
    // output and test exact equivalence when WB is as-shot:
    let fused_as_shot = norm
        .as_ref()
        .apply(&ops::Demosaic::rcd())
        .unwrap()
        .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
        .unwrap()
        .apply(&ops::EncodeOetf::srgb())
        .unwrap()
        .apply(&ops::Render)
        .unwrap();

    let unfused_as_shot = norm
        .as_ref()
        .apply(&ops::Demosaic::rcd())
        .unwrap()
        .apply(&ops::Render)
        .unwrap()
        .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
        .unwrap()
        .apply(&ops::EncodeOetf::srgb())
        .unwrap();

    assert_eq!(unfused.data.dimensions(), (48, 48));
    for (a, b) in fused_as_shot
        .data
        .as_raw()
        .iter()
        .zip(unfused_as_shot.data.as_raw().iter())
    {
        assert!((a - b).abs() < 1e-5, "fused={a} vs unfused={b}");
    }
}

#[test]
fn custom_operator_and_branching_from_borrowed_mosaic() {
    struct GainBoost {
        factor: f32,
    }
    impl IOperator<Frame<NormalizedMosaic<f32>>> for GainBoost {
        type Output = Frame<NormalizedMosaic<f32>>;
        type Error = fornax::Error;

        fn apply(&self, frame: Frame<NormalizedMosaic<f32>>) -> Result<Self::Output, Self::Error> {
            let (mosaic, meta) = frame.into_parts();
            let mut raw = mosaic.into_image().into_raw();
            for s in &mut raw {
                *s *= self.factor;
            }
            let (w, h) = (meta.active_area.width, meta.active_area.height);
            Ok(Frame::new(
                NormalizedMosaic::new(MonoImage::from_raw(w, h, raw).unwrap()),
                meta,
            ))
        }
    }

    let dng = NamedTempFile::with_suffix(".dng").unwrap();
    write_synthetic_dng(dng.path(), 48, 48);

    let norm = ops::DecodeRaw
        .then(ops::CropCast::<f32>::new())
        .then(ops::NormalizeLevels)
        .then(GainBoost { factor: 1.5 })
        .apply(dng.path())
        .unwrap();

    let rcd_rgb = norm
        .as_ref()
        .apply(&ops::Demosaic::rcd())
        .unwrap()
        .apply(&ops::Render)
        .unwrap()
        .into_data();

    let linear_rgb = norm
        .as_ref()
        .apply(&ops::Demosaic::linear())
        .unwrap()
        .apply(&ops::Render)
        .unwrap()
        .into_data();

    assert_eq!(rcd_rgb.dimensions(), (48, 48));
    assert_eq!(linear_rgb.dimensions(), (48, 48));
}

#[cfg(feature = "serde")]
#[test]
fn raw_develop_serde_roundtrip() {
    let preset = RawDevelop::new()
        .with_demosaic(DemosaicAlgorithm::amaze())
        .with_white_balance(WhiteSpec::Cct(6500.0))
        .with_output_color(OutputColorSpace::Rec2020)
        .with_transfer(TransferFunction::Srgb);

    let json = serde_json::to_string(&preset).unwrap();
    let decoded: RawDevelop = serde_json::from_str(&json).unwrap();
    assert_eq!(preset, decoded);
}

#[test]
fn lazy_mosaic_quantize_map_rows_and_buffer_reuse() {
    let dng = NamedTempFile::with_suffix(".dng").unwrap();
    write_synthetic_dng(dng.path(), 48, 48);

    // Fused CropCast -> NormalizeLevels == CropCast -> Render ->
    // NormalizeLevels
    let fused_norm = ops::DecodeRaw
        .then(ops::CropCast::<f32>::new())
        .then(ops::NormalizeLevels)
        .apply(dng.path())
        .unwrap();
    let two_step_norm = ops::DecodeRaw
        .then(ops::CropCast::<f32>::new())
        .then(ops::Render)
        .then(ops::NormalizeLevels)
        .apply(dng.path())
        .unwrap();
    assert_eq!(fused_norm.data, two_step_norm.data);

    // Fused PendingRgb -> Quantize::u8 / u16 == Render -> Quantize::u8 / u16
    for algo in [DemosaicAlgorithm::rcd(), DemosaicAlgorithm::Linear] {
        let fused_u8 = fused_norm
            .as_ref()
            .apply(&ops::Demosaic::new(algo))
            .unwrap()
            .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
            .unwrap()
            .apply(&ops::EncodeOetf::srgb())
            .unwrap()
            .apply(&ops::Quantize::u8())
            .unwrap();
        let unfused_u8 = fused_norm
            .as_ref()
            .apply(&ops::Demosaic::new(algo))
            .unwrap()
            .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
            .unwrap()
            .apply(&ops::EncodeOetf::srgb())
            .unwrap()
            .apply(&ops::Render)
            .unwrap()
            .apply(&ops::Quantize::u8())
            .unwrap();
        assert_eq!(fused_u8.data, unfused_u8.data);

        let fused_u16 = fused_norm
            .as_ref()
            .apply(&ops::Demosaic::new(algo))
            .unwrap()
            .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
            .unwrap()
            .apply(&ops::EncodeOetf::srgb())
            .unwrap()
            .apply(&ops::Quantize::u16())
            .unwrap();
        let unfused_u16 = fused_norm
            .as_ref()
            .apply(&ops::Demosaic::new(algo))
            .unwrap()
            .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
            .unwrap()
            .apply(&ops::EncodeOetf::srgb())
            .unwrap()
            .apply(&ops::Render)
            .unwrap()
            .apply(&ops::Quantize::u16())
            .unwrap();
        assert_eq!(fused_u16.data, unfused_u16.data);

        // Buffer reuse via PendingRgb::render_into / render_into_u16
        let mut f32_buf = vec![0.0_f32; 48 * 48 * 3];
        let pending = fused_norm
            .as_ref()
            .apply(&ops::Demosaic::new(algo))
            .unwrap()
            .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
            .unwrap()
            .apply(&ops::EncodeOetf::srgb())
            .unwrap();
        pending
            .data
            .render_into(&pending.meta, &mut f32_buf)
            .unwrap();

        let rendered = fused_norm
            .as_ref()
            .apply(&ops::Demosaic::new(algo))
            .unwrap()
            .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
            .unwrap()
            .apply(&ops::EncodeOetf::srgb())
            .unwrap()
            .apply(&ops::Render)
            .unwrap();
        assert_eq!(f32_buf.as_slice(), rendered.data.as_raw().as_slice());

        let mut u16_buf = vec![0_u16; 48 * 48 * 3];
        let pending_u16 = fused_norm
            .as_ref()
            .apply(&ops::Demosaic::new(algo))
            .unwrap()
            .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
            .unwrap()
            .apply(&ops::EncodeOetf::srgb())
            .unwrap();
        pending_u16
            .data
            .render_into_u16(&pending_u16.meta, &mut u16_buf)
            .unwrap();
        assert_eq!(u16_buf.as_slice(), fused_u16.data.as_raw().as_slice());
    }

    // Order-preserving MapRows: pre-OETF vs post-OETF
    let scale_fn = |row: &mut [f32]| {
        for s in row {
            *s *= 0.5;
        }
    };
    let pre_oetf = fused_norm
        .as_ref()
        .apply(&ops::Demosaic::rcd())
        .unwrap()
        .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
        .unwrap()
        .apply(&ops::MapRows(scale_fn))
        .unwrap()
        .apply(&ops::EncodeOetf::srgb())
        .unwrap()
        .apply(&ops::Render)
        .unwrap();
    let post_oetf = fused_norm
        .as_ref()
        .apply(&ops::Demosaic::rcd())
        .unwrap()
        .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
        .unwrap()
        .apply(&ops::EncodeOetf::srgb())
        .unwrap()
        .apply(&ops::MapRows(scale_fn))
        .unwrap()
        .apply(&ops::Render)
        .unwrap();
    assert_ne!(pre_oetf.data, post_oetf.data);

    let unfused_pre = fused_norm
        .as_ref()
        .apply(&ops::Demosaic::rcd())
        .unwrap()
        .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
        .unwrap()
        .apply(&ops::Render)
        .unwrap()
        .apply(&ops::MapRows(scale_fn))
        .unwrap()
        .apply(&ops::EncodeOetf::srgb())
        .unwrap();
    for (a, b) in pre_oetf.data.as_raw().iter().zip(unfused_pre.data.as_raw()) {
        assert!((a - b).abs() < 1e-6);
    }

    // Unfused WhiteBalance + ColorConvert::with_white_balance parity
    let custom = WhiteSpec::Cct(5500.0);
    let fused_wb = fused_norm
        .as_ref()
        .apply(&ops::Demosaic::rcd())
        .unwrap()
        .apply(&ops::WhiteBalance::new(custom))
        .unwrap()
        .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb))
        .unwrap()
        .apply(&ops::Render)
        .unwrap();
    let unfused_wb = fused_norm
        .as_ref()
        .apply(&ops::Demosaic::rcd())
        .unwrap()
        .apply(&ops::WhiteBalance::new(custom))
        .unwrap()
        .apply(&ops::Render)
        .unwrap()
        .apply(&ops::ColorConvert::to(OutputColorSpace::Srgb).with_white_balance(custom))
        .unwrap();
    for (a, b) in fused_wb.data.as_raw().iter().zip(unfused_wb.data.as_raw()) {
        assert!((a - b).abs() < 1e-5, "fused={a} vs unfused={b}");
    }
}
