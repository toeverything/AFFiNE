//! What drives the sync of a workspace: the events of its connection, and a wake signal that
//! the sync raises when it has work (a local edit queued, a frame received, or a background
//! tick that ended with work for the next one).
//!
//! The wake signal coalesces: any number of wakes before a waiter runs make one wake. Each waiter
//! keeps the generation that it saw, so several drivers (one shell for each window) can wait on
//! one signal. A wake from another thread is safe.

use std::{
    future::{Future, poll_fn},
    pin::pin,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
};

/// One event of a document peer connection, as the host transport received it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WsEvent {
    Open,
    Text(String),
    Binary(Vec<u8>),
    Closed(String),
}

#[derive(Debug, Default)]
struct Slot {
    generation: u64,
    wakers: Vec<Waker>,
}

/// Shared wake signal of the replicas of a host.
#[derive(Clone, Debug, Default)]
pub struct SyncWake(Arc<Mutex<Slot>>);

impl SyncWake {
    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Wake every waiter. No waker runs under the lock.
    pub fn wake(&self) {
        let wakers = {
            let mut slot = self.slot();
            slot.generation = slot.generation.wrapping_add(1);
            std::mem::take(&mut slot.wakers)
        };
        for waker in wakers {
            waker.wake();
        }
    }

    /// The count of the wakes so far. A tick that keeps it from its start knows whether work
    /// came while it ran.
    pub fn generation(&self) -> u64 {
        self.slot().generation
    }

    /// A waiter that sees the wakes after this call.
    pub fn waiter(&self) -> SyncWaiter {
        SyncWaiter {
            seen: self.slot().generation,
            wake: self.clone(),
        }
    }
}

/// One driver of a [`SyncWake`].
#[derive(Debug)]
pub struct SyncWaiter {
    wake: SyncWake,
    seen: u64,
}

impl SyncWaiter {
    fn poll_woken(&mut self, cx: &mut std::task::Context<'_>) -> Poll<()> {
        let mut slot = self.wake.slot();
        if slot.generation != self.seen {
            self.seen = slot.generation;
            return Poll::Ready(());
        }
        if !slot.wakers.iter().any(|waker| waker.will_wake(cx.waker())) {
            slot.wakers.push(cx.waker().clone());
        }
        Poll::Pending
    }

    /// Whether a wake came since the last wait, and take it.
    pub fn take(&mut self) -> bool {
        let generation = self.wake.slot().generation;
        std::mem::replace(&mut self.seen, generation) != generation
    }

    /// Wait until `timer` ends or a wake comes. Return `true` for a wake.
    pub async fn wait_or(&mut self, timer: impl Future<Output = ()>) -> bool {
        let mut timer = pin!(timer);
        poll_fn(|cx| {
            if self.poll_woken(cx).is_ready() {
                return Poll::Ready(true);
            }
            timer.as_mut().poll(cx).map(|()| false)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        task::{Context, Wake},
    };

    use super::*;

    struct Count(AtomicUsize);

    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn wakes_coalesce_and_reach_every_waiter() {
        let signal = SyncWake::default();
        let (mut first, mut second) = (signal.waiter(), signal.waiter());
        let count = Arc::new(Count(AtomicUsize::new(0)));
        let waker = Waker::from(count.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(first.poll_woken(&mut cx).is_pending());
        assert!(second.poll_woken(&mut cx).is_pending());
        signal.wake();
        signal.wake();
        assert_eq!(count.0.load(Ordering::SeqCst), 1, "one registered waker");
        assert!(first.poll_woken(&mut cx).is_ready());
        assert!(first.poll_woken(&mut cx).is_pending(), "two wakes make one");
        assert!(second.take());
        assert!(!second.take());
    }
}
