mod address;
mod body;
mod browsers;
mod checks;
mod config;
mod connections;
pub mod contracts;
#[cfg(fuzzing)]
pub mod fuzzing;
mod guard;
mod http;
mod letter;
mod outbox;
mod page;
mod queue;
mod secret;
mod sent;
mod serve;
mod session;
mod shares;
mod socket;
mod source;
mod store;
mod submit;
mod unpack;
mod uploads;
mod watches;

const _: () = assert!((log::STATIC_MAX_LEVEL as usize) < (log::LevelFilter::Trace as usize));

pub use body::{Cleaner, clean_letter};
pub use config::{BasePath, Config, ConfigError, Level, Limits, Log, LogFormat};
pub use page::has_page;
pub use serve::{RunError, run, start_log};
