use std::fs;

use assert_cmd::Command;
use clap::Parser;
use fornax_raw::dng::metadata::{Directory, DngTag, Tag, TiffTag, Value};
use fornax_raw::dng::writer::{DngWriter, DngWriterCompression};
use fornax_raw::{MonoImage, RawMosaic};
use fornax_raw_cli::{CliArgs, CliError, ConfigError, ConversionOutcome, DiscoveryError, run};
use image::GenericImageView;
use mischief::IDiagnosis;
use tempfile::tempdir;

fn metadata(width: u32, height: u32) -> Directory {
    let mut metadata = Directory::default();
    metadata.insert(
        Tag::from(DngTag::DngVersion),
        Value::List(vec![
            Value::Byte(1),
            Value::Byte(4),
            Value::Byte(0),
            Value::Byte(0),
        ]),
    );
    metadata.insert(
        Tag::from(DngTag::ActiveArea),
        Value::List(vec![
            Value::Unsigned(0),
            Value::Unsigned(0),
            Value::Unsigned(height),
            Value::Unsigned(width),
        ]),
    );
    metadata.insert(
        Tag::from(DngTag::DefaultCropOrigin),
        Value::List(vec![Value::Unsigned(0), Value::Unsigned(0)]),
    );
    metadata.insert(
        Tag::from(DngTag::DefaultCropSize),
        Value::List(vec![Value::Unsigned(width), Value::Unsigned(height)]),
    );
    metadata.insert(
        Tag::from(DngTag::BlackLevelRepeatDim),
        Value::List(vec![Value::Short(2), Value::Short(2)]),
    );
    metadata.insert(
        Tag::from(DngTag::BlackLevel),
        Value::List(vec![
            Value::Short(0),
            Value::Short(0),
            Value::Short(0),
            Value::Short(0),
        ]),
    );
    metadata.insert(Tag::from(DngTag::WhiteLevel), Value::Unsigned(65_535));
    metadata.insert(
        Tag::from(TiffTag::CfaRepeatPatternDim),
        Value::List(vec![Value::Short(2), Value::Short(2)]),
    );
    metadata.insert(
        Tag::from(TiffTag::CfaPattern),
        Value::List(vec![
            Value::Byte(0),
            Value::Byte(1),
            Value::Byte(1),
            Value::Byte(2),
        ]),
    );
    metadata.insert(
        Tag::from(DngTag::CfaPlaneColor),
        Value::List(vec![Value::Byte(0), Value::Byte(1), Value::Byte(2)]),
    );
    metadata.insert(Tag::from(DngTag::CfaLayout), Value::Short(1));
    metadata
}

fn synthetic_dng(path: &std::path::Path) {
    let samples = (0_u16..64).collect();
    let mosaic = RawMosaic::U16(MonoImage::from_raw(8, 8, samples).unwrap());
    DngWriter::new(DngWriterCompression::Uncompressed)
        .write(path, mosaic, &metadata(8, 8))
        .unwrap();
}

fn args(values: &[&std::ffi::OsStr]) -> CliArgs {
    let mut all = vec![std::ffi::OsStr::new("fornax-raw")];
    all.extend_from_slice(values);
    CliArgs::try_parse_from(all).unwrap()
}

#[test]
fn binary_help_shows_default_values() {
    let output = Command::cargo_bin("fornax-raw")
        .unwrap()
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());

    let help = String::from_utf8(output.stdout).unwrap();
    for expected in [
        "Output directory [default: converted]",
        "Output image format [default: dng]",
        "Maximum simultaneous file conversions [default: 1]",
        "Recurse into directory inputs [default: true]",
        "Overwrite an existing output file [default: false]",
        "Write `<output-stem>.json` beside each output [default: false]",
        "Demosaic algorithm with its default parameters [default: rcd]",
        "Apply the derived camera-to-linear-sRGB matrix [default: true]",
        "JPEG preview quality [default: 90]",
        "DNG compression strategy [default: lossless-jpeg]",
        "Experimental Zstandard compression level [default: 3]",
    ] {
        assert!(
            help.contains(expected),
            "missing {expected:?} in help:\n{help}"
        );
    }
}

#[test]
fn dng_to_dng_skips_and_metadata_json_uses_the_input_stem() {
    let directory = tempdir().unwrap();
    let input = directory.path().join("image.dng");
    synthetic_dng(&input);
    let output = directory.path().join("out");
    let cli = args(&["--output".as_ref(), output.as_os_str(), input.as_os_str()]);

    let outcomes = run(&cli).unwrap();
    assert!(matches!(
        outcomes.as_slice(),
        [ConversionOutcome::SkippedDngToDng { .. }]
    ));
    assert!(!output.join("image.dng").exists());

    let cli = args(&[
        "--output".as_ref(),
        output.as_os_str(),
        "--metadata-json".as_ref(),
        input.as_os_str(),
    ]);
    let outcomes = run(&cli).unwrap();
    assert!(matches!(
        outcomes.as_slice(),
        [ConversionOutcome::MetadataOnly { .. }]
    ));
    let json = fs::read_to_string(output.join("image.json")).unwrap();
    assert!(json.contains("\"ImageWidth\""));
    assert!(json.contains("\"DngVersion\""));
}

#[test]
fn renders_16bit_tiff_and_preview_jpeg() {
    let directory = tempdir().unwrap();
    let input = directory.path().join("image.dng");
    synthetic_dng(&input);
    let output = directory.path().join("out");

    for format in ["tiff", "jpeg"] {
        let cli = args(&[
            "--output".as_ref(),
            output.as_os_str(),
            "--format".as_ref(),
            format.as_ref(),
            input.as_os_str(),
        ]);
        let outcomes = run(&cli).unwrap();
        assert!(matches!(
            outcomes.as_slice(),
            [ConversionOutcome::Converted { .. }]
        ));
    }

    let tiff = image::open(output.join("image.tiff")).unwrap();
    assert_eq!(tiff.dimensions(), (8, 8));
    let jpeg_bytes = fs::read(output.join("image.jpg")).unwrap();
    assert!(jpeg_bytes.starts_with(&[0xff, 0xd8]));
}

#[test]
fn cli_error_into_report_preserves_code_help_and_foreign_source() {
    let missing = tempdir().unwrap().path().join("missing.toml");
    let error = CliError::Config(ConfigError::Read {
        path: missing,
        source: std::io::Error::new(std::io::ErrorKind::NotFound, "missing file"),
    });
    let report = error.into_report();
    assert_eq!(report.error().code(), Some("fornax::cli::config_read"));
    assert!(report.downcast_ref::<std::io::Error>().is_some());

    let unsupported = CliError::Config(ConfigError::Unsupported {
        path: "config.yaml".into(),
    })
    .into_report();
    assert_eq!(
        unsupported.error().code(),
        Some("fornax::cli::config_unsupported")
    );
    assert!(unsupported.error().help().is_some());

    let discovery = CliError::Discovery(DiscoveryError::ReadDirectory {
        path: "missing_dir".into(),
        source: std::io::Error::new(std::io::ErrorKind::NotFound, "missing directory"),
    })
    .into_report();
    assert_eq!(
        discovery.error().code(),
        Some("fornax::cli::read_directory")
    );
    assert!(discovery.downcast_ref::<std::io::Error>().is_some());
}
