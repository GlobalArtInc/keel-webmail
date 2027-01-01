use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use futures_util::stream::unfold;
use serde_json::json;
use tokio::time::{Instant, Interval, MissedTickBehavior, interval};

use super::wire::{Code, Event, Failure};
use super::{App, Shared, cookies, refused};
use crate::queue::News;
use crate::session::Sessions;
use crate::watches::Reading;

const BEAT: Duration = Duration::from_secs(25);
const BETWEEN: Duration = Duration::from_secs(1);

struct Line {
    reading: Reading,
    sessions: Arc<Sessions>,
    beat: Interval,
    not_before: Instant,
}

pub(super) async fn events(State(app): State<Shared>, headers: HeaderMap) -> Response {
    match opened(&app, &headers).await {
        Ok(response) => response,
        Err(failure) => refused(failure, &headers),
    }
}

async fn opened(app: &App, headers: &HeaderMap) -> Result<Response, Failure> {
    let key = cookies::session(headers).ok_or(Code::SignedOut)?;
    let session = app.stored(move |sessions, _| sessions.look(&key)).await?;
    let session = session.ok_or(Code::SignedOut)?;
    let reading = app.watches.subscribe(session);
    let mut reading = reading.ok_or(Code::TooManyStreams)?;
    reading.begin().await;
    let mut beat = interval(BEAT);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let line = Line {
        reading,
        sessions: app.sessions.clone(),
        beat,
        not_before: Instant::now(),
    };
    let head = [
        (CONTENT_TYPE.as_str(), "text/event-stream"),
        ("x-accel-buffering", "no"),
    ];
    Ok((head, Body::from_stream(unfold(line, next))).into_response())
}

async fn next(mut line: Line) -> Option<(Result<String, Infallible>, Line)> {
    let text = tokio::select! {
        biased;
        _ = line.beat.tick() => line.goes_on().await.then(|| ":\n\n".to_owned())?,
        news = line.reading.news(line.not_before) => {
            let number = &line.reading.number;
            news?.into_iter().map(|news| written(number, news)).collect()
        }
    };
    line.not_before = Instant::now() + BETWEEN;
    Some((Ok(text), line))
}

fn written(number: &str, news: News) -> String {
    let number = number.to_owned();
    let event = match news {
        News::Folder(folder) => Event::Folder { number, folder },
        News::Poll => Event::Poll { number, poll: true },
    };
    format!("data: {}\n\n", json!(event))
}

impl Line {
    async fn goes_on(&self) -> bool {
        let (sessions, session) = (self.sessions.clone(), self.reading.session);
        let lasts = tokio::task::spawn_blocking(move || sessions.lasts(&session)).await;
        lasts
            .map_err(io::Error::other)
            .flatten()
            .unwrap_or_else(|error| {
                tracing::error!(%error, "a session could not be looked at, its events end");
                false
            })
    }
}
