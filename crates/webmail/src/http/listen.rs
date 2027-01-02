use std::io::{self, IoSlice};
use std::num::NonZeroUsize;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum::Router;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::{Sleep, sleep, timeout};

const HEADERS_WITHIN: Duration = Duration::from_secs(15);
const FINISH_WITHIN: Duration = Duration::from_secs(10);
const AFTER_ERROR: Duration = Duration::from_secs(1);
const TAKEN_WITHIN: Duration = Duration::from_mins(1);

struct Taken {
    stream: UnixStream,
    left: Option<Pin<Box<Sleep>>>,
}

impl Taken {
    fn within<T>(
        &mut self,
        context: &mut Context<'_>,
        outcome: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if outcome.is_ready() {
            self.left = None;
            return outcome;
        }
        let left = self
            .left
            .get_or_insert_with(|| Box::pin(sleep(TAKEN_WITHIN)));
        ready!(left.as_mut().poll(context));
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl AsyncRead for Taken {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        room: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(context, room)
    }
}

impl AsyncWrite for Taken {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let outcome = Pin::new(&mut self.stream).poll_write(context, bytes);
        self.within(context, outcome)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        slices: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let outcome = Pin::new(&mut self.stream).poll_write_vectored(context, slices);
        self.within(context, outcome)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let outcome = Pin::new(&mut self.stream).poll_flush(context);
        self.within(context, outcome)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let outcome = Pin::new(&mut self.stream).poll_shutdown(context);
        self.within(context, outcome)
    }
}

pub(crate) async fn listen(
    listener: UnixListener,
    router: Router,
    most: NonZeroUsize,
    stop: impl Future<Output = ()>,
) -> io::Result<()> {
    let places = Arc::new(Semaphore::new(most.get()));
    let mut server = http1::Builder::new();
    server
        .timer(TokioTimer::new())
        .header_read_timeout(HEADERS_WITHIN);
    let open = GracefulShutdown::new();
    let mut connections = JoinSet::new();
    let mut stop = pin!(stop);
    loop {
        let (place, stream) = tokio::select! {
            () = &mut stop => break,
            next = next(&listener, &places) => next?,
        };
        let service = TowerToHyperService::new(router.clone());
        let stream = TokioIo::new(Taken { stream, left: None });
        let connection = open.watch(server.serve_connection(stream, service));
        connections.spawn(async move {
            if let Err(error) = connection.await {
                tracing::debug!(%error, "a connection broke off");
            }
            drop(place);
        });
        while let Some(ended) = connections.try_join_next() {
            if let Err(error) = ended {
                tracing::error!(%error, "a connection ended in a fault");
            }
        }
    }
    drop(listener);
    tracing::info!("stopping");
    if timeout(FINISH_WITHIN, open.shutdown()).await.is_err() {
        tracing::warn!("requests were still open at the end");
    }
    Ok(())
}

async fn next(
    listener: &UnixListener,
    places: &Arc<Semaphore>,
) -> io::Result<(OwnedSemaphorePermit, UnixStream)> {
    let place = places.clone().acquire_owned().await;
    let place = place.map_err(io::Error::other)?;
    loop {
        match listener.accept().await {
            Ok((stream, _)) => return Ok((place, stream)),
            Err(error) => {
                tracing::error!(%error, "a connection was not accepted");
                sleep(AFTER_ERROR).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::oneshot;
    use tokio::time::Instant;

    use super::*;

    const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\r\n";

    async fn slow() -> &'static str {
        sleep(Duration::from_secs(5)).await;
        "done"
    }

    struct Bench {
        home: tempfile::TempDir,
        stop: oneshot::Sender<()>,
        served: tokio::task::JoinHandle<io::Result<()>>,
    }

    impl Bench {
        fn new(most: usize) -> Self {
            let home = tempfile::tempdir().unwrap();
            let listener = UnixListener::bind(home.path().join("sock")).unwrap();
            let (stop, stopped) = oneshot::channel();
            let served = tokio::spawn(listen(
                listener,
                Router::new()
                    .route("/", get(slow))
                    .route("/long", get(|| async { vec![b'a'; 8 << 20] })),
                NonZeroUsize::new(most).unwrap(),
                async move {
                    stopped.await.ok();
                },
            ));
            Self { home, stop, served }
        }

        async fn send(&self, bytes: &[u8]) -> UnixStream {
            let path = self.home.path().join("sock");
            let mut stream = UnixStream::connect(path).await.unwrap();
            stream.write_all(bytes).await.unwrap();
            stream
        }
    }

    async fn rest(mut stream: UnixStream) -> String {
        let mut text = String::new();
        stream.read_to_string(&mut text).await.unwrap();
        text
    }

    #[tokio::test(start_paused = true)]
    async fn headers_that_do_not_come_end_the_connection_and_free_its_place() {
        let bench = Bench::new(1);
        let start = Instant::now();
        let silent = bench.send(&REQUEST[..20]).await;
        sleep(Duration::from_secs(1)).await;
        let waiting = bench.send(REQUEST).await;
        assert!(!rest(silent).await.contains("done"));
        assert!(start.elapsed() >= HEADERS_WITHIN - Duration::from_secs(1));
        assert!(rest(waiting).await.ends_with("done"));
        assert!(start.elapsed() >= HEADERS_WITHIN);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_under_way_is_finished_before_the_end() {
        let bench = Bench::new(8);
        let stream = bench.send(REQUEST).await;
        sleep(Duration::from_secs(1)).await;
        bench.stop.send(()).unwrap();
        assert!(rest(stream).await.ends_with("done"));
        bench.served.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_nobody_takes_ends_the_connection_and_frees_its_place() {
        let bench = Bench::new(1);
        let start = Instant::now();
        let silent = bench.send(b"GET /long HTTP/1.1\r\nhost: a\r\n\r\n").await;
        let waiting = bench.send(REQUEST).await;
        assert!(rest(waiting).await.ends_with("done"));
        assert!(start.elapsed() >= TAKEN_WITHIN);
        drop(silent);
    }
}
