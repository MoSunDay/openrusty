//! Streaming response body that runs the body_filter phase per chunk and
//! the log phase exactly once when the stream ends, errors, or is dropped
//! (client disconnect mid-stream).

use axum::body::HttpBody;
use bytes::Bytes;
use hyper::body::Frame;
use hyper::body::Incoming;
use openrusty_core::phase::Phase;
use openrusty_wasm::RequestSession;
use std::error::Error as StdError;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::time::Sleep;

/// Body error type accepted by `axum::body::Body::new`.
pub type BoxError = Box<dyn StdError + Send + Sync>;

/// Wraps the upstream `Incoming` stream; every data chunk is pushed through
/// the plugin body_filter phase (observe-only: the chunk itself is yielded
/// unchanged). The session is shared behind a Mutex because the body outlives
/// the handler that created it.
pub struct FilteredBody {
    inner: Option<Incoming>,
    session: Arc<Mutex<RequestSession>>,
    status: u16,
    peer: String,
    started: Instant,
    bytes: u64,
    /// True once the final body_filter call (empty chunk, last=true) ran.
    last_sent: bool,
    /// True once the log phase ran; guards against double runs.
    log_done: bool,
    /// Collector for the drained per-phase stats (`None` keeps the old
    /// behavior for tests constructing a body without metrics).
    metrics: Option<Arc<crate::metrics::Metrics>>,
    /// Response-stream idle ceiling; `None` disables the watchdog.
    idle_timeout: Option<Duration>,
    /// Current idle timer, reset on every data frame. Polling it
    /// registers the waker, so the runtime re-polls when (and only when)
    /// the ceiling is exceeded.
    idle: Option<Pin<Box<Sleep>>>,
}

impl FilteredBody {
    pub fn new(
        session: Arc<Mutex<RequestSession>>,
        inner: Incoming,
        status: u16,
        peer: String,
        metrics: Option<Arc<crate::metrics::Metrics>>,
        idle_timeout: Option<Duration>,
    ) -> Self {
        let idle = idle_timeout.map(|t| Box::pin(tokio::time::sleep(t)));
        FilteredBody {
            inner: Some(inner),
            session,
            status,
            peer,
            started: Instant::now(),
            bytes: 0,
            last_sent: false,
            log_done: false,
            metrics,
            idle_timeout,
            idle,
        }
    }

    /// Terminal finalization shared by stream end, stream error, the idle
    /// watchdog and `Drop`: one final body_filter chunk and exactly one
    /// log run, both guarded against double execution.
    fn finalize(&mut self) {
        self.inner = None;
        if !self.last_sent {
            self.last_sent = true;
            run_filter(&self.session, Bytes::new(), true);
        }
        if !self.log_done {
            self.log_done = true;
            run_log(
                &self.session,
                self.metrics.as_ref(),
                self.status,
                &self.peer,
                self.started,
                self.bytes,
            );
        }
    }
}

/// Clear error for a response stream stalled past its idle ceiling.
fn idle_timeout_error(ceiling: Option<Duration>) -> BoxError {
    let msg = ceiling
        .map(|t| format!("upstream response stalled for more than {t:?}"))
        .unwrap_or_else(|| "upstream response stalled".to_string());
    Box::new(std::io::Error::new(std::io::ErrorKind::TimedOut, msg))
}

/// Push one chunk through body_filter. Locks are held only for the
/// (timeout-bounded) synchronous wasm call.
fn run_filter(session: &Mutex<RequestSession>, chunk: Bytes, last: bool) {
    if let Ok(mut s) = session.lock() {
        s.set_body_chunk(chunk, last);
        s.run_phase(Phase::BodyFilter);
    }
}

/// Run the log phase, drain the request's per-phase stats and emit the
/// access-log line.
fn run_log(
    session: &Mutex<RequestSession>,
    metrics: Option<&Arc<crate::metrics::Metrics>>,
    status: u16,
    peer: &str,
    started: Instant,
    bytes: u64,
) {
    if let Ok(mut s) = session.lock() {
        s.run_phase(Phase::Log);
        // This is the single drain point for a streamed proxied response:
        // `finish_log` never ran for it, and the guarded `log_done` flag
        // keeps this to exactly one record per request.
        if let Some(m) = metrics {
            let stats = s.take_phase_stats();
            if !stats.is_empty() {
                m.record_phases(stats);
            }
        }
    }
    tracing::info!(
        status,
        peer = %peer,
        bytes,
        ms = started.elapsed().as_millis() as u64,
        "request finished"
    );
}

impl HttpBody for FilteredBody {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        // All fields are Unpin, so plain field access is fine.
        let this = self.as_mut().get_mut();
        // Idle watchdog first: a fired sleep means the upstream stalled
        // past the ceiling while the stream is still open. Finalize like
        // a stream error so the client sees a truncated body (and the
        // plugins get their final chunk + log run) instead of a hang.
        let stalled = this.inner.is_some()
            && this
                .idle
                .as_mut()
                .is_some_and(|sleep| sleep.as_mut().poll(cx).is_ready());
        if stalled {
            this.finalize();
            return Poll::Ready(Some(Err(idle_timeout_error(this.idle_timeout))));
        }
        let Some(inner) = this.inner.as_mut() else {
            return Poll::Ready(None);
        };
        match Pin::new(inner).poll_frame(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref() {
                    this.bytes += data.len() as u64;
                    run_filter(&this.session, data.clone(), false);
                    // Fresh idle window per data frame: only data moves
                    // the ceiling forward.
                    if let Some(t) = this.idle_timeout {
                        this.idle = Some(Box::pin(tokio::time::sleep(t)));
                    }
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(e))) => {
                // Stream error: finalize as if the body ended here.
                this.finalize();
                Poll::Ready(Some(Err(Box::new(e))))
            }
            Poll::Ready(None) => {
                this.finalize();
                Poll::Ready(None)
            }
        }
    }
}

impl Drop for FilteredBody {
    fn drop(&mut self) {
        // Covers client disconnect mid-stream: the body is dropped before
        // the final chunk. Running wasm here is acceptable: it is bounded
        // by the plugin timeout. (Guards make this a no-op when the
        // stream already finalized itself.)
        self.finalize();
    }
}
