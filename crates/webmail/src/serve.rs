use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::time::{MissedTickBehavior, interval, timeout};
use tracing_subscriber::filter::LevelFilter;

use crate::body::{Cleaner, Turns};
use crate::browsers::Browsers;
use crate::checks::Checks;
use crate::config::{Config, Level, Log, LogFormat};
use crate::connections::Connections;
use crate::guard::Guard;
use crate::http::{App, listen, router};
use crate::outbox::Outbox;
use crate::page::has_page;
use crate::session::{Sessions, system_clock};
use crate::socket;
use crate::source::Imap;
use crate::uploads::Uploads;
use crate::watches::Watches;

const SWEEP_EVERY: Duration = Duration::from_mins(10);
const PART_EVERY: Duration = Duration::from_secs(5);
const STREAMS: usize = 256;
const LETTERS_WITHIN: Duration = Duration::from_secs(15);

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("the state directory {path} could not be used: {source}")]
    State {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("another process already works with the state directory {0}")]
    Busy(PathBuf),
    #[error("could not listen on {path}: {source}")]
    Socket {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not wait for the signals of the system: {0}")]
    Signals(#[source] io::Error),
    #[error("serving the socket failed: {0}")]
    Serve(#[source] io::Error),
}

pub fn start_log(log: &Log) {
    let level = match log.level {
        Level::Error => LevelFilter::ERROR,
        Level::Warn => LevelFilter::WARN,
        Level::Info => LevelFilter::INFO,
        Level::Debug => LevelFilter::DEBUG,
    };
    let lines = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(io::stderr);
    match log.format {
        LogFormat::Json => lines.json().init(),
        LogFormat::Text => lines.with_ansi(false).init(),
    }
    std::panic::set_hook(Box::new(|fault| {
        let place = fault.location().map(ToString::to_string);
        tracing::error!(place, "a fault in the program");
    }));
}

pub async fn run(config: Config, cleaner: Cleaner) -> Result<(), RunError> {
    let _alone = alone(&config.state_dir)?;
    let unusable = |source| RunError::State {
        path: config.state_dir.clone(),
        source,
    };
    let clock = system_clock();
    let sessions = Sessions::open(config.state_dir.join("sessions"), clock.clone());
    let sessions = Arc::new(sessions.map_err(unusable)?);
    let browsers = Browsers::open(config.state_dir.join("devices"), clock.clone());
    let browsers = Arc::new(browsers.map_err(unusable)?);
    let uploads = Uploads::open(&config.state_dir, sessions.clone(), clock.clone());
    let uploads = Arc::new(uploads.map_err(unusable)?);
    let outbox = Outbox::open(&config.state_dir, config.smtp_socket, clock);
    let outbox = Arc::new(outbox.map_err(unusable)?);
    let mut terminate = signal(SignalKind::terminate()).map_err(RunError::Signals)?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(RunError::Signals)?;
    let listener = socket::bind(&config.socket).map_err(|source| RunError::Socket {
        path: config.socket.clone(),
        source,
    })?;
    if !cleaner.works().await {
        tracing::error!(
            program = %cleaner.program.display(),
            "no letter can be cleaned, so each is shown as text",
        );
    }
    if !has_page() {
        tracing::error!("the program was built without the page, so only the API answers");
    }
    let guard = Guard::new(&config.limits);
    let source = Arc::new(Imap::new(config.imap_socket));
    let connections = Arc::new(Connections::new(source, config.limits.mail_connections));
    let fresh_for = Duration::from_secs(config.limits.recheck_seconds.get().into());
    let checks = Arc::new(Checks::new(connections.clone(), fresh_for));
    let streams = (config.limits.http_connections.get() / 2).clamp(1, STREAMS);
    let watches = Arc::new(Watches::new(
        connections.clone(),
        sessions.clone(),
        checks,
        uploads.clone(),
        streams,
    ));
    let app = App::new(
        config.base_path,
        Turns::new(cleaner),
        sessions.clone(),
        browsers.clone(),
        guard,
        watches.clone(),
        outbox.clone(),
    );
    let sweeper = tokio::spawn(sweep(sessions, browsers, outbox.clone(), uploads));
    let parter = tokio::spawn(part_with_idle(connections, watches.clone()));
    tracing::info!(socket = %config.socket.display(), "listening");
    let served = listen(
        listener,
        router(app),
        config.limits.http_connections,
        async {
            either(&mut terminate, &mut interrupt).await;
            watches.stop();
        },
    );
    let served = served.await;
    if timeout(LETTERS_WITHIN, outbox.settled()).await.is_err() {
        tracing::warn!("the program ends while a letter is being sent");
    }
    sweeper.abort();
    parter.abort();
    served.map_err(RunError::Serve)
}

async fn either(one: &mut Signal, other: &mut Signal) {
    tokio::select! {
        _ = one.recv() => {}
        _ = other.recv() => {}
    }
}

fn alone(state: &Path) -> Result<File, RunError> {
    let unusable = |source| RunError::State {
        path: state.to_owned(),
        source,
    };
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(state)
        .map_err(unusable)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(state.join("lock"))
        .map_err(unusable)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(RunError::Busy(state.to_owned())),
        Err(TryLockError::Error(source)) => Err(unusable(source)),
    }
}

async fn sweep(
    sessions: Arc<Sessions>,
    browsers: Arc<Browsers>,
    outbox: Arc<Outbox>,
    uploads: Arc<Uploads>,
) {
    let mut turns = interval(SWEEP_EVERY);
    turns.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        turns.tick().await;
        let (sessions, browsers) = (sessions.clone(), browsers.clone());
        let (outbox, uploads) = (outbox.clone(), uploads.clone());
        let swept = tokio::task::spawn_blocking(move || {
            let ended = sessions.sweep();
            let (known, sent, files) = (browsers.sweep(), outbox.sweep(), uploads.sweep());
            known?;
            sent?;
            files?;
            ended
        })
        .await;
        match swept.map_err(io::Error::other).flatten() {
            Ok(0) => {}
            Ok(count) => tracing::info!(count, "removed expired sessions"),
            Err(error) => tracing::error!(%error, "expired sessions could not be removed"),
        }
    }
}

async fn part_with_idle(connections: Arc<Connections>, watches: Arc<Watches>) {
    let mut turns = interval(PART_EVERY);
    turns.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        turns.tick().await;
        connections.sweep();
        watches.sweep();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_directory_has_one_owner_at_a_time() {
        let home = tempfile::tempdir().unwrap();
        let state = home.path().join("state");
        let held = alone(&state).unwrap();
        assert!(matches!(alone(&state), Err(RunError::Busy(_))));
        drop(held);
        alone(&state).unwrap();
    }
}
