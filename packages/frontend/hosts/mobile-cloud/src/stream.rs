//! Shared streaming HTTP queue, table, and flow-control core for mobile hosts.
//!
//! Each stream receives its status and lowercase headers once, then body chunks in order.
//! Buffering more than [`ChunkQueue::HIGH`] bytes asks the host to pause reading; draining
//! down to [`ChunkQueue::LOW`] bytes asks it to resume. Exceeding
//! [`ChunkQueue::MAX_BUFFERED_BYTES`] trips the circuit breaker, drops buffered chunks, fails
//! the stream, and returns [`STREAM_FLOW_CANCELLED`] to the host. Dropping a pending open or
//! an active stream cancels it through [`StreamControl`].

use std::{
    collections::{BTreeMap, VecDeque},
    future::{Future, poll_fn},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    task::{Context, Poll, Waker},
};

/// Return code of [`StreamTable::deliver_chunk`] for the native host.
pub const STREAM_FLOW_KEEP: i32 = 0;
pub const STREAM_FLOW_PAUSE: i32 = 1;
pub const STREAM_FLOW_CANCELLED: i32 = -1;

/// Status and lowercase headers of one opened stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamHead {
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

/// The stream ended with a transport failure, cancellation, or buffer overflow.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamClosed;

/// Platform callbacks used by [`PendingStream`] and [`StreamBody`] to control a host stream.
pub trait StreamControl: Send + Sync + 'static {
    fn cancel_stream(&self, stream: u64);
    fn resume_stream(&self, stream: u64);
}

/// What the producer must do after a queue operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Keep,
    Pause,
    Resume,
    Cancelled,
}

#[derive(Default)]
struct HeadState {
    value: Option<Result<StreamHead, StreamClosed>>,
    waker: Option<Waker>,
}

struct HeadSender {
    slot: Arc<Mutex<HeadState>>,
    sent: bool,
}

impl HeadSender {
    fn send(mut self, value: Result<StreamHead, StreamClosed>) -> bool {
        self.sent = true;
        let mut state = self
            .slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if state.value.is_some() {
            return false;
        }
        state.value = Some(value);
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
        true
    }
}

impl Drop for HeadSender {
    fn drop(&mut self) {
        if self.sent {
            return;
        }
        let mut state = self
            .slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if state.value.is_none() {
            state.value = Some(Err(StreamClosed));
            if let Some(waker) = state.waker.take() {
                waker.wake();
            }
        }
    }
}

/// Oneshot receiver for one stream's response head.
pub struct HeadReceiver {
    slot: Arc<Mutex<HeadState>>,
}

impl Future for HeadReceiver {
    type Output = Result<StreamHead, StreamClosed>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self
            .slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(value) = state.value.take() {
            return Poll::Ready(value);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

fn head_channel() -> (HeadSender, HeadReceiver) {
    let slot = Arc::new(Mutex::new(HeadState::default()));
    (
        HeadSender {
            slot: slot.clone(),
            sent: false,
        },
        HeadReceiver { slot },
    )
}

#[derive(Default)]
struct QueueState {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    paused: bool,
    end: Option<Result<(), StreamClosed>>,
    waker: Option<Waker>,
}

/// The chunks that the host received and the consumer did not take yet.
#[derive(Default)]
pub struct ChunkQueue(Mutex<QueueState>);

impl ChunkQueue {
    pub const HIGH: usize = 1024 * 1024;
    pub const LOW: usize = 256 * 1024;
    /// Hard memory ceiling. If the host ignores [`STREAM_FLOW_PAUSE`] and pushes past this limit,
    /// the queue trips its circuit breaker and cancels the stream to prevent OOM.
    pub const MAX_BUFFERED_BYTES: usize = 8 * 1024 * 1024;

    fn state(&self) -> MutexGuard<'_, QueueState> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn push(&self, chunk: Vec<u8>) -> Flow {
        let mut state = self.state();
        if state.end.is_some() {
            return Flow::Cancelled;
        }
        if chunk.is_empty() {
            return Flow::Keep;
        }
        let next_bytes = state.bytes.checked_add(chunk.len());
        if next_bytes.is_none_or(|total| total > Self::MAX_BUFFERED_BYTES) {
            state.chunks.clear();
            state.bytes = 0;
            state.paused = false;
            state.end = Some(Err(StreamClosed));
            if let Some(waker) = state.waker.take() {
                waker.wake();
            }
            return Flow::Cancelled;
        }
        state.bytes = next_bytes.unwrap_or(0);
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

    pub fn finish(&self, ok: bool) {
        let mut state = self.state();
        let end = if ok { Ok(()) } else { Err(StreamClosed) };
        state.end.get_or_insert(end);
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
    }

    pub fn poll_take(
        &self,
        cx: &mut Context<'_>,
    ) -> Poll<(Result<Option<Vec<u8>>, StreamClosed>, Flow)> {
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
        match state.end {
            Some(end) => Poll::Ready((end.map(|()| None), Flow::Keep)),
            None => {
                state.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

struct StreamEntry {
    head: Option<HeadSender>,
    body: Arc<ChunkQueue>,
}

/// Active streams owned by one host call queue.
#[derive(Default)]
pub struct StreamTable {
    entries: Mutex<BTreeMap<u64, StreamEntry>>,
}

impl StreamTable {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<u64, StreamEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn register(&self, stream: u64) -> (HeadReceiver, Arc<ChunkQueue>) {
        let (head_tx, head_rx) = head_channel();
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

    pub fn deliver_head(&self, stream: u64, status: i64, headers: Vec<(String, String)>) -> bool {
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
            let _ = head_tx.send(Err(StreamClosed));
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
        head_tx.send(Ok(StreamHead { status, headers }))
    }

    pub fn deliver_chunk(&self, stream: u64, chunk: Vec<u8>) -> i32 {
        let mut entries = self.lock();
        let Some(entry) = entries.get(&stream) else {
            return STREAM_FLOW_CANCELLED;
        };
        if entry.head.is_some() {
            let removed = entries.remove(&stream);
            drop(entries);
            if let Some(mut entry) = removed {
                if let Some(head_tx) = entry.head.take() {
                    let _ = head_tx.send(Err(StreamClosed));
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
            Flow::Cancelled => {
                self.lock().remove(&stream);
                STREAM_FLOW_CANCELLED
            }
        }
    }

    pub fn deliver_end(&self, stream: u64, ok: bool) -> bool {
        let removed = self.lock().remove(&stream);
        let Some(mut entry) = removed else {
            return false;
        };
        if let Some(head_tx) = entry.head.take() {
            let _ = head_tx.send(Err(StreamClosed));
        }
        entry.body.finish(ok);
        true
    }

    /// Remove `stream` and fail its body queue. Returns `true` when the stream was still active.
    pub fn cancel(&self, stream: u64) -> bool {
        let removed = self.lock().remove(&stream);
        let Some(entry) = removed else {
            return false;
        };
        entry.body.finish(false);
        true
    }

    /// Fail every active stream when the host queue closes.
    pub fn close_all(&self) {
        let entries = std::mem::take(&mut *self.lock());
        for (_, mut entry) in entries {
            if let Some(head_tx) = entry.head.take() {
                let _ = head_tx.send(Err(StreamClosed));
            }
            entry.body.finish(false);
        }
    }
}

/// Cancels a stream on the host when dropped before completion.
struct StreamGuard<C: StreamControl> {
    control: Arc<C>,
    stream: u64,
}

impl<C: StreamControl> Drop for StreamGuard<C> {
    fn drop(&mut self) {
        self.control.cancel_stream(self.stream);
    }
}

/// Active response body stream backed by [`ChunkQueue`] and [`StreamControl`].
pub struct StreamBody<C: StreamControl> {
    _guard: StreamGuard<C>,
    control: Arc<C>,
    stream: u64,
    queue: Arc<ChunkQueue>,
}

impl<C: StreamControl> StreamBody<C> {
    pub async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, StreamClosed> {
        poll_fn(|cx| {
            let (chunk, flow) = std::task::ready!(self.queue.poll_take(cx));
            if flow == Flow::Resume {
                self.control.resume_stream(self.stream);
            }
            Poll::Ready(chunk)
        })
        .await
    }
}

/// A stream request that was queued on the host and waits for its response headers.
pub struct PendingStream<C: StreamControl> {
    guard: StreamGuard<C>,
    head: HeadReceiver,
    queue: Arc<ChunkQueue>,
}

impl<C: StreamControl> PendingStream<C> {
    pub fn new(control: Arc<C>, stream: u64, head: HeadReceiver, queue: Arc<ChunkQueue>) -> Self {
        Self {
            guard: StreamGuard { control, stream },
            head,
            queue,
        }
    }

    pub async fn open(self) -> Result<(StreamHead, StreamBody<C>), StreamClosed> {
        let Self { guard, head, queue } = self;
        let head = head.await?;
        let control = guard.control.clone();
        let stream = guard.stream;
        let body = StreamBody {
            _guard: guard,
            control,
            stream,
            queue,
        };
        Ok((head, body))
    }
}

#[cfg(test)]
mod tests {
    use std::task::Waker;

    use super::*;

    fn poll_now<F: Future>(fut: F) -> Poll<F::Output> {
        let mut cx = Context::from_waker(Waker::noop());
        let mut fut = std::pin::pin!(fut);
        fut.as_mut().poll(&mut cx)
    }

    #[derive(Clone, Default)]
    struct MockControl {
        table: Arc<StreamTable>,
        actions: Arc<Mutex<Vec<(&'static str, u64)>>>,
    }

    impl MockControl {
        fn take_actions(&self) -> Vec<(&'static str, u64)> {
            std::mem::take(&mut *self.actions.lock().expect("actions"))
        }
    }

    impl StreamControl for MockControl {
        fn cancel_stream(&self, stream: u64) {
            if self.table.cancel(stream) {
                self.actions
                    .lock()
                    .expect("actions")
                    .push(("cancel", stream));
            }
        }

        fn resume_stream(&self, stream: u64) {
            self.actions
                .lock()
                .expect("actions")
                .push(("resume", stream));
        }
    }

    #[test]
    fn backpressure_resumes_at_low_watermark_and_drop_cancels_pending_and_active() {
        let control = Arc::new(MockControl::default());
        // Dropping PendingStream before head cancels on host.
        {
            let (head, queue) = control.table.register(1);
            let pending = PendingStream::new(control.clone(), 1, head, queue);
            assert!(poll_now(pending.open()).is_pending());
        }
        assert_eq!(control.take_actions(), vec![("cancel", 1)]);

        // Backpressure HIGH -> Pause, drain to <= LOW -> Resume, close_all -> Err(StreamClosed).
        let (head, queue) = control.table.register(2);
        let pending = PendingStream::new(control.clone(), 2, head, queue);
        assert!(control.table.deliver_head(
            2,
            200,
            vec![("Content-Type".into(), "text/plain".into())],
        ));
        let Poll::Ready(Ok((head, mut body))) = poll_now(pending.open()) else {
            panic!("expected ready head");
        };
        assert_eq!(head.status, 200);
        assert_eq!(
            head.headers,
            vec![("content-type".into(), "text/plain".into())]
        );

        let quarter = ChunkQueue::LOW;
        let flows: Vec<i32> = (0..6)
            .map(|_| control.table.deliver_chunk(2, vec![b'a'; quarter]))
            .collect();
        assert_eq!(
            flows,
            [
                STREAM_FLOW_KEEP,
                STREAM_FLOW_KEEP,
                STREAM_FLOW_KEEP,
                STREAM_FLOW_KEEP,
                STREAM_FLOW_PAUSE,
                STREAM_FLOW_KEEP,
            ]
        );
        for _ in 0..5 {
            let Poll::Ready(Ok(Some(chunk))) = poll_now(body.next_chunk()) else {
                panic!("expected buffered chunk");
            };
            assert_eq!(chunk.len(), quarter);
        }
        assert_eq!(control.take_actions(), vec![("resume", 2)]);

        // Consume last buffered chunk, then close_all fails subsequent reads.
        assert!(matches!(
            poll_now(body.next_chunk()),
            Poll::Ready(Ok(Some(_)))
        ));
        control.table.close_all();
        assert_eq!(poll_now(body.next_chunk()), Poll::Ready(Err(StreamClosed)));
    }

    #[test]
    fn chunk_queue_exceeding_8_mib_trips_circuit_breaker_and_cancels_stream() {
        let control = Arc::new(MockControl::default());
        let (head, queue) = control.table.register(7);
        let pending = PendingStream::new(control.clone(), 7, head, queue);
        assert!(control.table.deliver_head(7, 200, Vec::new()));
        let Poll::Ready(Ok((_, mut body))) = poll_now(pending.open()) else {
            panic!("expected ready head");
        };

        // Push exactly 8 MiB in 1 MiB chunks: 2nd chunk triggers PAUSE, up to 8 MiB still accepted.
        let one_mib = 1024 * 1024;
        assert_eq!(
            control.table.deliver_chunk(7, vec![1u8; one_mib]),
            STREAM_FLOW_KEEP
        );
        assert_eq!(
            control.table.deliver_chunk(7, vec![2u8; one_mib]),
            STREAM_FLOW_PAUSE
        );
        for _ in 0..6 {
            assert_eq!(
                control.table.deliver_chunk(7, vec![3u8; one_mib]),
                STREAM_FLOW_KEEP
            );
        }

        // One more byte crosses the 8 MiB ceiling and immediately cancels the stream.
        assert_eq!(
            control.table.deliver_chunk(7, vec![4u8]),
            STREAM_FLOW_CANCELLED
        );
        // Subsequent chunks and end reports see the stream as removed.
        assert_eq!(
            control.table.deliver_chunk(7, vec![5u8]),
            STREAM_FLOW_CANCELLED
        );
        assert!(!control.table.deliver_end(7, true));
        // Consumer observes immediate StreamClosed error with buffered chunks dropped.
        assert_eq!(poll_now(body.next_chunk()), Poll::Ready(Err(StreamClosed)));
    }

    #[test]
    fn invalid_status_and_chunk_before_head_fail_stream() {
        let table = StreamTable::default();
        let (head, queue) = table.register(10);
        assert!(!table.deliver_head(10, 0, Vec::new()));
        assert_eq!(poll_now(head), Poll::Ready(Err(StreamClosed)));
        assert_eq!(queue.push(vec![1]), Flow::Cancelled);

        let (head, _queue) = table.register(11);
        assert_eq!(table.deliver_chunk(11, vec![1, 2]), STREAM_FLOW_CANCELLED);
        assert_eq!(poll_now(head), Poll::Ready(Err(StreamClosed)));
    }
}
