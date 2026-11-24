//! Calls from the Rust cloud runtime to the Swift host.
//!
//! Rust puts each call in a queue. One Swift thread takes the calls with [`HostCalls::next`],
//! runs them (Keychain, `URLSession`, `URLSessionWebSocketTask`, or a sign-in sheet), and
//! answers the calls that expect a reply with [`HostCalls::complete`]. The Rust side awaits
//! the reply, so no Rust thread blocks on the network or on the Keychain.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

use futures::channel::oneshot;

use super::stream::{PendingStream, StreamTable};

/// A Keychain operation on one generic-password item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeychainOp {
    Read,
    Write,
    Delete,
    /// The reply body holds the account names of the service, one name on each line.
    List,
}

#[derive(Debug, Eq, PartialEq)]
pub enum HostCallKind {
    Keychain {
        op: KeychainOp,
        service: String,
        account: String,
        data: Vec<u8>,
    },
    Http {
        method: &'static str,
        url: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    },
    HttpStreamOpen {
        stream: u64,
        method: &'static str,
        url: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    },
    HttpStreamCancel {
        stream: u64,
    },
    HttpStreamResume {
        stream: u64,
    },
    WsOpen {
        connection: u64,
        url: String,
        headers: Vec<(String, String)>,
    },
    WsSendText {
        connection: u64,
        text: String,
    },
    WsSendBinary {
        connection: u64,
        bytes: Vec<u8>,
    },
    WsClose {
        connection: u64,
    },
    /// A JSON event for the shell. It never carries a token or a password.
    Event(String),
}

impl HostCallKind {
    fn expects_reply(&self) -> bool {
        matches!(self, Self::Keychain { .. } | Self::Http { .. })
    }
}

/// The answer of the host. `status` is the Keychain `OSStatus` or the HTTP status. A negative
/// HTTP status reports a transport failure.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HostReply {
    pub status: i64,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// The host closed the queue, or dropped the call without an answer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostGone;

#[derive(Default)]
struct QueueState {
    next_id: u64,
    /// Each call, and the sign-in attempt of an event that opens a sign-in page.
    queue: VecDeque<(u64, HostCallKind, Option<u64>)>,
    waiting: BTreeMap<u64, oneshot::Sender<HostReply>>,
    closed: bool,
}

#[derive(Default)]
pub struct HostCalls {
    state: Mutex<QueueState>,
    ready: Condvar,
    /// The current sign-in attempt. An OAuth start, an email, a sign-in cancel, and a close
    /// start a new one.
    auth_attempt: AtomicU64,
    next_stream: AtomicU64,
    streams: StreamTable,
}

impl HostCalls {
    fn lock(&self) -> MutexGuard<'_, QueueState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn push(
        &self,
        kind: HostCallKind,
        attempt: Option<u64>,
    ) -> Result<Option<oneshot::Receiver<HostReply>>, HostGone> {
        let mut state = self.lock();
        if state.closed {
            return Err(HostGone);
        }
        state.next_id = state.next_id.saturating_add(1);
        let id = state.next_id;
        let receiver = kind.expects_reply().then(|| {
            let (sender, receiver) = oneshot::channel();
            state.waiting.insert(id, sender);
            receiver
        });
        state.queue.push_back((id, kind, attempt));
        drop(state);
        self.ready.notify_one();
        Ok(receiver)
    }

    /// Send a call and wait for the answer of the host.
    pub async fn call(&self, kind: HostCallKind) -> Result<HostReply, HostGone> {
        if !kind.expects_reply() {
            return Err(HostGone);
        }
        let receiver = self.push(kind, None)?.ok_or(HostGone)?;
        receiver.await.map_err(|_| HostGone)
    }

    /// Send a call that has no answer.
    pub fn post(&self, kind: HostCallKind) {
        let _ = self.push(kind, None);
    }

    /// Queue a streamed HTTP request and return its pending response handle.
    pub fn open_stream(
        self: &Arc<Self>,
        method: &'static str,
        url: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> Result<PendingStream, HostGone> {
        let stream = self.next_stream.fetch_add(1, Ordering::Relaxed) + 1;
        let (head, queue) = self.streams.register(stream);
        if self
            .push(
                HostCallKind::HttpStreamOpen {
                    stream,
                    method,
                    url,
                    headers,
                    body,
                },
                None,
            )
            .is_err()
        {
            self.streams.cancel(stream);
            return Err(HostGone);
        }
        Ok(PendingStream::new(self.clone(), stream, head, queue))
    }

    /// Report the response status and headers of `stream`. Returns `false` if the stream was
    /// already cancelled or failed.
    pub fn stream_head(&self, stream: u64, status: i64, headers: Vec<(String, String)>) -> bool {
        self.streams.deliver_head(stream, status, headers)
    }

    /// Deliver one body chunk for `stream`. Returns `0` to continue, `1` to pause reading,
    /// or `-1` when the stream was cancelled.
    pub fn stream_chunk(&self, stream: u64, chunk: Vec<u8>) -> i32 {
        self.streams.deliver_chunk(stream, chunk)
    }

    /// Finish `stream` (`ok == true` on clean EOF, `false` on transport error).
    pub fn stream_end(&self, stream: u64, ok: bool) -> bool {
        self.streams.deliver_end(stream, ok)
    }

    pub(crate) fn cancel_stream(&self, stream: u64) {
        if self.streams.cancel(stream) {
            self.post(HostCallKind::HttpStreamCancel { stream });
        }
    }

    pub(crate) fn resume_stream(&self, stream: u64) {
        self.post(HostCallKind::HttpStreamResume { stream });
    }

    pub fn auth_attempt(&self) -> u64 {
        self.auth_attempt.load(Ordering::Acquire)
    }

    /// Start a new sign-in attempt and return it.
    pub fn raise_auth_attempt(&self) -> u64 {
        self.auth_attempt.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Send an event that opens the sign-in page of `attempt`. The host never takes it after a
    /// newer attempt started.
    pub fn post_auth(&self, event: String, attempt: u64) {
        let _ = self.push(HostCallKind::Event(event), Some(attempt));
    }

    /// Take the next call, and drop each sign-in page event of an attempt that ended.
    fn pop(&self, state: &mut QueueState) -> Option<(u64, HostCallKind)> {
        while let Some((id, kind, attempt)) = state.queue.pop_front() {
            if attempt.is_none_or(|attempt| attempt == self.auth_attempt()) {
                return Some((id, kind));
            }
        }
        None
    }

    /// The host thread waits here for the next call. `None` means that the runtime closed.
    pub fn next(&self) -> Option<(u64, HostCallKind)> {
        let mut state = self.lock();
        loop {
            if let Some(call) = self.pop(&mut state) {
                return Some(call);
            }
            if state.closed {
                return None;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// Take the next call without a wait.
    pub fn try_next(&self) -> Option<(u64, HostCallKind)> {
        self.pop(&mut self.lock())
    }

    /// Answer call `id`. Returns `false` when no call waits for this ID.
    pub fn complete(&self, id: u64, reply: HostReply) -> bool {
        let sender = self.lock().waiting.remove(&id);
        sender.is_some_and(|sender| sender.send(reply).is_ok())
    }

    /// Stop the queue. Waiting calls fail with [`HostGone`] and [`HostCalls::next`] returns
    /// `None` once the queue is empty.
    pub fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        state.waiting.clear();
        drop(state);
        self.streams.close_all();
        self.ready.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_reach_their_call_and_close_releases_waiters() {
        let calls = HostCalls::default();
        let mut pool = futures::executor::LocalPool::new();
        let first = pool.run_until(async {
            let pending = calls.call(HostCallKind::Keychain {
                op: KeychainOp::Read,
                service: "s".into(),
                account: "a".into(),
                data: Vec::new(),
            });
            let mut pending = Box::pin(pending);
            assert!(futures::poll!(pending.as_mut()).is_pending());
            calls.post(HostCallKind::Event("{}".into()));
            let (id, kind) = calls.try_next().expect("keychain call");
            assert!(matches!(kind, HostCallKind::Keychain { .. }));
            let (event_id, _) = calls.try_next().expect("event");
            assert!(
                !calls.complete(event_id, HostReply::default()),
                "events take no reply"
            );
            assert!(calls.complete(
                id,
                HostReply {
                    status: -25300,
                    ..HostReply::default()
                }
            ));
            pending.await
        });
        assert_eq!(first.map(|reply| reply.status), Ok(-25300));

        let waiting = pool.run_until(async {
            let mut pending = Box::pin(calls.call(HostCallKind::Http {
                method: "GET",
                url: "https://app.affine.pro/api/auth/session".into(),
                headers: Vec::new(),
                body: None,
            }));
            assert!(futures::poll!(pending.as_mut()).is_pending());
            calls.close();
            pending.await
        });
        assert_eq!(waiting, Err(HostGone), "close releases a waiting call");
        assert!(matches!(calls.next(), Some((_, HostCallKind::Http { .. }))));
        assert_eq!(calls.next(), None);
        assert_eq!(
            pool.run_until(calls.call(HostCallKind::Event("{}".into()))),
            Err(HostGone)
        );
    }

    #[test]
    fn host_takes_no_sign_in_page_event_of_an_ended_attempt() {
        let calls = HostCalls::default();
        let first = calls.raise_auth_attempt();
        calls.post_auth("old".into(), first);
        calls.post(HostCallKind::Event("step".into()));
        let second = calls.raise_auth_attempt();
        calls.post_auth("new".into(), second);
        let taken: Vec<_> = std::iter::from_fn(|| calls.try_next())
            .map(|(_, kind)| kind)
            .collect();
        assert_eq!(
            taken,
            vec![
                HostCallKind::Event("step".into()),
                HostCallKind::Event("new".into())
            ]
        );
    }
}
