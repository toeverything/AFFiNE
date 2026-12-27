//! Events of a workspace peer that its shell has yet to read.

use std::sync::Arc;

use affine_store::PeerSyncEvent;

pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub struct PeerInbox {
    events: Vec<PeerSyncEvent>,
    wake: Option<Wake>,
}

impl PeerInbox {
    pub fn set_wake(&mut self, wake: Wake) {
        self.wake = Some(wake);
    }

    /// Return the wake for the first event of a batch. Call it after releasing the peer lock.
    pub fn extend(&mut self, events: &[PeerSyncEvent]) -> Option<Wake> {
        let notify = self.events.is_empty() && !events.is_empty();
        self.events.extend_from_slice(events);
        if notify { self.wake.clone() } else { None }
    }

    pub fn drain(&mut self) -> Vec<PeerSyncEvent> {
        std::mem::take(&mut self.events)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use affine_store::{AccountScope, CanonicalOrigin, DocAddress, DocRoute, WorkspaceResource};

    use super::*;

    #[test]
    fn document_and_awareness_events_wake_once_until_the_shell_drains_them() {
        let address = DocAddress {
            scope: AccountScope {
                origin: CanonicalOrigin::parse("https://example.com").unwrap(),
                user_id: "peer".into(),
            },
            route: DocRoute::Workspace {
                id: "space".into(),
                resource: WorkspaceResource::Page("page".into()),
            },
        };
        let events = [
            PeerSyncEvent::Updated {
                address: address.clone(),
                updates_v1: vec![vec![1, 2]],
                timestamp_ms: 1,
            },
            PeerSyncEvent::Awareness {
                address,
                update_v1: vec![3, 4],
            },
        ];
        let inbox = std::sync::Mutex::new(PeerInbox::default());
        let wakes = Arc::new(AtomicUsize::new(0));
        inbox.lock().unwrap().set_wake(Arc::new({
            let wakes = wakes.clone();
            move || {
                wakes.fetch_add(1, Ordering::Relaxed);
            }
        }));
        for event in &events {
            let wake = inbox.lock().unwrap().extend(std::slice::from_ref(event));
            if let Some(wake) = wake {
                assert!(inbox.try_lock().is_ok());
                wake();
            }
            assert_eq!(wakes.load(Ordering::Relaxed), 1);
        }
        assert_eq!(inbox.lock().unwrap().drain(), events);
        assert!(inbox.lock().unwrap().extend(&events[1..]).is_some());
    }
}
