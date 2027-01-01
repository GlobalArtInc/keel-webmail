use std::convert::Infallible;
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
use super::{Shared, cookies, refused};
use crate::queue::News;
use crate::watches::Reading;

const BEAT: Duration = Duration::from_secs(25);
const BETWEEN: Duration = Duration::from_secs(1);
const RECHECK: Duration = Duration::from_mins(5);

struct Line {
    reading: Reading,
    app: Shared,
    beat: Interval,
    checked: Instant,
    not_before: Instant,
}

pub(super) async fn events(State(app): State<Shared>, headers: HeaderMap) -> Response {
    match opened(&app, &headers).await {
        Ok(response) => response,
        Err(failure) => refused(failure, &headers),
    }
}

async fn opened(app: &Shared, headers: &HeaderMap) -> Result<Response, Failure> {
    let key = cookies::session(headers).ok_or(Code::SignedOut)?;
    let ticket = app.connections.ticket();
    let session = app.stored(move |sessions, _| sessions.look(&key)).await?;
    let session = session.ok_or(Code::SignedOut)?;
    let outcome = app.checks.check(&session, ticket).await;
    app.judged(&session.address, outcome).await?;
    let checked = Instant::now();
    let reading = app.watches.subscribe(session);
    let mut reading = reading.ok_or(Code::TooManyStreams)?;
    let (watches, name) = (app.watches.clone(), reading.session.name);
    let lasts = app.stored(move |sessions, _| {
        let lasts = sessions.lasts(&name)?;
        if !lasts {
            watches.close(&name);
        }
        Ok(lasts)
    });
    if !lasts.await? {
        return Err(Code::SignedOut.into());
    }
    reading.begin().await;
    let mut beat = interval(BEAT);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let line = Line {
        reading,
        app: app.clone(),
        beat,
        checked,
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
            let number = &line.reading.session.number;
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
    async fn goes_on(&mut self) -> bool {
        self.fits().await.unwrap_or_else(|failure| {
            tracing::warn!(code = ?failure.code(), "the events of a session end");
            false
        })
    }

    async fn fits(&mut self) -> Result<bool, Failure> {
        let ticket = self.app.connections.ticket();
        let session = &self.reading.session;
        let name = session.name;
        let lasts = self.app.stored(move |sessions, _| sessions.lasts(&name));
        if !lasts.await? {
            return Ok(false);
        }
        if self.checked.elapsed() >= RECHECK {
            let outcome = self.app.checks.check(session, ticket).await;
            self.app.judged(&session.address, outcome).await?;
            self.checked = Instant::now();
        }
        Ok(true)
    }
}
