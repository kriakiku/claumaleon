//! Response bodies the proxy looks at while they pass: usage accounting, and bodies it writes.

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Instant;

use claumaleon_usage::{Record, RequestInfo, Scanner, TaskKind, Tokens};
use http_body_util::combinators::BoxBody;
use hudsucker::hyper::body::{Body as HttpBody, Bytes, Frame};
use hudsucker::{Body, Error};
use tokio::sync::mpsc;

/// Where finished requests go: the daemon stores them. Full channels drop records rather than
/// slow a response down.
pub type UsageSink = mpsc::Sender<Record>;

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A request on its way, waiting for its response to be accounted.
#[derive(Debug, Clone)]
pub(crate) struct Pending {
    pub(crate) at_ms: u64,
    pub(crate) started: Instant,
    pub(crate) target: String,
    pub(crate) info: RequestInfo,
    /// Account the model Claude Code asked for rather than the provider's answer: the provider
    /// got a renamed model.
    pub(crate) renamed: bool,
}

impl Pending {
    /// The record of this request.
    pub(crate) fn record(
        &self,
        kind: TaskKind,
        model: Option<&str>,
        tokens: Tokens,
        status: u16,
        stop_reason: Option<String>,
    ) -> Record {
        let model = if self.renamed {
            self.info.model.as_deref().or(model)
        } else {
            model.or(self.info.model.as_deref())
        };
        Record {
            at_ms: self.at_ms,
            target: self.target.clone(),
            model: model.unwrap_or("unknown").to_owned(),
            session: self.info.session.clone(),
            project: self.info.project.clone(),
            kind,
            tokens,
            status,
            duration_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            stop_reason,
        }
    }
}

/// Sends `record` to the daemon, dropping it when the daemon is behind.
pub(crate) fn submit(sink: &UsageSink, record: Record) {
    if sink.try_send(record).is_err() {
        tracing::debug!("usage record dropped");
    }
}

/// Passes a response body through unchanged while scanning it for usage; the record is sent
/// when the body ends or is dropped (the client went away).
struct Tap {
    inner: Body,
    scanner: Option<Scanner>,
    pending: Pending,
    status: u16,
    sink: UsageSink,
}

impl Tap {
    fn finish(&mut self) {
        let Some(scanner) = self.scanner.take() else {
            return;
        };
        let s = scanner.finish();
        let main = self.pending.record(
            self.pending.info.kind,
            s.model.as_deref(),
            s.tokens,
            self.status,
            s.stop_reason,
        );
        submit(&self.sink, main);
        for (model, tokens) in s.advisor {
            let mut r = self
                .pending
                .record(TaskKind::Advisor, None, tokens, self.status, None);
            r.model = model;
            submit(&self.sink, r);
        }
    }
}

impl HttpBody for Tap {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        let polled = Pin::new(&mut self.inner).poll_frame(cx);
        match &polled {
            Poll::Ready(Some(Ok(frame))) => {
                if let (Some(data), Some(s)) = (frame.data_ref(), self.scanner.as_mut()) {
                    s.push(data);
                }
            }
            Poll::Ready(None | Some(Err(_))) => self.finish(),
            Poll::Pending => {}
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        self.finish();
    }
}

/// `body`, accounted as `pending`'s response with `status`.
pub(crate) fn tap(
    body: Body,
    stream: bool,
    pending: Pending,
    status: u16,
    sink: UsageSink,
) -> Body {
    Body::from(BoxBody::new(Tap {
        inner: body,
        scanner: Some(Scanner::new(stream)),
        pending,
        status,
        sink,
    }))
}

/// A body written chunk by chunk by a task of the proxy.
struct Channel(mpsc::Receiver<Bytes>);

impl HttpBody for Channel {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        self.0.poll_recv(cx).map(|b| b.map(|b| Ok(Frame::data(b))))
    }
}

/// A body fed by the returned sender; it ends when the sender is dropped.
pub(crate) fn channel(capacity: usize) -> (mpsc::Sender<Bytes>, Body) {
    let (tx, rx) = mpsc::channel(capacity);
    (tx, Body::from(BoxBody::new(Channel(rx))))
}
