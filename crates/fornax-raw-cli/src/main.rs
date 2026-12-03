use clap::Parser;
use clerk::tracing_subscriber::layer::SubscriberExt;
use clerk::tracing_subscriber::util::SubscriberInitExt;
use clerk::tracing_subscriber::{EnvFilter, Layer, Registry};
use fornax_raw_cli::{CliArgs, CliError, run};
use mischief::{IntoMischief, WrapErr};

fn main() -> mischief::Result<()> {
    let args = CliArgs::parse();
    let directive = format!("{}={}", env!("CARGO_PKG_NAME"), args.verbose.filter())
        .parse()
        .into_mischief()
        .wrap_err("invalid log filter directive")?;
    Registry::default()
        .with(
            clerk::terminal_layer(true).with_filter(
                EnvFilter::builder()
                    .with_default_directive(directive)
                    .from_env_lossy(),
            ),
        )
        .init();
    for outcome in run(&args).map_err(CliError::into_report)? {
        println!("{outcome}");
    }
    Ok(())
}
