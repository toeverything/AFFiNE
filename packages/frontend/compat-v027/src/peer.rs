//! Translate typed document addresses and events at the transport boundary.

use affine_client::{
    ClientResult, WorkspaceSession,
    auth::ConnectionAuth,
    remote::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteError, RemoteResult},
};
use affine_store::{
    AccountScope, CanonicalOrigin, CommitReceipt, DocAddress, DocDiff, DocRoute, IdConverter,
    LocalSeq, PeerOperation, PeerSyncEvent, PeerSyncState, PushIntent, SpaceKind, StoreError,
    UserspaceResource,
};

use crate::{
    api_client::HEADER_AFFINE_VERSION,
    sync::{
        DEFAULT_CLIENT_VERSION, DocLifecycleAction, EngineIoOutput, PushDocIntent,
        SPACE_DELETE_DOC, SPACE_DOC_LIFECYCLE, SPACE_JOIN_BATCH, SPACE_LOAD_DOC,
        SPACE_LOAD_DOC_TIMESTAMPS, SPACE_PUSH_DOC_UPDATE, SocketAuthMode, SpaceSyncConfig,
        SpaceSyncEngine, SpaceSyncEvent, SpaceSyncOutbound, SpaceSyncState, SpaceType,
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncProtocol {
    V1,
    V2,
}

pub struct LegacyDocumentPeer {
    scope: AccountScope,
    space: SpaceKind,
    engine: SpaceSyncEngine,
    signed_out: bool,
    protocol: SyncProtocol,
    connection_epoch: u64,
    connection_active: bool,
}

impl LegacyDocumentPeer {
    pub fn new(scope: AccountScope, space: SpaceKind, converter: IdConverter) -> Self {
        Self::with_protocol(scope, space, converter, SyncProtocol::V1)
    }

    pub fn with_protocol(
        scope: AccountScope,
        space: SpaceKind,
        converter: IdConverter,
        protocol: SyncProtocol,
    ) -> Self {
        let (space_type, id) = match &space {
            SpaceKind::Workspace(id) => (SpaceType::Workspace, id),
            SpaceKind::Userspace(id) => (SpaceType::Userspace, id),
        };
        let mut config = SpaceSyncConfig::workspace(id, false);
        config.space_type = space_type;
        config.protocol_version = match protocol {
            SyncProtocol::V1 => 1,
            SyncProtocol::V2 => 2,
        };
        config.account_id = Some(scope.user_id.clone());
        Self {
            scope,
            space,
            engine: SpaceSyncEngine::new(config, converter),
            signed_out: false,
            protocol,
            connection_epoch: 0,
            connection_active: false,
        }
    }

    /// Attach the adapter to an existing workspace without changing its local documents.
    pub fn bind_workspace(session: &mut WorkspaceSession) -> ClientResult<()> {
        if session.document_peer().is_some() {
            return Ok(());
        }
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(session.auth().base_url())?,
            user_id: session
                .directory()
                .lock_directory()
                .db()
                .user_id()
                .to_owned(),
        };
        let id = session.space_id().to_owned();
        session.bind_document_peer(Box::new(Self::new(
            scope,
            SpaceKind::Workspace(id.clone()),
            IdConverter::new(id),
        )))
    }

    pub fn engine(&self) -> &SpaceSyncEngine {
        &self.engine
    }

    /// Read the connection epoch after the host gets an open action.
    pub fn connection_epoch(&self) -> u64 {
        self.connection_epoch
    }

    /// The host passes transport callbacks with the epoch from their open action.
    pub fn on_connection_input(
        &mut self,
        epoch: u64,
        input: PeerInput<'_>,
        now_ms: i64,
    ) -> RemoteResult<()> {
        if self.connection_active && self.connection_epoch == epoch {
            self.on_input(input, now_ms)?;
        }
        Ok(())
    }

    pub fn apply_lifecycle(
        &mut self,
        address: &DocAddress,
        action: DocLifecycleAction,
        now_ms: i64,
    ) -> RemoteResult<()> {
        let id = self.local_id(address)?;
        if !matches!(address.route, DocRoute::Workspace { .. }) {
            return Err(RemoteError::PermissionRevoked);
        }
        self.engine
            .apply_doc_lifecycle(&id, action, now_ms)
            .map(|_| ())
            .map_err(convert_error)
    }

    fn local_id(&self, address: &DocAddress) -> RemoteResult<String> {
        if address.scope != self.scope {
            return Err(RemoteError::PermissionRevoked);
        }
        match (&self.space, &address.route) {
            (SpaceKind::Workspace(id), DocRoute::Workspace { .. }) => address
                .workspace_storage_key(&self.scope, id)
                .ok_or(RemoteError::PermissionRevoked),
            (
                SpaceKind::Userspace(expected),
                DocRoute::Userspace {
                    id,
                    resource: UserspaceResource::EditorSetting,
                },
            ) if id == expected && id == &self.scope.user_id => Ok("editorSetting".into()),
            _ => Err(RemoteError::PermissionRevoked),
        }
    }

    fn address(&self, local_id: String) -> Option<DocAddress> {
        let route = match &self.space {
            SpaceKind::Workspace(id) => {
                return DocAddress::from_workspace_storage_key(self.scope.clone(), id, &local_id);
            }
            SpaceKind::Userspace(id) => {
                if local_id != "editorSetting" || id != &self.scope.user_id {
                    return None;
                }
                DocRoute::Userspace {
                    id: id.clone(),
                    resource: UserspaceResource::EditorSetting,
                }
            }
        };
        Some(DocAddress {
            scope: self.scope.clone(),
            route,
        })
    }

    fn convert_event(&self, event: SpaceSyncEvent) -> Option<PeerSyncEvent> {
        Some(match event {
            SpaceSyncEvent::Joined { .. } => PeerSyncEvent::Ready,
            SpaceSyncEvent::DocsJoined { doc_ids } => PeerSyncEvent::Subscribed {
                addresses: doc_ids
                    .into_iter()
                    .filter_map(|id| self.address(id))
                    .collect(),
            },
            SpaceSyncEvent::DocLoaded {
                doc_id,
                missing,
                state,
                timestamp,
            } => PeerSyncEvent::Loaded {
                address: self.address(doc_id)?,
                diff: DocDiff {
                    state_vector_v1: state,
                    update_v1: missing,
                },
                timestamp_ms: timestamp,
            },
            SpaceSyncEvent::DocNotFound { doc_id } => PeerSyncEvent::Missing {
                address: self.address(doc_id)?,
            },
            SpaceSyncEvent::DocUpdatePushed {
                doc_id,
                local_seq,
                timestamp,
                ..
            } => PeerSyncEvent::Committed {
                receipt: CommitReceipt {
                    address: self.address(doc_id)?,
                    seq: LocalSeq(local_seq?),
                },
                timestamp_ms: timestamp,
            },
            SpaceSyncEvent::DocTimestampsLoaded { timestamps } => PeerSyncEvent::Inventory {
                timestamps: timestamps
                    .into_iter()
                    .filter_map(|(id, time)| self.address(id).map(|address| (address, time)))
                    .collect(),
            },
            SpaceSyncEvent::DocDeleted { doc_id } => PeerSyncEvent::Deleted {
                addresses: vec![self.address(doc_id)?],
            },
            SpaceSyncEvent::DocLifecycleApplied {
                doc_id,
                lifecycle: DocLifecycleAction::Delete,
                deleted_doc_ids,
                ..
            } => {
                let converter = self.engine.id_converter();
                let mut seen = std::collections::BTreeSet::new();
                let addresses = std::iter::once(doc_id)
                    .chain(
                        deleted_doc_ids
                            .into_iter()
                            .flatten()
                            .map(|id| converter.local_storage_key(&id)),
                    )
                    .filter(|id| seen.insert(id.clone()))
                    .filter_map(|id| self.address(id))
                    .collect();
                PeerSyncEvent::Deleted { addresses }
            }
            SpaceSyncEvent::DocLifecycleApplied { .. } => PeerSyncEvent::Invalidated {
                inventory_changed: true,
            },
            SpaceSyncEvent::RemoteDocUpdates {
                doc_id,
                updates,
                timestamp,
                ..
            } => PeerSyncEvent::Updated {
                address: self.address(doc_id)?,
                updates_v1: updates,
                timestamp_ms: timestamp,
            },
            SpaceSyncEvent::DocInvalidated {
                inventory_changed, ..
            } => PeerSyncEvent::Invalidated { inventory_changed },
            SpaceSyncEvent::AwarenessRequested { doc_id } => PeerSyncEvent::AwarenessRequested {
                address: self.address(doc_id)?,
            },
            SpaceSyncEvent::Awareness { doc_id, update_v1 } => PeerSyncEvent::Awareness {
                address: self.address(doc_id)?,
                update_v1,
            },
            SpaceSyncEvent::AuthRequired { doc_id, .. } => PeerSyncEvent::AuthRequired {
                address: doc_id.and_then(|id| self.address(id)),
            },
            SpaceSyncEvent::PermissionRevoked { doc_id, .. } => PeerSyncEvent::PermissionRevoked {
                address: doc_id.and_then(|id| self.address(id)),
            },
            SpaceSyncEvent::RequestFailed {
                op, doc_id, reason, ..
            } => PeerSyncEvent::RequestFailed {
                reason,
                operation: match op {
                    SPACE_LOAD_DOC => PeerOperation::Load,
                    SPACE_JOIN_BATCH => PeerOperation::Subscribe,
                    SPACE_LOAD_DOC_TIMESTAMPS => PeerOperation::InspectInventory,
                    SPACE_DELETE_DOC | SPACE_DOC_LIFECYCLE => PeerOperation::Delete,
                    SPACE_PUSH_DOC_UPDATE => PeerOperation::Push,
                    _ => PeerOperation::Connect,
                },
                address: doc_id.and_then(|id| self.address(id)),
            },
            SpaceSyncEvent::Disconnected { .. } => PeerSyncEvent::Disconnected,
        })
    }
}

fn convert_error(err: StoreError) -> RemoteError {
    match err {
        StoreError::PermissionRevoked { .. } => RemoteError::PermissionRevoked,
        other => RemoteError::Protocol(other.to_string()),
    }
}

impl DocumentPeer for LegacyDocumentPeer {
    fn state(&self) -> PeerSyncState {
        match self.engine.state() {
            SpaceSyncState::Offline => PeerSyncState::Offline,
            SpaceSyncState::Connecting | SpaceSyncState::Joining => PeerSyncState::Connecting,
            SpaceSyncState::Ready => PeerSyncState::Ready,
            SpaceSyncState::ReconnectScheduled { next_attempt_at_ms } => {
                PeerSyncState::ReconnectScheduled { next_attempt_at_ms }
            }
            SpaceSyncState::AuthRequired => PeerSyncState::AuthRequired,
            SpaceSyncState::PermissionRevoked => PeerSyncState::PermissionRevoked,
        }
    }

    fn pending_pushes(&self) -> usize {
        self.engine.pending_pushes()
    }

    fn load(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
        let id = self.local_id(&address)?;
        self.engine
            .load_doc(&id, None, now_ms)
            .map(|_| ())
            .map_err(convert_error)
    }

    fn diff(
        &mut self,
        address: DocAddress,
        state_vector_v1: Vec<u8>,
        now_ms: i64,
    ) -> RemoteResult<()> {
        let id = self.local_id(&address)?;
        self.engine
            .load_doc(&id, Some(&state_vector_v1), now_ms)
            .map(|_| ())
            .map_err(convert_error)
    }

    fn push(&mut self, update: PushUpdate, now_ms: i64) -> RemoteResult<()> {
        let id = self.local_id(&update.address)?;
        let intent = match update.intent {
            PushIntent::Create => PushDocIntent::Create,
            PushIntent::Update => PushDocIntent::Update,
        };
        self.engine
            .push_doc_update_with_seq(id, update.update_v1, intent, Some(update.seq.0), now_ms)
            .map_err(convert_error)
    }

    fn subscribe(&mut self, addresses: &[DocAddress], now_ms: i64) -> RemoteResult<()> {
        let ids = addresses
            .iter()
            .map(|address| self.local_id(address))
            .collect::<RemoteResult<Vec<_>>>()?;
        let ids = ids.iter().map(String::as_str).collect::<Vec<_>>();
        self.engine
            .join_docs(&ids, now_ms)
            .map(|_| ())
            .map_err(convert_error)
    }

    fn unsubscribe(&mut self, addresses: &[DocAddress], now_ms: i64) -> RemoteResult<()> {
        let ids = addresses
            .iter()
            .map(|address| self.local_id(address))
            .collect::<RemoteResult<Vec<_>>>()?;
        self.engine.leave_docs(&ids, now_ms).map_err(convert_error)
    }

    fn delete(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
        let id = self.local_id(&address)?;
        if self.protocol == SyncProtocol::V2 && matches!(address.route, DocRoute::Workspace { .. })
        {
            return self.apply_lifecycle(&address, DocLifecycleAction::Delete, now_ms);
        }
        self.engine
            .delete_doc(&id, now_ms)
            .map(|_| ())
            .map_err(convert_error)
    }

    fn discard(&mut self, address: &DocAddress) {
        if let Ok(id) = self.local_id(address) {
            self.engine.discard_offline_writes_for_doc(&id);
        }
    }

    fn request_inventory(&mut self, now_ms: i64) -> RemoteResult<()> {
        self.engine
            .load_doc_timestamps(None, now_ms)
            .map(|_| ())
            .map_err(convert_error)
    }

    fn request_awareness(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
        let id = self.local_id(&address)?;
        self.engine
            .request_awareness(&id, now_ms)
            .map_err(convert_error)
    }

    fn publish_awareness(
        &mut self,
        address: DocAddress,
        update_v1: Vec<u8>,
        now_ms: i64,
    ) -> RemoteResult<()> {
        let id = self.local_id(&address)?;
        self.engine
            .publish_awareness(&id, &update_v1, now_ms)
            .map_err(convert_error)
    }

    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        self.engine
            .drain_events()
            .into_iter()
            .filter_map(|event| self.convert_event(event))
            .collect()
    }

    fn on_input(&mut self, input: PeerInput<'_>, now_ms: i64) -> RemoteResult<()> {
        match input {
            PeerInput::Connect(auth) | PeerInput::CredentialsChanged(auth) => {
                if matches!(auth, ConnectionAuth::SignedOut) {
                    self.signed_out = true;
                    self.connection_active = false;
                    self.engine.set_auth_mode(SocketAuthMode::Unauthenticated);
                    self.engine.drain_outbound();
                    self.engine.disconnect(now_ms);
                    if matches!(input, PeerInput::Connect(_)) {
                        return Err(RemoteError::SessionExpired);
                    }
                    return Ok(());
                }
                self.signed_out = false;
                let mode = match auth {
                    ConnectionAuth::Browser => SocketAuthMode::WebCookie,
                    ConnectionAuth::Native(Some(token)) => SocketAuthMode::NativeJwt {
                        token: token.to_owned(),
                    },
                    ConnectionAuth::Native(None) | ConnectionAuth::SignedOut => {
                        SocketAuthMode::Unauthenticated
                    }
                };
                let state = self.engine.state();
                if state == SpaceSyncState::AuthRequired
                    && matches!(input, PeerInput::CredentialsChanged(_))
                {
                    self.engine
                        .resume_with_auth(Some(self.scope.user_id.clone()), mode, now_ms);
                } else {
                    self.engine.set_auth_mode(mode);
                    if matches!(input, PeerInput::Connect(_))
                        && matches!(
                            state,
                            SpaceSyncState::Offline | SpaceSyncState::ReconnectScheduled { .. }
                        )
                    {
                        self.engine.connect(now_ms);
                    }
                }
            }
            _ if self.signed_out => {}
            PeerInput::Opened => self.engine.on_ws_open(now_ms),
            PeerInput::Text(frame) => self
                .engine
                .on_ws_text(frame, now_ms)
                .map_err(convert_error)?,
            PeerInput::Binary(bytes) => self
                .engine
                .on_ws_binary(bytes.to_vec(), now_ms)
                .map_err(convert_error)?,
            PeerInput::TransportLost(_) if !self.connection_active => {}
            PeerInput::TransportLost(reason) => {
                self.connection_active = false;
                // Frames from the old connection must not escape after a reconnect.
                self.engine.drain_outbound();
                self.engine.on_ws_error(reason, now_ms);
            }

            PeerInput::Tick => self.engine.on_tick(now_ms).map_err(convert_error)?,
        }
        Ok(())
    }

    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        while let Some(item) = self.engine.pop_outbound() {
            if let SpaceSyncOutbound::Transport(output) = item
                && let Some(action) = self.transport_action(output)
            {
                return Some(action);
            }
        }
        None
    }
}

impl LegacyDocumentPeer {
    fn transport_action(&mut self, output: EngineIoOutput) -> Option<PeerTransportAction> {
        Some(match output {
            EngineIoOutput::OpenWebsocket { .. } => {
                self.connection_epoch = self.connection_epoch.checked_add(1)?;
                self.connection_active = true;
                let mut headers = vec![(
                    HEADER_AFFINE_VERSION.to_owned(),
                    DEFAULT_CLIENT_VERSION.to_owned(),
                )];
                if let SocketAuthMode::NativeJwt { token } = self.engine.auth_mode() {
                    headers.push(("authorization".into(), format!("Bearer {token}")));
                }
                PeerTransportAction::Open { headers }
            }
            EngineIoOutput::SendWsText(text) => PeerTransportAction::SendText(text),
            EngineIoOutput::SendWsBinary(bytes) => PeerTransportAction::SendBinary(bytes),
            EngineIoOutput::CloseTransport => {
                self.connection_active = false;
                PeerTransportAction::Close
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use affine_store::{PeerFailureReason, WorkspaceResource, WorkspaceTableKind};
    use serde_json::{Value, json};

    #[test]
    fn routes_favorites_to_workspace_and_editor_settings_to_own_userspace() {
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://example.com").unwrap(),
            user_id: "same".into(),
        };
        let favorite = DocAddress {
            scope: scope.clone(),
            route: DocRoute::Workspace {
                id: "same".into(),
                resource: WorkspaceResource::UserFavorite,
            },
        };
        let setting = DocAddress {
            scope: scope.clone(),
            route: DocRoute::Userspace {
                id: "same".into(),
                resource: UserspaceResource::EditorSetting,
            },
        };
        let workspace_settings = DocAddress {
            scope: scope.clone(),
            route: DocRoute::Workspace {
                id: "same".into(),
                resource: WorkspaceResource::Table(WorkspaceTableKind::UserSettings),
            },
        };
        let workspace =
            LegacyDocumentPeer::new(scope.clone(), favorite.space(), IdConverter::new("same"));
        let userspace = LegacyDocumentPeer::new(scope, setting.space(), IdConverter::new("same"));
        for (peer, address, id, wire) in [
            (
                &workspace,
                &favorite,
                "userdata$same$favorite",
                "userdata$same$same$favorite",
            ),
            (
                &workspace,
                &workspace_settings,
                "userdata$same$settings",
                "userdata$same$same$settings",
            ),
            (&userspace, &setting, "editorSetting", "editorSetting"),
        ] {
            assert_eq!(peer.local_id(address).as_deref(), Ok(id));
            assert_eq!(peer.engine.id_converter().legacy_storage_key(id), wire);
            assert_eq!(peer.address(id.into()).as_ref(), Some(address));
        }
        assert_eq!(
            workspace.local_id(&setting),
            Err(RemoteError::PermissionRevoked)
        );
        assert_eq!(
            userspace.local_id(&favorite),
            Err(RemoteError::PermissionRevoked)
        );
        let mut foreign_setting = setting;
        foreign_setting.scope.user_id = "another".into();
        assert_eq!(
            userspace.local_id(&foreign_setting),
            Err(RemoteError::PermissionRevoked)
        );
    }

    fn start(peer: &mut LegacyDocumentPeer, time: i64) {
        peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), time)
            .unwrap();
        assert!(matches!(
            peer.next_transport_action(),
            Some(PeerTransportAction::Open { .. })
        ));
        peer.on_input(PeerInput::Opened, time + 1).unwrap();
        feed(
            peer,
            r#"0{"sid":"eio","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
            time + 2,
        );
        assert!(
            matches!(peer.next_transport_action(), Some(PeerTransportAction::SendText(frame)) if frame == "40{}")
        );
        feed(peer, r#"40{"sid":"socket"}"#, time + 3);
    }

    fn feed(peer: &mut LegacyDocumentPeer, frame: &str, time: i64) {
        peer.on_input(PeerInput::Text(frame), time).unwrap();
    }

    fn next_request(peer: &mut LegacyDocumentPeer, event: &str) -> (u64, Value) {
        while let Some(action) = peer.next_transport_action() {
            if let PeerTransportAction::SendText(text) = action
                && let Some((prefix, body)) =
                    text.strip_prefix("42").and_then(|s| s.split_once('['))
            {
                let data: Value = serde_json::from_str(&format!("[{body}")).unwrap();
                if data[0] == event {
                    return (prefix.parse().unwrap_or_default(), data[1].clone());
                }
            }
        }
        panic!("no {event} request");
    }

    fn ack(peer: &mut LegacyDocumentPeer, request: u64, body: Value, time: i64) {
        feed(peer, &format!("43{request}[{body}]"), time);
    }

    fn joined(peer: &mut LegacyDocumentPeer, request: u64, time: i64) {
        ack(
            peer,
            request,
            json!({
                "data": { "success": true, "clientId": "client", "protocolVersion": 1 }
            }),
            time,
        );
    }

    fn scope() -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse("https://example.com").unwrap(),
            user_id: "account".into(),
        }
    }

    #[test]
    fn userspace_joins_without_root_and_late_subscription_ack_cannot_revive_awareness() {
        let id = "account";
        let setting = DocAddress {
            scope: scope(),
            route: DocRoute::Userspace {
                id: id.into(),
                resource: UserspaceResource::EditorSetting,
            },
        };
        let mut peer = LegacyDocumentPeer::new(scope(), setting.space(), IdConverter::new(id));
        start(&mut peer, 100);
        let (initial, join) = next_request(&mut peer, SPACE_JOIN_BATCH);
        assert_eq!(
            join["spaces"],
            json!([{ "spaceType": "userspace", "spaceId": id }])
        );
        joined(&mut peer, initial, 110);
        assert!(peer.engine.joined_wire_doc_ids().is_empty());
        assert_eq!(peer.drain_events(), vec![PeerSyncEvent::Ready]);
        peer.subscribe(std::slice::from_ref(&setting), 120).unwrap();
        let (first, join) = next_request(&mut peer, SPACE_JOIN_BATCH);
        assert_eq!(join["spaces"][0]["docId"], "editorSetting");
        peer.unsubscribe(std::slice::from_ref(&setting), 121)
            .unwrap();
        joined(&mut peer, first, 122);
        assert!(peer.engine.joined_wire_doc_ids().is_empty());
        assert!(peer.drain_events().is_empty());
        let (_, leave) = next_request(&mut peer, "space:leave-batch");
        assert_eq!(leave["docIds"], json!(["editorSetting"]));
        let binary_header = r#"451-["space:broadcast-awareness-update",{"spaceType":"userspace","spaceId":"account","docId":"editorSetting","awarenessUpdate":{"_placeholder":true,"num":0}}]"#;
        let bytes = [0x11, 0xff, 0x00];
        feed(&mut peer, binary_header, 123);
        peer.on_input(PeerInput::Binary(&bytes), 124).unwrap();
        assert!(peer.drain_events().is_empty());
        assert!(
            peer.publish_awareness(setting.clone(), bytes.to_vec(), 125)
                .is_err()
        );

        peer.subscribe(std::slice::from_ref(&setting), 130).unwrap();
        let (second, _) = next_request(&mut peer, SPACE_JOIN_BATCH);
        joined(&mut peer, second, 131);
        assert_eq!(
            peer.drain_events(),
            vec![PeerSyncEvent::Subscribed {
                addresses: vec![setting.clone()]
            }]
        );
        feed(&mut peer, binary_header, 132);
        peer.on_input(PeerInput::Binary(&bytes), 133).unwrap();
        assert_eq!(
            peer.drain_events(),
            vec![PeerSyncEvent::Awareness {
                address: setting.clone(),
                update_v1: bytes.to_vec()
            }]
        );
        peer.publish_awareness(setting, bytes.to_vec(), 134)
            .unwrap();
        let (_, presence) = next_request(&mut peer, "space:update-awareness");
        assert_eq!(presence["awarenessUpdate"], "Ef8A");
        assert!(matches!(
            peer.transport_action(EngineIoOutput::SendWsBinary(bytes.to_vec())),
            Some(PeerTransportAction::SendBinary(frame)) if frame == bytes
        ));
    }

    #[test]
    fn denied_join_retries_only_the_readable_document_on_this_connection_and_after_reconnect() {
        let space = "workspace";
        let page = |id: &str| DocAddress {
            scope: scope(),
            route: DocRoute::Workspace {
                id: space.into(),
                resource: WorkspaceResource::Page(id.into()),
            },
        };
        let (a, b) = (page("page-a"), page("page-b"));
        let mut converter = IdConverter::new(space);
        converter.register_page_mapping("page-b", "guid-b");
        let mut peer = LegacyDocumentPeer::new(scope(), a.space(), converter);
        start(&mut peer, 10);
        let (initial, _) = next_request(&mut peer, SPACE_JOIN_BATCH);
        joined(&mut peer, initial, 20);
        assert_eq!(peer.drain_events(), [PeerSyncEvent::Ready]);

        peer.subscribe(&[a.clone(), b.clone()], 30).unwrap();
        let (batch, request) = next_request(&mut peer, SPACE_JOIN_BATCH);
        assert_eq!(
            request["spaces"],
            json!([
                { "spaceType": "workspace", "spaceId": space, "docId": "guid-b" },
                { "spaceType": "workspace", "spaceId": space, "docId": "page-a" }
            ])
        );
        ack(
            &mut peer,
            batch,
            json!({
                "error": { "name": "DOC_ACTION_DENIED", "status": 403, "message": "access revoked",
                           "data": { "action": "read", "spaceId": space, "docId": "guid-b" } }
            }),
            31,
        );
        assert_eq!(peer.state(), PeerSyncState::Ready);
        assert_eq!(
            peer.drain_events(),
            [PeerSyncEvent::PermissionRevoked { address: Some(b) }]
        );
        let (retry, request) = next_request(&mut peer, SPACE_JOIN_BATCH);
        let readable = json!([{ "spaceType": "workspace", "spaceId": space, "docId": "page-a" }]);
        assert_eq!(request["spaces"], readable);
        joined(&mut peer, retry, 32);
        assert_eq!(
            peer.drain_events(),
            [PeerSyncEvent::Subscribed {
                addresses: vec![a.clone()]
            }]
        );

        peer.on_input(PeerInput::TransportLost("disconnected"), 50)
            .unwrap();
        assert!(matches!(
            peer.next_transport_action(),
            Some(PeerTransportAction::Close)
        ));
        peer.drain_events();
        start(&mut peer, 1_100);
        let (initial, _) = next_request(&mut peer, SPACE_JOIN_BATCH);
        joined(&mut peer, initial, 1_110);
        let (rejoined, request) = next_request(&mut peer, SPACE_JOIN_BATCH);
        assert_eq!(request["spaces"], readable);
        assert!(peer.next_transport_action().is_none());
        joined(&mut peer, rejoined, 1_111);
        assert_eq!(
            peer.drain_events(),
            [
                PeerSyncEvent::Ready,
                PeerSyncEvent::Subscribed { addresses: vec![a] }
            ]
        );
    }

    #[test]
    fn rate_limited_push_preserves_the_server_deadline_and_sequence_across_reconnect() {
        let space = "workspace";
        let address = DocAddress {
            scope: scope(),
            route: DocRoute::Workspace {
                id: space.into(),
                resource: WorkspaceResource::Root,
            },
        };
        for reconnect in [false, true] {
            let mut peer =
                LegacyDocumentPeer::new(scope(), address.space(), IdConverter::new(space));
            start(&mut peer, 10);
            let (initial, _) = next_request(&mut peer, SPACE_JOIN_BATCH);
            joined(&mut peer, initial, 20);
            peer.drain_events();
            let seq = LocalSeq(25);
            peer.push(
                PushUpdate {
                    address: address.clone(),
                    seq,
                    update_v1: vec![0x00, 0xff],
                    intent: PushIntent::Update,
                },
                90,
            )
            .unwrap();
            let (push, payload) = next_request(&mut peer, SPACE_PUSH_DOC_UPDATE);
            ack(
                &mut peer,
                push,
                json!({
                    "error": { "status": 429, "name": "TOO_MANY_REQUESTS", "message": "retry later",
                               "data": { "retryAfterMs": 60000 } }
                }),
                100,
            );
            assert!(matches!(
                peer.drain_events().as_slice(),
                [PeerSyncEvent::RequestFailed {
                    reason: PeerFailureReason::RateLimited {
                        retry_after_ms: Some(60000)
                    },
                    ..
                }]
            ));
            assert_eq!(peer.pending_pushes(), 1);

            if reconnect {
                peer.on_input(PeerInput::TransportLost("disconnected"), 200)
                    .unwrap();
                assert!(matches!(
                    peer.next_transport_action(),
                    Some(PeerTransportAction::Close)
                ));
                start(&mut peer, 1_200);
                let (initial, _) = next_request(&mut peer, SPACE_JOIN_BATCH);
                joined(&mut peer, initial, 1_210);
                assert!(peer.next_transport_action().is_none());
                peer.drain_events();
            } else {
                peer.on_input(PeerInput::Tick, 1_100).unwrap();
                assert!(peer.next_transport_action().is_none());
            }
            for now in [25_000, 50_000] {
                feed(&mut peer, "2", now);
                assert!(
                    matches!(peer.next_transport_action(), Some(PeerTransportAction::SendText(frame)) if frame == "3")
                );
                peer.on_input(PeerInput::Tick, now).unwrap();
                assert!(peer.next_transport_action().is_none());
            }
            peer.on_input(PeerInput::Tick, 60_099).unwrap();
            assert!(peer.next_transport_action().is_none());
            peer.on_input(PeerInput::Tick, 60_100).unwrap();
            let (retry, update) = next_request(&mut peer, SPACE_PUSH_DOC_UPDATE);
            assert_ne!(push, retry);
            assert_eq!(update, payload);
            ack(
                &mut peer,
                retry,
                json!({"data":{"accepted":true,"timestamp":60101}}),
                60_101,
            );
            assert_eq!(
                peer.drain_events(),
                [PeerSyncEvent::Committed {
                    receipt: CommitReceipt {
                        address: address.clone(),
                        seq
                    },
                    timestamp_ms: 60_101,
                }]
            );
            assert_eq!(peer.pending_pushes(), 0);
        }
    }

    #[test]
    fn rejected_push_ack_reports_typed_failure_without_a_durable_receipt() {
        let space = "workspace";
        let address = DocAddress {
            scope: scope(),
            route: DocRoute::Workspace {
                id: space.into(),
                resource: WorkspaceResource::Root,
            },
        };
        for (code, status, reason) in [
            ("QUOTA_EXCEEDED", 403, PeerFailureReason::QuotaExceeded),
            (
                "TOO_MANY_REQUESTS",
                429,
                PeerFailureReason::RateLimited {
                    retry_after_ms: Some(800),
                },
            ),
            ("BAD_REQUEST", 400, PeerFailureReason::Protocol),
            ("DOC_UPDATE_BLOCKED", 403, PeerFailureReason::ReadOnly),
        ] {
            let mut peer =
                LegacyDocumentPeer::new(scope(), address.space(), IdConverter::new(space));
            start(&mut peer, 100);
            let (initial, _) = next_request(&mut peer, SPACE_JOIN_BATCH);
            joined(&mut peer, initial, 110);
            peer.drain_events();
            peer.push(
                PushUpdate {
                    address: address.clone(),
                    seq: LocalSeq(1),
                    update_v1: vec![0, 0],
                    intent: PushIntent::Update,
                },
                120,
            )
            .unwrap();
            let (push, _) = next_request(&mut peer, SPACE_PUSH_DOC_UPDATE);
            assert_eq!(peer.pending_pushes(), 1);
            ack(
                &mut peer,
                push,
                json!({
                    "error": { "name": code, "status": status, "message": "write rejected", "data": { "retryAfterMs": 800 } }
                }),
                121,
            );
            assert_eq!(
                peer.drain_events(),
                vec![PeerSyncEvent::RequestFailed {
                    operation: PeerOperation::Push,
                    address: Some(address.clone()),
                    reason,
                }]
            );
        }
    }
}
