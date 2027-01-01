use std::{
    cell::RefCell,
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FlightOutcome {
    Ok,
    Err(String),
    Cancelled,
}

#[derive(Default)]
struct FlightSlot {
    outcome: Option<FlightOutcome>,
    waiters: Vec<Waker>,
}

/// Single-flight gate for single-threaded async operations keyed by `K`.
///
/// The first caller for a key becomes [`FlightEntry::Leader`] and owns a [`FlightGuard`].
/// Concurrent callers receive [`FlightEntry::Wait`] and resolve with the leader's outcome without
/// starting a duplicate operation. Once the leader finishes (or is dropped), the slot is removed
/// from the table so subsequent calls can retry after a failure.
pub(crate) struct OpenFlight<K> {
    slots: Rc<RefCell<BTreeMap<K, Rc<RefCell<FlightSlot>>>>>,
}

impl<K> Clone for OpenFlight<K> {
    fn clone(&self) -> Self {
        Self {
            slots: self.slots.clone(),
        }
    }
}

impl<K> Default for OpenFlight<K> {
    fn default() -> Self {
        Self {
            slots: Rc::new(RefCell::new(BTreeMap::new())),
        }
    }
}

pub(crate) enum FlightEntry<K: Ord + Clone> {
    Leader(FlightGuard<K>),
    Wait(FlightWaiter),
}

impl<K: Ord + Clone> OpenFlight<K> {
    pub(crate) fn enter(&self, key: K) -> FlightEntry<K> {
        let mut slots = self.slots.borrow_mut();
        if let Some(slot) = slots.get(&key) {
            return FlightEntry::Wait(FlightWaiter { slot: slot.clone() });
        }
        let slot = Rc::new(RefCell::new(FlightSlot::default()));
        slots.insert(key.clone(), slot.clone());
        FlightEntry::Leader(FlightGuard {
            slots: self.slots.clone(),
            key,
            slot,
            outcome: None,
        })
    }
}

pub(crate) struct FlightGuard<K: Ord + Clone> {
    slots: Rc<RefCell<BTreeMap<K, Rc<RefCell<FlightSlot>>>>>,
    key: K,
    slot: Rc<RefCell<FlightSlot>>,
    outcome: Option<FlightOutcome>,
}

impl<K: Ord + Clone> FlightGuard<K> {
    pub(crate) fn finish(mut self, outcome: Result<(), String>) {
        self.outcome = Some(match outcome {
            Ok(()) => FlightOutcome::Ok,
            Err(message) => FlightOutcome::Err(message),
        });
    }
}

impl<K: Ord + Clone> Drop for FlightGuard<K> {
    fn drop(&mut self) {
        {
            let mut slots = self.slots.borrow_mut();
            if let Some(current) = slots.get(&self.key)
                && Rc::ptr_eq(current, &self.slot)
            {
                slots.remove(&self.key);
            }
        }
        let outcome = self.outcome.take().unwrap_or(FlightOutcome::Cancelled);
        let waiters = {
            let mut slot = self.slot.borrow_mut();
            slot.outcome = Some(outcome);
            std::mem::take(&mut slot.waiters)
        };
        for waker in waiters {
            waker.wake();
        }
    }
}

pub(crate) struct FlightWaiter {
    slot: Rc<RefCell<FlightSlot>>,
}

impl Future for FlightWaiter {
    type Output = FlightOutcome;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut slot = self.slot.borrow_mut();
        if let Some(outcome) = &slot.outcome {
            return Poll::Ready(outcome.clone());
        }
        slot.waiters.push(cx.waker().clone());
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_waiters_coalesce_and_retry_after_failure() {
        let flight = OpenFlight::<&str>::default();
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);

        // First open fails: waiter observes the error and slot clears so next call retries.
        let FlightEntry::Leader(guard) = flight.enter("ws-1") else {
            panic!("first caller must be leader");
        };
        let FlightEntry::Wait(mut waiter) = flight.enter("ws-1") else {
            panic!("second caller must wait");
        };
        assert_eq!(Pin::new(&mut waiter).poll(&mut cx), Poll::Pending);

        guard.finish(Err("idb blocked".into()));
        assert_eq!(
            Pin::new(&mut waiter).poll(&mut cx),
            Poll::Ready(FlightOutcome::Err("idb blocked".into()))
        );

        // Retry after failure acquires a new leader and succeeds; concurrent waiter sees Ok.
        let FlightEntry::Leader(guard2) = flight.enter("ws-1") else {
            panic!("retry after failure must acquire leadership");
        };
        let FlightEntry::Wait(mut waiter2) = flight.enter("ws-1") else {
            panic!("concurrent caller during retry must wait");
        };
        guard2.finish(Ok(()));
        assert_eq!(
            Pin::new(&mut waiter2).poll(&mut cx),
            Poll::Ready(FlightOutcome::Ok)
        );
    }

    #[test]
    fn dropped_leader_notifies_waiter_as_cancelled_and_clears_slot() {
        let flight = OpenFlight::<&str>::default();
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);

        let FlightEntry::Leader(guard) = flight.enter("ws-cancel") else {
            panic!("first caller must be leader");
        };
        let FlightEntry::Wait(mut waiter) = flight.enter("ws-cancel") else {
            panic!("second caller must wait");
        };
        assert_eq!(Pin::new(&mut waiter).poll(&mut cx), Poll::Pending);

        drop(guard);
        assert_eq!(
            Pin::new(&mut waiter).poll(&mut cx),
            Poll::Ready(FlightOutcome::Cancelled)
        );
        assert!(matches!(flight.enter("ws-cancel"), FlightEntry::Leader(_)));
    }
}
