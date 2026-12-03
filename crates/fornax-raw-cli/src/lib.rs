//! Batch RAW conversion for Fornax.

mod config;
mod convert;
mod discover;

pub use config::{
    CliArgs, ConfigError, ConfigParseError, DngCompressionChoice, OutputFormat, ResolvedConfig,
    load_config, resolve_config,
};
pub use convert::{CliError, ConversionOutcome, run};
pub use discover::{DiscoveryError, InputJob, plan_inputs};
