use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use keel_webmail::{Config, run, start_log};

#[derive(Parser)]
#[command(name = "keel-webmail", version, about = "A mail client in the browser")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Serve the client on its unix socket")]
    Serve {
        #[arg(long, default_value = "/etc/keel-webmail/config.yaml")]
        config: PathBuf,
    },
}

fn main() -> ExitCode {
    let Command::Serve { config } = Cli::parse().command;
    match serve(&config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("keel-webmail: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve(path: &Path) -> Result<(), Box<dyn Error>> {
    let config = Config::load(path)?;
    start_log(&config.log);
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(config))?;
    Ok(())
}
