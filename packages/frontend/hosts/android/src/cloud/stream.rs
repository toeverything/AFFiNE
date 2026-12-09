//! Streaming HTTP queue and response body for [`super::host_calls::HostCalls`].
//!
//! Each stream receives its status and lowercase headers once, then body chunks in order.
//! Buffering more than [`ChunkQueue::HIGH`] bytes asks the host to pause reading; draining
//! down to [`ChunkQueue::LOW`] bytes asks it to resume. Dropping a pending open or an active
//! stream cancels it on the host.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    task::{Context, Poll, Waker},
};

use affine_client::remote::{ByteStream, ChunkSource, RemoteError, RemoteFuture, RemoteResult};
use futures::{channel::oneshot, future::poll_fn};

use super::host_calls::HostCalls;

/// Return code of [`StreamTable::deliver_chunk`] for the native host.
pub const STREAM_FLOW_KEEP: i32 = 0;
pub const STREAM_FLOW_PAUSE: i32 = 1;
pub const STREAM_FLOW_CANCELLED: i32 = -1;

/// Status and lowercase headers of one opened stream.
pub(crate) struct StreamHead {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
}

/// What the producer must do after a queue operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flow {
    Keep,
    Pause,
    Resume,
}

#[derive(Default)]
struct QueueState {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    paused: bool,
    end: Option<RemoteResult<()>>,
    waker: Option<Waker>,
}

/// The chunks that the host received and the consumer did not take yet.
#[derive(Default)]
pub(crate) struct ChunkQueue(Mutex<QueueState>);

impl ChunkQueue {
    pub(crate) const HIGH: usize = 1024 * 1024;
    pub(crate) const LOW: usize = 256 * 1024;

    fn state(&self) -> MutexGuard<'_, QueueState> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    pub(crate) fn push(&self, chunk: Vec<u8>) -> Flow {
        let mut state = self.state();
        if state.end.is_some() || chunk.is_empty() {
            return Flow::Keep;
        }
        state.bytes += chunk.len();
        state.chunks.push_back(chunk);
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
        if state.bytes > Self::HIGH && !state.paused {
            state.paused = true;
            return Flow::Pause;
        }
        Flow::Keep
    }

    pub(crate) fn finish(&self, ok: bool) {
        let mut state = self.state();
        let end = if ok {
            Ok(())
        } else {
            Err(RemoteError::TransientNetwork)
        };
        state.end.get_or_insert(end);
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
    }

    pub(crate) fn poll_take(
        &self,
        cx: &mut Context<'_>,
    ) -> Poll<(RemoteResult<Option<Vec<u8>>>, Flow)> {
        let mut state = self.state();
        if let Some(chunk) = state.chunks.pop_front() {
            state.bytes -= chunk.len();
            let flow = if state.paused && state.bytes <= Self::LOW {
                state.paused = false;
                Flow::Resume
            } else {
                Flow::Keep
            };
            return Poll::Ready((Ok(Some(chunk)), flow));
        }
        match &state.end {
            Some(end) => Poll::Ready((end.clone().map(|()| None), Flow::Keep)),
            None => {
                state.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

struct StreamEntry {
    head: Option<oneshot::Sender<RemoteResult<StreamHead>>>,
    body: Arc<ChunkQueue>,
}

/// Active streams owned by one [`HostCalls`] queue.
#[derive(Default)]
pub(crate) struct StreamTable {
    entries: Mutex<BTreeMap<u64, StreamEntry>>,
}

impl StreamTable {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<u64, StreamEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub(crate) fn register(
        &self,
        stream: u64,
    ) -> (oneshot::Receiver<RemoteResult<StreamHead>>, Arc<ChunkQueue>) {
        let (head_tx, head_rx) = oneshot::channel();
        let body = Arc::new(ChunkQueue::default());
        self.lock().insert(
            stream,
            StreamEntry {
                head: Some(head_tx),
                body: body.clone(),
            },
        );
        (head_rx, body)
    }

    pub(crate) fn deliver_head(
        &self,
        stream: u64,
        status: i64,
        headers: Vec<(String, String)>,
    ) -> bool {
        let mut entries = self.lock();
        let Some(entry) = entries.get_mut(&stream) else {
            return false;
        };
        let Some(head_tx) = entry.head.take() else {
            return false;
        };
        let valid_status = u16::try_from(status).ok().filter(|code| *code >= 100);
        let Some(status) = valid_status else {
            let removed = entries.remove(&stream);
            drop(entries);
            let _ = head_tx.send(Err(RemoteError::TransientNetwork));
            if let Some(entry) = removed {
                entry.body.finish(false);
            }
            return false;
        };
        let headers = headers
            .into_iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), value))
            .collect();
        drop(entries);
        head_tx.send(Ok(StreamHead { status, headers })).is_ok()
    }

    pub(crate) fn deliver_chunk(&self, stream: u64, chunk: Vec<u8>) -> i32 {
        let mut entries = self.lock();
        let Some(entry) = entries.get(&stream) else {
            return STREAM_FLOW_CANCELLED;
        };
        if entry.head.is_some() {
            let removed = entries.remove(&stream);
            drop(entries);
            if let Some(mut entry) = removed {
                if let Some(head_tx) = entry.head.take() {
                    let _ = head_tx.send(Err(RemoteError::TransientNetwork));
                }
                entry.body.finish(false);
            }
            return STREAM_FLOW_CANCELLED;
        }
        let body = entry.body.clone();
        drop(entries);
        match body.push(chunk) {
            Flow::Pause => STREAM_FLOW_PAUSE,
            Flow::Keep | Flow::Resume => STREAM_FLOW_KEEP,
        }
    }

    pub(crate) fn deliver_end(&self, stream: u64, ok: bool) -> bool {
        let removed = self.lock().remove(&stream);
        let Some(mut entry) = removed else {
            return false;
        };
        if let Some(head_tx) = entry.head.take() {
            let _ = head_tx.send(Err(RemoteError::TransientNetwork));
        }
        entry.body.finish(ok);
        true
    }

    /// Remove `stream` and fail its body queue. Returns `true` when the stream was still active.
    pub(crate) fn cancel(&self, stream: u64) -> bool {
        let removed = self.lock().remove(&stream);
        let Some(entry) = removed else {
            return false;
        };
        entry.body.finish(false);
        true
    }

    /// Fail every active stream when the host queue closes.
    pub(crate) fn close_all(&self) {
        let entries = std::mem::take(&mut *self.lock());
        for (_, mut entry) in entries {
            if let Some(head_tx) = entry.head.take() {
                let _ = head_tx.send(Err(RemoteError::TransientNetwork));
            }
            entry.body.finish(false);
        }
    }
}

/// Cancels a stream on the host when dropped before completion.
struct StreamGuard {
    host: Arc<HostCalls>,
    stream: u64,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.host.cancel_stream(self.stream);
    }
}

struct StreamBody {
    _guard: StreamGuard,
    host: Arc<HostCalls>,
    stream: u64,
    queue: Arc<ChunkQueue>,
}

impl ChunkSource for StreamBody {
    fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
        Box::pin(async move {
            poll_fn(|cx| {
                let (chunk, flow) = std::task::ready!(self.queue.poll_take(cx));
                if flow == Flow::Resume {
                    self.host.resume_stream(self.stream);
                }
                Poll::Ready(chunk)
            })
            .await
        })
    }
}

/// A stream request that was queued on the host and waits for its response headers.
pub struct PendingStream {
    guard: StreamGuard,
    head: oneshot::Receiver<RemoteResult<StreamHead>>,
    queue: Arc<ChunkQueue>,
}

impl PendingStream {
    pub(crate) fn new(
        host: Arc<HostCalls>,
        stream: u64,
        head: oneshot::Receiver<RemoteResult<StreamHead>>,
        queue: Arc<ChunkQueue>,
    ) -> Self {
        Self {
            guard: StreamGuard { host, stream },
            head,
            queue,
        }
    }

    pub async fn into_stream(self) -> RemoteResult<ByteStream> {
        let Self { guard, head, queue } = self;
        let head = head.await.map_err(|_| RemoteError::TransientNetwork)??;
        let host = guard.host.clone();
        let stream = guard.stream;
        let body = StreamBody {
            _guard: guard,
            host,
            stream,
            queue,
        };
        Ok(ByteStream::new(head.status, head.headers, Box::new(body)))
    }
}
