use std::marker::PhantomData;
use std::path::{self, Path, PathBuf};
use std::{fmt, fs};

use fornax_raw::decoder::Decoder;
use fornax_raw::dng::Directory;
use fornax_raw::dng::metadata::{IDecoderDng, directory_to_json_value};
use fornax_raw::dng::writer::DngWriter;
use fornax_raw::postprocessor::{OutputColorSpace, PostProcessor};
use fornax_raw::preprocessor::Preprocessor;
use fornax_raw::protocol::{IDecoder, IPostProcessor, IPreprocessor};
use fornax_raw::{RawError, RawFormat, RgbImage};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use mischief::{IDiagnosis, Severity};
use num_traits::ToPrimitive;
use rayon::prelude::*;

use crate::config::{CliArgs, OutputFormat, ResolvedConfig, resolve_config};
use crate::discover::{DiscoveryError, InputJob, plan_inputs};

/// Outcome of one input job.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConversionOutcome {
    Converted { input: PathBuf, output: PathBuf },
    SkippedExisting { input: PathBuf, output: PathBuf },
    SkippedDngToDng { input: PathBuf, output: PathBuf },
    MetadataOnly { input: PathBuf, output: PathBuf },
    Failed { input: PathBuf, error: String },
}

impl fmt::Display for ConversionOutcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Converted { input, output } => {
                write!(
                    formatter,
                    "converted {} -> {}",
                    path::absolute(input).unwrap().display(),
                    path::absolute(output).unwrap().display(),
                )
            }
            Self::SkippedExisting { input, output } => write!(
                formatter,
                "skipped existing {} -> {}",
                path::absolute(input).unwrap().display(),
                path::absolute(output).unwrap().display(),
            ),
            Self::SkippedDngToDng { input, output } => write!(
                formatter,
                "skipped DNG-to-DNG {} -> {}",
                path::absolute(input).unwrap().display(),
                path::absolute(output).unwrap().display(),
            ),
            Self::MetadataOnly { input, output } => {
                write!(
                    formatter,
                    "wrote metadata for {} -> {}",
                    path::absolute(input).unwrap().display(),
                    path::absolute(output).unwrap().display(),
                )
            }
            Self::Failed { input, error } => {
                write!(formatter, "failed {}: {error}", input.display())
            }
        }
    }
}

/// Top-level CLI failure before per-file outcomes are available.
#[derive(Debug)]
pub enum CliError {
    Config(crate::ConfigError),
    Discovery(DiscoveryError),
    WorkerPool(String),
}

impl CliError {
    /// Converts this error into a mischief report, preserving nested foreign
    /// sources.
    pub fn into_report(self) -> mischief::Report {
        match self {
            Self::Config(error) => error.into_report(),
            Self::Discovery(error) => error.into_report(),
            Self::WorkerPool(message) => mischief::Report::new(
                mischief::MischiefError::builder(format!("creating worker pool failed: {message}"))
                    .code("fornax::cli::worker_pool")
                    .build(),
            ),
        }
    }
}

impl From<crate::ConfigError> for CliError {
    fn from(value: crate::ConfigError) -> Self { Self::Config(value) }
}

impl From<DiscoveryError> for CliError {
    fn from(value: DiscoveryError) -> Self { Self::Discovery(value) }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(error) => fmt::Display::fmt(error, formatter),
            Self::Discovery(error) => fmt::Display::fmt(error, formatter),
            Self::WorkerPool(message) => {
                write!(formatter, "creating worker pool failed: {message}")
            }
        }
    }
}

impl std::error::Error for CliError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Config(error) => std::error::Error::source(error),
            Self::Discovery(error) => std::error::Error::source(error),
            Self::WorkerPool(_) => None,
        }
    }
}

impl IDiagnosis for CliError {
    fn description(&self) -> &str {
        match self {
            Self::Config(error) => error.description(),
            Self::Discovery(error) => error.description(),
            Self::WorkerPool(_) => "creating worker pool failed: {0}",
        }
    }

    fn fmt_description(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(error) => error.fmt_description(formatter),
            Self::Discovery(error) => error.fmt_description(formatter),
            Self::WorkerPool(message) => {
                write!(formatter, "creating worker pool failed: {message}")
            }
        }
    }

    fn source(&self) -> Option<&dyn IDiagnosis> {
        match self {
            Self::Config(error) => IDiagnosis::source(error),
            Self::Discovery(error) => IDiagnosis::source(error),
            Self::WorkerPool(_) => None,
        }
    }

    fn code(&self) -> Option<&str> {
        match self {
            Self::Config(error) => error.code(),
            Self::Discovery(error) => error.code(),
            Self::WorkerPool(_) => Some("fornax::cli::worker_pool"),
        }
    }

    fn severity(&self) -> Option<Severity> {
        match self {
            Self::Config(error) => error.severity(),
            Self::Discovery(error) => error.severity(),
            Self::WorkerPool(_) => None,
        }
    }

    fn help(&self) -> Option<&str> {
        match self {
            Self::Config(error) => error.help(),
            Self::Discovery(error) => error.help(),
            Self::WorkerPool(_) => None,
        }
    }

    fn url(&self) -> Option<&str> {
        match self {
            Self::Config(error) => error.url(),
            Self::Discovery(error) => error.url(),
            Self::WorkerPool(_) => None,
        }
    }
}

#[derive(Debug, IDiagnosis)]
#[diagnosis(display, error)]
enum OutputError {
    #[diagnosis(transparent(foreign))]
    Io(#[diagnosis(from)] std::io::Error),
    #[diagnosis(transparent(foreign))]
    Image(#[diagnosis(from)] image::ImageError),
    #[diagnosis(transparent(foreign))]
    Json(#[diagnosis(from)] serde_json::Error),
    #[diagnosis(code = "fornax::cli::output_message")]
    Message(#[diagnosis(description)] Box<str>),
}

#[derive(Debug, IDiagnosis)]
#[diagnosis(display, error)]
enum ConvertError {
    #[diagnosis(transparent)]
    Raw(#[diagnosis(from)] RawError),
    #[diagnosis(
        description = "creating output directory {path:?} failed",
        code = "fornax::cli::output_directory"
    )]
    OutputDirectory {
        path: PathBuf,
        #[diagnosis(source(foreign))]
        source: std::io::Error,
    },
    #[diagnosis(
        description = "writing output {path:?} failed",
        code = "fornax::cli::write_output"
    )]
    Output {
        path: PathBuf,
        #[diagnosis(source)]
        source: OutputError,
    },
}

/// Executes a CLI invocation.
pub fn run(args: &CliArgs) -> Result<Vec<ConversionOutcome>, CliError> {
    let config = resolve_config(args)?;
    let jobs = plan_inputs(&config)?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(config.jobs)
        .build()
        .map_err(|error| CliError::WorkerPool(error.to_string()))?;
    Ok(pool.install(|| {
        jobs.par_iter()
            .map(|job| convert_job(job, &config))
            .collect()
    }))
}

fn convert_job(job: &InputJob, config: &ResolvedConfig) -> ConversionOutcome {
    match convert_job_inner(job, config) {
        Ok(outcome) => outcome,
        Err(error) => ConversionOutcome::Failed {
            input: job.input.clone(),
            error: format_error_chain(&error),
        },
    }
}

fn format_error_chain(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut current = error.source();
    while let Some(source) = current {
        message.push_str(": ");
        message.push_str(&source.to_string());
        current = source.source();
    }
    message
}

fn convert_job_inner(
    job: &InputJob,
    config: &ResolvedConfig,
) -> Result<ConversionOutcome, ConvertError> {
    if job.output.exists() && !config.overwrite {
        return Ok(ConversionOutcome::SkippedExisting {
            input: job.input.clone(),
            output: job.output.clone(),
        });
    }
    match config.format {
        OutputFormat::Dng if job.format == RawFormat::Dng => {
            if config.metadata_json {
                let decoder = Decoder::decode(&job.input)?;
                create_parent(&job.output)?;
                write_metadata_json(&job.output, &decoder.dng_metadata()?)?;
                return Ok(ConversionOutcome::MetadataOnly {
                    input: job.input.clone(),
                    output: job.output.with_extension("json"),
                });
            }
            Ok(ConversionOutcome::SkippedDngToDng {
                input: job.input.clone(),
                output: job.output.clone(),
            })
        }
        OutputFormat::Dng => convert_raw_dng(job, config),
        OutputFormat::Tiff | OutputFormat::Jpeg => {
            render_with(Decoder::decode(&job.input)?, job, config)
        }
    }
}

fn convert_raw_dng(
    job: &InputJob,
    config: &ResolvedConfig,
) -> Result<ConversionOutcome, ConvertError> {
    create_parent(&job.output)?;
    let decoder = Decoder::decode(&job.input)?;
    let mosaic = decoder.raw_mosaic()?;
    let metadata = decoder.dng_metadata()?;
    DngWriter::new(config.dng_compression.writer(config.zstd_level)).write(
        &job.output,
        mosaic,
        &metadata,
    )?;
    if config.metadata_json {
        write_metadata_json(&job.output, &metadata)?;
    }
    Ok(ConversionOutcome::Converted {
        input: job.input.clone(),
        output: job.output.clone(),
    })
}

fn render_with<D>(
    decoder: D,
    job: &InputJob,
    config: &ResolvedConfig,
) -> Result<ConversionOutcome, ConvertError>
where
    D: IDecoderDng,
{
    let cropped = decoder.cropped_mosaic()?;
    let metadata = decoder.process_metadata()?;
    let normalized = Preprocessor.process(cropped, &metadata.levels)?;
    let processor = PostProcessor {
        demosaic: config.demosaic,
        output_color: if config.color_matrix {
            OutputColorSpace::Srgb
        } else {
            OutputColorSpace::Raw
        },
        _mark: PhantomData,
    };
    let rgb = processor.process(normalized.into_image(), &metadata)?;
    create_parent(&job.output)?;
    match config.format {
        OutputFormat::Tiff => write_tiff(&rgb, &job.output)?,
        OutputFormat::Jpeg => write_jpeg(&rgb, &job.output, config.jpeg_quality)?,
        OutputFormat::Dng => unreachable!("raw DNG conversion has a separate path"),
    }
    if config.metadata_json {
        write_metadata_json(&job.output, &decoder.dng_metadata()?)?;
    }
    Ok(ConversionOutcome::Converted {
        input: job.input.clone(),
        output: job.output.clone(),
    })
}

fn write_tiff(image: &RgbImage<f32>, path: &Path) -> Result<(), ConvertError> {
    let (width, height) = image.dimensions();
    let samples = image
        .as_raw()
        .iter()
        .map(|value| {
            (value.clamp(0.0, 1.0) * f32::from(u16::MAX))
                .round()
                .to_u16()
                .unwrap_or_default()
        })
        .collect();
    let tiff = image::ImageBuffer::<image::Rgb<u16>, Vec<u16>>::from_raw(width, height, samples)
        .ok_or_else(|| ConvertError::Output {
            path: path.to_owned(),
            source: OutputError::Message("RGB dimensions are inconsistent".into()),
        })?;
    tiff.save(path).map_err(|source| ConvertError::Output {
        path: path.to_owned(),
        source: source.into(),
    })
}

fn write_jpeg(image: &RgbImage<f32>, path: &Path, quality: u8) -> Result<(), ConvertError> {
    let (width, height) = image.dimensions();
    let pixels: Vec<u8> = image
        .as_raw()
        .iter()
        .map(|value| {
            let encoded = srgb_encode(value.clamp(0.0, 1.0));
            (encoded * 255.0).round() as u8
        })
        .collect();
    let file = fs::File::create(path).map_err(|source| ConvertError::Output {
        path: path.to_owned(),
        source: source.into(),
    })?;
    JpegEncoder::new_with_quality(file, quality)
        .write_image(&pixels, width, height, ExtendedColorType::Rgb8)
        .map_err(|source| ConvertError::Output {
            path: path.to_owned(),
            source: source.into(),
        })
}

fn srgb_encode(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        12.92 * value
    } else {
        1.055_f32.mul_add(value.powf(1.0 / 2.4), -0.055)
    }
}

fn create_parent(path: &Path) -> Result<(), ConvertError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| ConvertError::OutputDirectory {
            path: parent.to_owned(),
            source,
        })?;
    }
    Ok(())
}

fn write_metadata_json(output: &Path, metadata: &Directory) -> Result<(), ConvertError> {
    let path = output.with_extension("json");
    let bytes =
        serde_json::to_vec_pretty(&directory_to_json_value(metadata)).map_err(|source| {
            ConvertError::Output {
                path: path.clone(),
                source: source.into(),
            }
        })?;
    fs::write(&path, bytes).map_err(|source| ConvertError::Output {
        path: path.clone(),
        source: source.into(),
    })
}
