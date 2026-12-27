//! Custom events on the workspace connections of an account.
//!
//! The server can send events that the document protocol does not handle. An app root
//! subscribes to them by name for each workspace connection of an account. It can answer an
//! event that waits for an acknowledgement, and it can send its own events on the connection of
//! one workspace. The events that the document protocol keeps never pass through here.
//!
//! No waker runs while this module holds a lock.

use std::{
    collections::{BTreeMap, VecDeque},
    future::{Future, poll_fn},
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};

use affine_store::AccountScope;
use serde_json::Value;

use super::{RemoteError, RemoteResult};

/// The most events that wait in one subscription. A newer event drops the oldest one.
pub const MAX_QUEUED_EVENTS: usize = 256;

/// The most sent events that wait in one link for the peer. A send above it fails at once.
pub const MAX_QUEUED_OUTBOUND_EMITS: usize = 256;

/// The most answers that wait in one link for the peer. Sent events never take their place.
pub const MAX_QUEUED_OUTBOUND_ACKS: usize = 512;

/// Tells if the document protocol keeps an event name. The protocol adapter supplies it.
pub type ReservedEvent = fn(&str) -> bool;

type Key = (AccountScope, String);
type OutboundWake = Arc<dyn Fn(u64) + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// One custom event that the server sent.
pub struct OpaqueEventMessage {
    pub event: String,
    pub payload: Value,
    /// The answer that the server waits for, or `None` when the server waits for none.
    pub ack: Option<OpaqueEventAck>,
}

/// The answer to one event. Only the first reply of all subscribers goes to the server.
pub struct OpaqueEventAck {
    link: Weak<LinkShared>,
    connection: u64,
    ack_id: u64,
    sent: Arc<AtomicBool>,
}

impl OpaqueEventAck {
    /// Queue the answer on the connection that received the event. Returns `false` when a
    /// subscriber answered before, that connection is not ready any more, or
    /// [`MAX_QUEUED_OUTBOUND_ACKS`] answers wait already.
    pub fn reply(self, payload: Value) -> bool {
        let Some(link) = self.link.upgrade() else {
            return false;
        };
        let mut state = lock(&link.state);
        if state.ready() != self.connection
            || state.queued(OutboundKind::Ack) == MAX_QUEUED_OUTBOUND_ACKS
            || self.sent.swap(true, Ordering::AcqRel)
        {
            return false;
        }
        state.outbox.push(OpaqueOutbound::Ack {
            connection: self.connection,
            ack_id: self.ack_id,
            payload,
        });
        true
    }
}

#[derive(Default)]
struct Inbox {
    messages: VecDeque<OpaqueEventMessage>,
    waker: Option<Waker>,
}

struct Subscriber {
    id: u64,
    key: Key,
    event: String,
    inbox: Arc<Mutex<Inbox>>,
}

#[derive(Default)]
struct HubState {
    next_id: u64,
    subscribers: Vec<Subscriber>,
    links: BTreeMap<Key, Weak<LinkShared>>,
    /// The tasks that wait for a connection of each workspace to become ready, by the ID of
    /// their [`OpaqueReady`].
    ready_waiters: BTreeMap<Key, BTreeMap<u64, Waker>>,
}

struct HubShared {
    reserved: ReservedEvent,
    state: Mutex<HubState>,
}

impl HubShared {
    fn link(&self, key: &Key) -> Option<Arc<LinkShared>> {
        lock(&self.state).links.get(key).and_then(Weak::upgrade)
    }
}

/// The custom events of all accounts of a host. Clones share the subscriptions and links.
#[derive(Clone)]
pub struct OpaqueEventHub {
    shared: Arc<HubShared>,
}

impl OpaqueEventHub {
    pub fn new(reserved: ReservedEvent) -> Self {
        Self {
            shared: Arc::new(HubShared {
                reserved,
                state: Mutex::default(),
            }),
        }
    }

    fn check_name(&self, event: &str) -> RemoteResult<()> {
        if event.is_empty() || (self.shared.reserved)(event) {
            return Err(RemoteError::Protocol(format!(
                "the event `{event}` is not a custom event"
            )));
        }
        Ok(())
    }

    /// Receive the events named `event` from the connection of one workspace of `scope`, until
    /// the subscription drops.
    pub fn subscribe(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
        event: &str,
    ) -> RemoteResult<OpaqueEventSubscription> {
        self.check_name(event)?;
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let mut state = lock(&self.shared.state);
        state.next_id += 1;
        let id = state.next_id;
        state.subscribers.push(Subscriber {
            id,
            key: (scope.clone(), workspace_id.to_owned()),
            event: event.to_owned(),
            inbox: inbox.clone(),
        });
        Ok(OpaqueEventSubscription {
            hub: Arc::downgrade(&self.shared),
            id,
            inbox,
        })
    }

    /// Send `event` on the connection of the workspace and wait for the answer of the server.
    /// It fails at once when that connection is not ready or [`MAX_QUEUED_OUTBOUND_EMITS`]
    /// sends wait already, and later when the connection drops or no answer comes before the
    /// ACK timeout.
    pub fn emit(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
        event: &str,
        payload: Value,
    ) -> OpaqueEmit {
        let slot = Arc::new(Mutex::new(ReplySlot::default()));
        let emit = OpaqueEmit { slot: slot.clone() };
        let reply = OpaqueReply { slot };
        if let Err(error) = self.check_name(event) {
            reply.resolve(Err(error));
            return emit;
        }
        let Some(link) = self.shared.link(&(scope.clone(), workspace_id.to_owned())) else {
            reply.resolve(Err(RemoteError::TransientNetwork));
            return emit;
        };
        let mut state = lock(&link.state);
        let connection = state.ready();
        let queued = state.queued(OutboundKind::Emit);
        if connection == 0 || queued == MAX_QUEUED_OUTBOUND_EMITS {
            drop(state);
            reply.resolve(Err(RemoteError::TransientNetwork));
            return emit;
        }
        state.outbox.push(OpaqueOutbound::Emit {
            event: event.to_owned(),
            payload,
            reply,
        });
        let wake = if queued == 0 {
            state.outbound_wake.clone()
        } else {
            None
        };
        drop(state);
        if let Some(wake) = wake {
            wake(connection);
        }
        emit
    }

    /// The ready connection of the workspace, or `None` while it has none. A new connection has
    /// a new number.
    pub fn ready_connection(&self, scope: &AccountScope, workspace_id: &str) -> Option<u64> {
        let link = self
            .shared
            .link(&(scope.clone(), workspace_id.to_owned()))?;
        let ready = lock(&link.state).ready();
        (ready != 0).then_some(ready)
    }

    /// Wait for a ready connection of the workspace other than `after`, for example to send the
    /// events of a new connection again after a reconnect.
    pub fn wait_ready(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
        after: Option<u64>,
    ) -> OpaqueReady {
        let mut state = lock(&self.shared.state);
        state.next_id += 1;
        OpaqueReady {
            hub: self.clone(),
            id: state.next_id,
            key: (scope.clone(), workspace_id.to_owned()),
            after,
        }
    }

    /// The link of the document peer of one workspace. The host gives it to the peer when it
    /// opens the replica. A new link of the same workspace closes the earlier one.
    pub fn link(&self, scope: &AccountScope, workspace_id: &str) -> OpaqueEventLink {
        let key = (scope.clone(), workspace_id.to_owned());
        let shared = Arc::new(LinkShared {
            hub: Arc::downgrade(&self.shared),
            key: key.clone(),
            state: Mutex::new(LinkState {
                peer_ready: 0,
                enabled: true,
                closed: false,
                outbox: Vec::new(),
                outbound_wake: None,
            }),
        });
        let replaced = lock(&self.shared.state)
            .links
            .insert(key, Arc::downgrade(&shared))
            .and_then(|old| old.upgrade());
        if let Some(old) = replaced {
            old.update(|state| state.closed = true);
        }
        OpaqueEventLink { shared }
    }

    pub fn subscriber_count(&self) -> usize {
        lock(&self.shared.state).subscribers.len()
    }
}

/// The events of one subscription. Dropping it ends the subscription at once.
pub struct OpaqueEventSubscription {
    hub: Weak<HubShared>,
    id: u64,
    inbox: Arc<Mutex<Inbox>>,
}

impl OpaqueEventSubscription {
    /// The oldest event that waits, if any.
    pub fn try_next(&self) -> Option<OpaqueEventMessage> {
        lock(&self.inbox).messages.pop_front()
    }

    pub fn poll_next(&self, cx: &mut Context<'_>) -> Poll<OpaqueEventMessage> {
        let mut inbox = lock(&self.inbox);
        match inbox.messages.pop_front() {
            Some(message) => Poll::Ready(message),
            None => {
                inbox.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }

    /// The next event. It waits while no event arrives.
    pub async fn next(&self) -> OpaqueEventMessage {
        poll_fn(|cx| self.poll_next(cx)).await
    }
}

impl Drop for OpaqueEventSubscription {
    fn drop(&mut self) {
        if let Some(hub) = self.hub.upgrade() {
            lock(&hub.state).subscribers.retain(|sub| sub.id != self.id);
        }
    }
}

/// A command that the document peer sends on its connection.
pub enum OpaqueOutbound {
    /// Answer the event `ack_id` of the connection `connection` of the peer.
    Ack {
        connection: u64,
        ack_id: u64,
        payload: Value,
    },
    /// Send an event and give the answer to `reply`.
    Emit {
        event: String,
        payload: Value,
        reply: OpaqueReply,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum OutboundKind {
    Ack,
    Emit,
}

struct LinkState {
    /// The ready connection that the peer reports, or `0`.
    peer_ready: u64,
    /// The host turns the link off while the replica does not sync.
    enabled: bool,
    /// A closed link never opens again.
    closed: bool,
    outbox: Vec<OpaqueOutbound>,
    outbound_wake: Option<OutboundWake>,
}

impl LinkState {
    fn queued(&self, kind: OutboundKind) -> usize {
        self.outbox
            .iter()
            .filter(|command| {
                kind == match command {
                    OpaqueOutbound::Ack { .. } => OutboundKind::Ack,
                    OpaqueOutbound::Emit { .. } => OutboundKind::Emit,
                }
            })
            .count()
    }

    fn ready(&self) -> u64 {
        if self.enabled && !self.closed {
            self.peer_ready
        } else {
            0
        }
    }
}

struct LinkShared {
    hub: Weak<HubShared>,
    key: Key,
    state: Mutex<LinkState>,
}

impl LinkShared {
    /// Change the state. When the link is not ready after the change, the waiting commands
    /// drop, so their sends fail. A change of the ready connection wakes the tasks that wait
    /// for this workspace.
    fn update(self: &Arc<Self>, change: impl FnOnce(&mut LinkState)) {
        let (changed, closed, dropped) = {
            let mut state = lock(&self.state);
            let before = state.ready();
            change(&mut state);
            let after = state.ready();
            let dropped = if after == 0 {
                std::mem::take(&mut state.outbox)
            } else {
                Vec::new()
            };
            (before != after, state.closed, dropped)
        };
        drop(dropped);
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        let wakers = {
            let mut state = lock(&hub.state);
            if closed
                && state
                    .links
                    .get(&self.key)
                    .is_some_and(|link| std::ptr::eq(link.as_ptr(), Arc::as_ptr(self)))
            {
                state.links.remove(&self.key);
            }
            if changed {
                state.ready_waiters.remove(&self.key).unwrap_or_default()
            } else {
                BTreeMap::new()
            }
        };
        wakers.into_values().for_each(Waker::wake);
    }
}

/// The side of the hub that one document peer holds. Dropping it closes the link.
pub struct OpaqueEventLink {
    shared: Arc<LinkShared>,
}

impl OpaqueEventLink {
    /// Set the host notification for the first queued emit in each batch.
    /// The callback gets the ready connection number and must only schedule work.
    pub fn with_outbound_wake(self, wake: impl Fn(u64) + Send + Sync + 'static) -> Self {
        lock(&self.shared.state).outbound_wake = Some(Arc::new(wake));
        self
    }

    /// Report the ready connection of the peer, or `0` when it has none.
    pub fn set_ready(&self, connection: u64) {
        self.shared.update(|state| state.peer_ready = connection);
    }

    /// The handle with which the host turns the link off and on, and closes it.
    pub fn guard(&self) -> OpaqueLinkGuard {
        OpaqueLinkGuard {
            shared: Arc::downgrade(&self.shared),
        }
    }

    /// Give an event of the ready connection `connection` to the subscribers of its workspace
    /// and name. Returns `false` when no subscriber takes it, so that nothing answers it.
    pub fn deliver(
        &self,
        connection: u64,
        event: &str,
        payload: Value,
        ack_id: Option<u64>,
    ) -> bool {
        let Some(hub) = self.shared.hub.upgrade() else {
            return false;
        };
        if event.is_empty()
            || (hub.reserved)(event)
            || connection == 0
            || lock(&self.shared.state).ready() != connection
        {
            return false;
        }
        let inboxes: Vec<_> = lock(&hub.state)
            .subscribers
            .iter()
            .filter(|sub| sub.key == self.shared.key && sub.event == event)
            .map(|sub| sub.inbox.clone())
            .collect();
        let sent = Arc::new(AtomicBool::new(false));
        for inbox in &inboxes {
            let waker = {
                let mut inbox = lock(inbox);
                if inbox.messages.len() == MAX_QUEUED_EVENTS {
                    inbox.messages.pop_front();
                }
                inbox.messages.push_back(OpaqueEventMessage {
                    event: event.to_owned(),
                    payload: payload.clone(),
                    ack: ack_id.map(|ack_id| OpaqueEventAck {
                        link: Arc::downgrade(&self.shared),
                        connection,
                        ack_id,
                        sent: sent.clone(),
                    }),
                });
                inbox.waker.take()
            };
            waker.into_iter().for_each(Waker::wake);
        }
        !inboxes.is_empty()
    }

    /// Take the commands that wait for the connection, in the order of their calls.
    pub fn take_outbound(&self) -> Vec<OpaqueOutbound> {
        std::mem::take(&mut lock(&self.shared.state).outbox)
    }
}

impl Drop for OpaqueEventLink {
    fn drop(&mut self) {
        self.shared.update(|state| state.closed = true);
    }
}

/// The host side of one link. Dropping it closes the link, also while something else still
/// holds the document peer.
pub struct OpaqueLinkGuard {
    shared: Weak<LinkShared>,
}

impl OpaqueLinkGuard {
    /// Set the outbound notification when the host attaches the replica to its worker.
    pub fn set_outbound_wake(&self, wake: impl Fn(u64) + Send + Sync + 'static) {
        if let Some(shared) = self.shared.upgrade() {
            lock(&shared.state).outbound_wake = Some(Arc::new(wake));
        }
    }

    /// Turn the link off while the replica does not sync, and on again. An off link takes no
    /// event and no command, and its waiting sends fail.
    pub fn set_enabled(&self, enabled: bool) {
        if let Some(shared) = self.shared.upgrade() {
            shared.update(|state| state.enabled = enabled);
        }
    }
}

impl Drop for OpaqueLinkGuard {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.update(|state| state.closed = true);
        }
    }
}

/// A ready connection of one workspace (see [`OpaqueEventHub::wait_ready`]). Dropping it
/// removes its waker from the hub.
pub struct OpaqueReady {
    hub: OpaqueEventHub,
    id: u64,
    key: Key,
    after: Option<u64>,
}

impl Future for OpaqueReady {
    type Output = u64;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<u64> {
        let mut hub = lock(&self.hub.shared.state);
        let ready = hub
            .links
            .get(&self.key)
            .and_then(Weak::upgrade)
            .map_or(0, |link| lock(&link.state).ready());
        if ready != 0 && Some(ready) != self.after {
            return Poll::Ready(ready);
        }
        let waiters = hub.ready_waiters.entry(self.key.clone()).or_default();
        match waiters.get_mut(&self.id) {
            Some(waker) => waker.clone_from(cx.waker()),
            None => {
                waiters.insert(self.id, cx.waker().clone());
            }
        }
        Poll::Pending
    }
}

impl Drop for OpaqueReady {
    fn drop(&mut self) {
        let removed = {
            let mut hub = lock(&self.hub.shared.state);
            let Some(waiters) = hub.ready_waiters.get_mut(&self.key) else {
                return;
            };
            let removed = waiters.remove(&self.id);
            if waiters.is_empty() {
                hub.ready_waiters.remove(&self.key);
            }
            removed
        };
        drop(removed);
    }
}

#[derive(Default)]
struct ReplySlot {
    result: Option<RemoteResult<Value>>,
    waker: Option<Waker>,
}

/// The sender of the answer to one sent event. Dropping it without an answer fails the send.
pub struct OpaqueReply {
    slot: Arc<Mutex<ReplySlot>>,
}

impl OpaqueReply {
    /// Whether nothing waits for the answer any more, so the event need not go out.
    pub fn is_cancelled(&self) -> bool {
        Arc::strong_count(&self.slot) == 1
    }

    pub fn resolve(self, result: RemoteResult<Value>) {
        self.set(result);
    }

    fn set(&self, result: RemoteResult<Value>) {
        let waker = {
            let mut slot = lock(&self.slot);
            if slot.result.is_some() {
                return;
            }
            slot.result = Some(result);
            slot.waker.take()
        };
        waker.into_iter().for_each(Waker::wake);
    }
}

impl Drop for OpaqueReply {
    fn drop(&mut self) {
        self.set(Err(RemoteError::TransientNetwork));
    }
}

/// The answer of the server to a sent event. It holds no borrow of the hub.
pub struct OpaqueEmit {
    slot: Arc<Mutex<ReplySlot>>,
}

impl Future for OpaqueEmit {
    type Output = RemoteResult<Value>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut slot = lock(&self.slot);
        match slot.result.take() {
            Some(result) => Poll::Ready(result),
            None => {
                slot.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::AtomicUsize,
        task::{Wake, Waker},
    };

    use affine_store::CanonicalOrigin;
    use serde_json::json;

    use super::*;

    fn scope(user: &str) -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: user.into(),
        }
    }

    fn hub() -> OpaqueEventHub {
        OpaqueEventHub::new(|name| name.starts_with("kept:"))
    }

    fn ready_link(
        hub: &OpaqueEventHub,
        user: &str,
        workspace: &str,
        connection: u64,
    ) -> OpaqueEventLink {
        let link = hub.link(&scope(user), workspace);
        link.set_ready(connection);
        link
    }

    #[derive(Default)]
    struct CountWake(AtomicUsize);

    impl Wake for CountWake {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn poll<F: Future + Unpin>(future: &mut F, waker: &Waker) -> Poll<F::Output> {
        Pin::new(future).poll(&mut Context::from_waker(waker))
    }

    fn noop<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
        poll(future, Waker::noop())
    }

    fn acks(link: &OpaqueEventLink) -> Vec<(u64, u64, Value)> {
        link.take_outbound()
            .into_iter()
            .map(|command| match command {
                OpaqueOutbound::Ack {
                    connection,
                    ack_id,
                    payload,
                } => (connection, ack_id, payload),
                OpaqueOutbound::Emit { .. } => panic!("an emit"),
            })
            .collect()
    }

    fn emits(link: &OpaqueEventLink) -> Vec<(String, Value, OpaqueReply)> {
        link.take_outbound()
            .into_iter()
            .map(|command| match command {
                OpaqueOutbound::Emit {
                    event,
                    payload,
                    reply,
                } => (event, payload, reply),
                OpaqueOutbound::Ack { .. } => panic!("an ack"),
            })
            .collect()
    }

    #[test]
    fn one_outbound_wake_per_batch_can_read_the_ready_connection() {
        let hub = hub();
        let (send, wakes) = std::sync::mpsc::channel();
        let link = hub.link(&scope("a"), "ws").with_outbound_wake({
            let hub = hub.clone();
            move |connection| {
                assert_eq!(hub.ready_connection(&scope("a"), "ws"), Some(connection));
                send.send(connection).unwrap();
            }
        });
        link.set_ready(7);

        for batch in [1..=3, 4..=6] {
            let pending: Vec<_> = batch
                .clone()
                .map(|value| hub.emit(&scope("a"), "ws", "custom", json!(value)))
                .collect();
            assert_eq!(wakes.try_recv(), Ok(7));
            assert!(wakes.try_recv().is_err());
            assert_eq!(
                emits(&link)
                    .into_iter()
                    .map(|(_, value, _)| value)
                    .collect::<Vec<_>>(),
                batch.map(|value| json!(value)).collect::<Vec<_>>()
            );
            drop(pending);
        }
    }

    #[test]
    fn first_reply_of_all_subscribers_queues_one_ack_on_the_receiving_connection() {
        let hub = hub();
        let link = ready_link(&hub, "alice", "ws", 3);
        let subs = [
            hub.subscribe(&scope("alice"), "ws", "custom").unwrap(),
            hub.subscribe(&scope("alice"), "ws", "custom").unwrap(),
        ];
        assert!(link.deliver(3, "custom", json!({"n": 1}), Some(7)));
        assert!(link.deliver(3, "custom", json!({"n": 2}), Some(8)));
        let mut first = Vec::new();
        let mut second = Vec::new();
        for sub in &subs {
            let Poll::Ready(message) = noop(&mut Box::pin(sub.next())) else {
                panic!("the event waits");
            };
            assert_eq!(
                (message.event.as_str(), message.payload),
                ("custom", json!({"n": 1}))
            );
            first.push(message.ack.expect("the server waits"));
            second.push(sub.try_next().unwrap().ack.unwrap());
        }
        let mut replies = first.into_iter();
        assert!(replies.next().unwrap().reply(json!("ok")));
        assert!(!replies.next().unwrap().reply(json!("again")));
        assert_eq!(acks(&link), vec![(3, 7, json!("ok"))]);
        // An answer to an event of an earlier connection goes nowhere.
        link.set_ready(4);
        assert!(!second.pop().unwrap().reply(json!("late")));
        assert!(acks(&link).is_empty());
        assert!(link.deliver(4, "custom", json!(null), None));
        assert!(subs[0].try_next().unwrap().ack.is_none());
    }

    #[test]
    fn subscriptions_take_only_their_account_workspace_and_name_and_end_when_dropped() {
        let hub = hub();
        let alice = ready_link(&hub, "alice", "ws", 1);
        let other = ready_link(&hub, "alice", "other", 1);
        let bob = ready_link(&hub, "bob", "ws", 1);
        let sub = hub.subscribe(&scope("alice"), "ws", "custom").unwrap();
        for (link, connection, event, delivered) in [
            (&bob, 1, "custom", false),
            (&other, 1, "custom", false),
            (&alice, 1, "different", false),
            (&alice, 1, "kept:custom", false),
            (&alice, 2, "custom", false),
            (&alice, 1, "custom", true),
        ] {
            assert_eq!(
                link.deliver(connection, event, json!(event), None),
                delivered
            );
        }
        assert_eq!(sub.try_next().unwrap().payload, json!("custom"));
        assert!(sub.try_next().is_none());
        drop(sub);
        assert_eq!(hub.subscriber_count(), 0);
        assert!(!alice.deliver(1, "custom", json!(1), None));
    }

    #[test]
    fn a_full_subscription_drops_its_oldest_event_and_wakes_its_task_once() {
        let hub = hub();
        let link = ready_link(&hub, "alice", "ws", 1);
        let sub = hub.subscribe(&scope("alice"), "ws", "custom").unwrap();
        let woken = Arc::new(CountWake::default());
        let waker = Waker::from(woken.clone());
        assert!(sub.poll_next(&mut Context::from_waker(&waker)).is_pending());
        for n in 0..=MAX_QUEUED_EVENTS {
            assert!(link.deliver(1, "custom", json!(n), None));
        }
        assert_eq!(woken.0.load(Ordering::SeqCst), 1);
        let payloads: Vec<_> = std::iter::from_fn(|| sub.try_next())
            .map(|m| m.payload)
            .collect();
        assert_eq!(payloads.len(), MAX_QUEUED_EVENTS);
        assert_eq!(payloads.first(), Some(&json!(1)));
    }

    #[test]
    fn reserved_and_empty_names_are_refused() {
        let hub = hub();
        let _link = ready_link(&hub, "alice", "ws", 1);
        for name in ["", "kept:update"] {
            assert!(hub.subscribe(&scope("alice"), "ws", name).is_err());
            let mut emit = hub.emit(&scope("alice"), "ws", name, json!(null));
            assert!(matches!(
                noop(&mut emit),
                Poll::Ready(Err(RemoteError::Protocol(_)))
            ));
        }
        assert_eq!(hub.subscriber_count(), 0);
    }

    #[test]
    fn emit_needs_a_ready_connection_and_fails_when_it_goes_or_nobody_answers() {
        let hub = hub();
        let failed = Poll::Ready(Err(RemoteError::TransientNetwork));
        assert_eq!(
            noop(&mut hub.emit(&scope("alice"), "ws", "custom", json!(1))),
            failed
        );
        let link = hub.link(&scope("alice"), "ws");
        assert_eq!(
            noop(&mut hub.emit(&scope("alice"), "ws", "custom", json!(1))),
            failed
        );
        link.set_ready(1);
        let mut answered = hub.emit(&scope("alice"), "ws", "custom", json!(1));
        let cancelled = hub.emit(&scope("alice"), "ws", "custom", json!(2));
        drop(cancelled);
        assert!(noop(&mut answered).is_pending());
        let mut sent = emits(&link).into_iter();
        let (event, payload, reply) = sent.next().unwrap();
        assert_eq!((event.as_str(), payload), ("custom", json!(1)));
        assert!(!reply.is_cancelled());
        assert!(sent.next().unwrap().2.is_cancelled());
        reply.resolve(Ok(json!("done")));
        assert_eq!(noop(&mut answered), Poll::Ready(Ok(json!("done"))));
        // A connection that stops fails the sends that wait for it.
        let mut waiting = hub.emit(&scope("alice"), "ws", "custom", json!(3));
        link.set_ready(0);
        assert_eq!(noop(&mut waiting), failed);
        assert!(link.take_outbound().is_empty());
    }

    #[test]
    fn full_outbound_emits_fail_at_once_and_leave_room_for_acks_up_to_their_own_limit() {
        let hub = hub();
        let alice = scope("alice");
        let link = ready_link(&hub, "alice", "ws", 1);
        let sub = hub.subscribe(&alice, "ws", "custom").unwrap();
        let mut queued: Vec<_> = (0..MAX_QUEUED_OUTBOUND_EMITS)
            .map(|n| hub.emit(&alice, "ws", "custom", json!(n)))
            .collect();
        assert!(queued.iter_mut().all(|emit| noop(emit).is_pending()));
        assert_eq!(
            noop(&mut hub.emit(&alice, "ws", "custom", json!("over"))),
            Poll::Ready(Err(RemoteError::TransientNetwork))
        );
        // The full emits take no room from the answers, which have a limit of their own.
        let replies: Vec<_> = (0..=MAX_QUEUED_OUTBOUND_ACKS as u64)
            .map(|ack_id| {
                assert!(link.deliver(1, "custom", json!(ack_id), Some(ack_id)));
                sub.try_next().unwrap().ack.unwrap().reply(json!(ack_id))
            })
            .collect();
        assert!(replies[..MAX_QUEUED_OUTBOUND_ACKS].iter().all(|sent| *sent));
        assert!(!replies[MAX_QUEUED_OUTBOUND_ACKS]);
        let (acks, emits) = link
            .take_outbound()
            .into_iter()
            .partition::<Vec<_>, _>(|command| matches!(command, OpaqueOutbound::Ack { .. }));
        assert_eq!(
            (acks.len(), emits.len()),
            (MAX_QUEUED_OUTBOUND_ACKS, MAX_QUEUED_OUTBOUND_EMITS)
        );
        // The peer took the commands, so a new send waits again.
        assert!(noop(&mut hub.emit(&alice, "ws", "custom", json!("next"))).is_pending());
    }

    #[test]
    fn ready_waiters_wake_only_their_workspace_and_leave_the_hub_when_dropped() {
        let hub = hub();
        let alice = scope("alice");
        let waiters = |hub: &OpaqueEventHub| -> Vec<(String, usize)> {
            lock(&hub.shared.state)
                .ready_waiters
                .iter()
                .map(|((_, workspace), wakers)| (workspace.clone(), wakers.len()))
                .collect()
        };
        let woken: [Arc<CountWake>; 2] = Default::default();
        let wakers = woken.clone().map(Waker::from);
        let mut first = hub.wait_ready(&alice, "first", None);
        let mut second = hub.wait_ready(&alice, "second", None);
        let mut abandoned = hub.wait_ready(&alice, "first", None);
        for _ in 0..2 {
            assert!(poll(&mut first, &wakers[0]).is_pending());
        }
        assert!(poll(&mut second, &wakers[1]).is_pending());
        assert!(poll(&mut abandoned, &wakers[0]).is_pending());
        assert_eq!(waiters(&hub), [("first".into(), 2), ("second".into(), 1)]);
        drop(abandoned);
        assert_eq!(waiters(&hub), [("first".into(), 1), ("second".into(), 1)]);

        let _link = ready_link(&hub, "alice", "first", 1);
        let counts = woken.each_ref().map(|count| count.0.load(Ordering::SeqCst));
        assert_eq!(counts, [1, 0]);
        assert_eq!(waiters(&hub), [("second".into(), 1)]);
        assert_eq!(poll(&mut first, &wakers[0]), Poll::Ready(1));
        drop(first);
        drop(second);
        assert!(waiters(&hub).is_empty());
    }

    #[test]
    fn a_new_link_or_its_guard_closes_the_old_link_and_wait_ready_sees_each_connection() {
        let hub = hub();
        let alice = scope("alice");
        let mut first_ready = hub.wait_ready(&alice, "ws", None);
        assert!(noop(&mut first_ready).is_pending());
        let old = ready_link(&hub, "alice", "ws", 1);
        assert_eq!(noop(&mut first_ready), Poll::Ready(1));
        let mut waiting = hub.emit(&alice, "ws", "custom", json!(1));
        let mut next_ready = hub.wait_ready(&alice, "ws", Some(1));
        assert!(noop(&mut next_ready).is_pending());

        // A new link of the workspace closes the old one, so its sends fail at once.
        let link = hub.link(&alice, "ws");
        assert_eq!(
            noop(&mut waiting),
            Poll::Ready(Err(RemoteError::TransientNetwork))
        );
        assert!(!old.deliver(1, "custom", json!(1), None));
        assert_eq!(hub.ready_connection(&alice, "ws"), None);
        link.set_ready(2);
        assert_eq!(noop(&mut next_ready), Poll::Ready(2));

        // The host turns the link off and on, and its guard closes it for good.
        let guard = link.guard();
        guard.set_enabled(false);
        assert_eq!(hub.ready_connection(&alice, "ws"), None);
        assert!(noop(&mut hub.emit(&alice, "ws", "custom", json!(1))).is_ready());
        guard.set_enabled(true);
        assert_eq!(hub.ready_connection(&alice, "ws"), Some(2));
        drop(guard);
        link.set_ready(3);
        assert_eq!(hub.ready_connection(&alice, "ws"), None);
        assert!(link.take_outbound().is_empty());
    }
}
