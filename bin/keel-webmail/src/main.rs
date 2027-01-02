use std::env::current_exe;
use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use keel_webmail::{Cleaner, Config, clean_letter, run, start_log};

const CLEAN_LETTER: &str = "clean-letter";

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
    #[command(name = CLEAN_LETTER, hide = true)]
    CleanLetter,
}

fn main() -> ExitCode {
    let config = match Cli::parse().command {
        Command::CleanLetter => return clean_letter(),
        Command::Serve { config } => config,
    };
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
    runtime.block_on(run(config, cleaner()?))?;
    Ok(())
}

fn cleaner() -> io::Result<Cleaner> {
    let program = match cfg!(target_os = "linux") {
        true => PathBuf::from("/proc/self/exe"),
        false => current_exe()?,
    };
    Ok(Cleaner {
        program,
        args: vec![CLEAN_LETTER.into()],
    })
}
