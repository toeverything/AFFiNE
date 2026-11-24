//! Track the credential that opened a socket and the refusal of that credential.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use affine_store::{PeerSyncEvent, PeerSyncState};

/// The document driver handles a rejected socket like a disconnected socket until refresh verifies it.
pub fn sync_event(event: PeerSyncEvent) -> PeerSyncEvent {
    match event {
        PeerSyncEvent::AuthRequired { .. } => PeerSyncEvent::Disconnected,
        event => event,
    }
}

pub fn sync_state(state: PeerSyncState) -> PeerSyncState {
    match state {
        PeerSyncState::AuthRequired => PeerSyncState::Offline,
        state => state,
    }
}

pub struct PeerAuth<S> {
    connection: u64,
    credential: Option<S>,
    rejected: Option<S>,
    signal: Arc<AtomicBool>,
}

impl<S> Default for PeerAuth<S> {
    fn default() -> Self {
        Self {
            connection: 0,
            credential: None,
            rejected: None,
            signal: Arc::default(),
        }
    }
}

impl<S: Copy + Eq> PeerAuth<S> {
    pub fn signal(&self) -> impl Fn() + Send + Sync + 'static {
        let signal = self.signal.clone();
        move || signal.store(true, Ordering::Release)
    }

    pub fn opened(&mut self, connection: u64, credential: Option<S>) {
        if self.connection != connection {
            self.connection = connection;
            self.credential = credential;
        }
    }

    pub fn collect_rejection(&mut self) {
        if self.signal.swap(false, Ordering::AcqRel) {
            self.reject();
        }
    }

    pub fn reject(&mut self) {
        self.rejected = self.credential;
    }

    pub fn rejected(&self) -> Option<S> {
        self.rejected
    }

    pub fn connected_with(&self) -> Option<S> {
        self.credential
    }

    /// A refusal stays pending until the host has a replacement credential.
    pub fn adopt(&mut self, credential: S) -> bool {
        if self.rejected.is_some_and(|old| old != credential) {
            self.rejected.take();
            return true;
        }
        false
    }

    pub fn stop(&mut self) {
        self.rejected = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspect_auth_disconnects_the_driver_without_requesting_sign_in() {
        assert_eq!(
            sync_event(PeerSyncEvent::AuthRequired { address: None }),
            PeerSyncEvent::Disconnected
        );
        assert_eq!(
            sync_state(PeerSyncState::AuthRequired),
            PeerSyncState::Offline
        );
    }

    #[test]
    fn rejection_remembers_the_socket_credential_until_it_changes() {
        let mut auth = PeerAuth::default();
        auth.opened(1, Some(7));
        auth.opened(1, Some(8));
        auth.signal()();
        auth.collect_rejection();
        assert_eq!(auth.rejected(), Some(7));
        assert!(!auth.adopt(7));
        assert!(auth.adopt(8));

        auth.opened(2, Some(8));
        auth.signal()();
        auth.collect_rejection();
        assert_eq!(auth.rejected(), Some(8));
        auth.stop();
        assert_eq!(auth.rejected(), None);
    }
}
