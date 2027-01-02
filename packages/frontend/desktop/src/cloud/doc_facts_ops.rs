//! Server facts for document filters and author labels in the active cloud workspace.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::poll_fn,
    rc::Rc,
    task::Poll,
    time::Duration,
};

use affine_client::{
    AccountAccess,
    domain::CollectionRule,
    remote::{DocPublicationPort, MemberQuery, WorkspaceMember, WorkspaceMembersPort},
};
use ui::{Context, EntityId};

use super::{
    collab::{
        DocFactsRequests, FactsKey, FactsRead, FilterMemberCancel, FilterMemberPhase,
        FilterMemberRead, list_doc_fact_members,
    },
    members_ops::member_label,
};
use crate::{DesktopRoute, DesktopShellView};

const RETRY_AFTER: Duration = Duration::from_secs(60);
const FILTER_MEMBER_DEBOUNCE: Duration = Duration::from_millis(300);
const FILTER_MEMBER_PAGE_SIZE: u32 = 8;

impl DesktopShellView {
    fn doc_facts_key(&self) -> Option<FactsKey> {
        let (scope, workspace_id, shell_id, _) = self.active_cloud_workspace()?;
        if self.cloud.access(&scope) != AccountAccess::Active {
            return None;
        }
        let epoch = self.cloud.session_epochs.get(&scope).copied().unwrap_or(0);
        Some(FactsKey {
            scope,
            workspace_id,
            shell_id,
            epoch,
            refresh: self.cloud.doc_facts.refresh,
        })
    }

    pub(super) fn sync_cloud_doc_facts(&mut self, cx: &mut Context<Self>) {
        let key = self.doc_facts_key();
        let facts = &mut self.cloud.doc_facts;
        if facts
            .shared
            .take_if(|read| Some(&read.key) != key.as_ref())
            .is_some()
        {
            facts.in_flight_share_overrides = None;
        }
        let _ = facts
            .members
            .take_if(|read| Some(&read.key) != key.as_ref());
        if facts
            .filter_members
            .as_ref()
            .is_some_and(|read| Some(&read.key) != key.as_ref())
        {
            facts.clear_filter_members();
        }
        let Some(key) = key else {
            self.cloud.doc_facts.shared_filter_active = false;
            return;
        };
        let had_shared_read = self.cloud.doc_facts.shared.is_some();
        let shared_active = self.has_active_shared_filter();
        let activated_shared = shared_active && !self.cloud.doc_facts.shared_filter_active;
        self.cloud.doc_facts.shared_filter_active = shared_active;
        if (!had_shared_read || activated_shared)
            && let Some(port) = self.collab_runtime.doc_facts_publication.take()
        {
            self.read_shared_docs(key.clone(), port, cx);
        }
        self.start_filter_member_read(cx);
        if self.cloud.doc_facts.members.is_none()
            && let Some(port) = self.collab_runtime.doc_facts_members.take()
        {
            self.read_member_names(key, port, cx);
        }
    }

    /// Refresh only the cloud workspace's published document list when a `shared` filter rule is
    /// added or activated. Does not re-fetch workspace members and does not start another request
    /// while a publication read is already in flight.
    pub(crate) fn refresh_shared_docs(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.doc_facts_key() else {
            return;
        };
        if let Some(port) = self.collab_runtime.doc_facts_publication.take() {
            self.read_shared_docs(key, port, cx);
        }
    }

    fn has_active_shared_filter(&self) -> bool {
        let editor_has_shared = self.state.collection_editor.as_ref().is_some_and(|editor| {
            editor
                .value
                .filters
                .iter()
                .any(|filter| filter.kind == "system" && filter.key == "shared")
        });
        if editor_has_shared {
            return true;
        }
        self.state.split.panes.iter().any(|pane| {
            let DesktopRoute::Collection(id) = pane.active_route() else {
                return false;
            };
            self.state
                .store
                .collections
                .iter()
                .find(|collection| collection.id == *id)
                .is_some_and(|collection| {
                    collection.rules.iter().any(|rule| {
                        matches!(
                            rule,
                            CollectionRule::Filter(filter)
                                if filter.params().kind == "system" && filter.params().key == "shared"
                        )
                    })
                })
        })
    }

    fn read_shared_docs(
        &mut self,
        key: FactsKey,
        mut port: Box<dyn DocPublicationPort>,
        cx: &mut Context<Self>,
    ) {
        let auth_origin = self.cloud.auth_origin(&key.scope);
        let facts = &mut self.cloud.doc_facts;
        facts.in_flight_share_overrides = Some(BTreeMap::new());
        facts.shared = Some(FactsRead {
            key: key.clone(),
            _retry: None,
        });
        let generation = facts.ports_generation;
        cx.spawn(async move |shell, cx| {
            let result = port.list_public_docs(&key.scope, &key.workspace_id).await;
            let _ = shell.update(cx, |this, cx| {
                if this.cloud.doc_facts.ports_generation != generation {
                    return;
                }
                this.collab_runtime.doc_facts_publication = Some(port);
                if let Err(error) = &result {
                    this.forward_cloud_remote_error(
                        &key.scope,
                        auth_origin,
                        super::RemoteErrorScope::Workspace(key.workspace_id.clone()),
                        error,
                        cx,
                    );
                }
                if this.doc_facts_key().as_ref() == Some(&key)
                    && this.cloud.doc_facts.shared.is_some()
                {
                    let overrides = this.cloud.doc_facts.in_flight_share_overrides.take();
                    if let Ok(docs) = result {
                        let mut docs: BTreeSet<_> =
                            docs.into_iter().map(|doc| doc.doc_id).collect();
                        for (id, public) in overrides.into_iter().flatten() {
                            if public {
                                docs.insert(id);
                            } else {
                                docs.remove(&id);
                            }
                        }
                        this.state.store.set_shared_docs(&key.shell_id, docs);
                    } else {
                        this.retry_doc_fact(|facts| &mut facts.shared, cx);
                    }
                }
                this.sync_cloud_doc_facts(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn read_member_names(
        &mut self,
        key: FactsKey,
        mut port: Box<dyn WorkspaceMembersPort>,
        cx: &mut Context<Self>,
    ) {
        let auth_origin = self.cloud.auth_origin(&key.scope);
        let facts = &mut self.cloud.doc_facts;
        facts.members = Some(FactsRead {
            key: key.clone(),
            _retry: None,
        });
        let generation = facts.ports_generation;
        facts.borrowed_members_port = Some(generation);
        cx.spawn(async move |shell, cx| {
            let (members, error) =
                list_doc_fact_members(&mut *port, &key.scope, &key.workspace_id, || {
                    matches!(
                        shell.update(cx, |this, _| this.has_member_read(&key)),
                        Ok(true)
                    )
                })
                .await;
            let _ = shell.update(cx, |this, cx| {
                if this.cloud.doc_facts.ports_generation != generation {
                    return;
                }
                this.cloud.doc_facts.borrowed_members_port = None;
                this.collab_runtime.doc_facts_members = Some(port);
                if let Some(err) = &error {
                    this.forward_cloud_remote_error(
                        &key.scope,
                        auth_origin,
                        super::RemoteErrorScope::Workspace(key.workspace_id.clone()),
                        err,
                        cx,
                    );
                }
                if this.has_member_read(&key) {
                    let labels = members.into_iter().filter_map(|member| {
                        let label = member_label(member.name.as_deref(), member.email.as_deref())?;
                        Some((member.user_id?, label))
                    });
                    this.state
                        .store
                        .set_workspace_member_labels(&key.shell_id, labels);
                    if error.is_some() {
                        this.retry_doc_fact(|facts| &mut facts.members, cx);
                    }
                }
                this.sync_cloud_doc_facts(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn has_member_read(&self, key: &FactsKey) -> bool {
        self.cloud.doc_facts.members.is_some() && self.doc_facts_key().as_ref() == Some(key)
    }

    fn retry_doc_fact(
        &mut self,
        read: fn(&mut DocFactsRequests) -> &mut Option<FactsRead>,
        cx: &mut Context<Self>,
    ) {
        let Some(read_state) = read(&mut self.cloud.doc_facts) else {
            return;
        };
        let clock = self.cloud_clock.0.clone();
        read_state._retry = Some(cx.spawn(async move |shell, cx| {
            clock.timer(RETRY_AFTER).await;
            let _ = shell.update(cx, |this, cx| {
                *read(&mut this.cloud.doc_facts) = None;
                this.sync_cloud_doc_facts(cx);
                cx.notify();
            });
        }));
    }
}

impl DesktopShellView {
    pub(crate) fn filter_members(&self, owner: EntityId) -> (Option<Rc<[WorkspaceMember]>>, bool) {
        let Some(read) = &self.cloud.doc_facts.filter_members else {
            return (None, false);
        };
        if read.owner != owner {
            return (None, false);
        }
        let key = &read.key;
        let active = self
            .cloud
            .active_cloud_binding(&self.state.store.active_workspace().id);
        if !active.is_some_and(|binding| {
            binding.scope == key.scope
                && binding.remote_id == key.workspace_id
                && binding.shell_id == key.shell_id
                && self.cloud.access(&key.scope) == AccountAccess::Active
                && self
                    .cloud
                    .session_epochs
                    .get(&key.scope)
                    .copied()
                    .unwrap_or(0)
                    == key.epoch
                && self.cloud.doc_facts.refresh == key.refresh
        }) {
            return (None, false);
        }
        match &read.phase {
            FilterMemberPhase::Ready(members) => (Some(Rc::clone(members)), false),
            FilterMemberPhase::Failed => (None, false),
            _ => (None, true),
        }
    }

    pub(crate) fn cancel_filter_members(&mut self, owner: EntityId) {
        let facts = &mut self.cloud.doc_facts;
        if facts
            .filter_members
            .as_ref()
            .is_some_and(|read| read.owner == owner)
        {
            facts.clear_filter_members();
        }
    }

    pub(crate) fn request_filter_members(
        &mut self,
        owner: EntityId,
        query: &str,
        debounce: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.doc_facts_key() else {
            return;
        };
        let facts = &mut self.cloud.doc_facts;
        if self.collab_runtime.doc_facts_members.is_none()
            && facts.borrowed_members_port != Some(facts.ports_generation)
        {
            return;
        }
        if facts
            .filter_members
            .as_ref()
            .is_some_and(|read| read.key == key && read.owner == owner && read.query == query)
        {
            return;
        }
        facts.clear_filter_members();
        facts.filter_member_revision = facts.filter_member_revision.wrapping_add(1);
        let revision = facts.filter_member_revision;
        let phase = if debounce {
            let clock = self.cloud_clock.0.clone();
            let timer = cx.spawn(async move |shell, cx| {
                clock.timer(FILTER_MEMBER_DEBOUNCE).await;
                let _ = shell.update(cx, |this, cx| {
                    if let Some(read) = &mut this.cloud.doc_facts.filter_members
                        && read.revision == revision
                    {
                        read.phase = FilterMemberPhase::Queued;
                        this.start_filter_member_read(cx);
                    }
                });
            });
            FilterMemberPhase::Debouncing { _timer: timer }
        } else {
            FilterMemberPhase::Queued
        };
        facts.filter_members = Some(FilterMemberRead {
            key,
            owner,
            query: query.to_owned(),
            revision,
            phase,
        });
        self.start_filter_member_read(cx);
    }

    fn start_filter_member_read(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.doc_facts_key() else {
            return;
        };
        let auth_origin = self.cloud.auth_origin(&key.scope);
        let facts = &mut self.cloud.doc_facts;
        let Some(read) = facts.filter_members.as_mut() else {
            return;
        };
        if !matches!(read.phase, FilterMemberPhase::Queued) || read.key != key {
            return;
        }
        let Some(mut port) = self.collab_runtime.doc_facts_members.take() else {
            return;
        };
        let revision = read.revision;
        let query = MemberQuery {
            skip: 0,
            take: FILTER_MEMBER_PAGE_SIZE,
            query: (!read.query.is_empty()).then(|| read.query.clone()),
        };
        let cancel = Rc::new(FilterMemberCancel::default());
        read.phase = FilterMemberPhase::Loading(Rc::clone(&cancel));
        let generation = facts.ports_generation;
        facts.borrowed_members_port = Some(generation);
        cx.spawn(async move |shell, cx| {
            let result = if cancel.cancelled.get() {
                None
            } else {
                let mut request = port.list_members(&key.scope, &key.workspace_id, query);
                poll_fn(|cx| {
                    if cancel.cancelled.get() {
                        return Poll::Ready(None);
                    }
                    if let Poll::Ready(result) = request.as_mut().poll(cx) {
                        return Poll::Ready(Some(result));
                    }
                    cancel.waker.set(Some(cx.waker().clone()));
                    Poll::Pending
                })
                .await
            };
            let _ = cancel.waker.take();
            let _ = shell.update(cx, |this, cx| {
                let facts = &mut this.cloud.doc_facts;
                if facts.ports_generation != generation {
                    return;
                }
                facts.borrowed_members_port = None;
                this.collab_runtime.doc_facts_members = Some(port);
                if let Some(Err(error)) = &result {
                    this.forward_cloud_remote_error(
                        &key.scope,
                        auth_origin,
                        super::RemoteErrorScope::Workspace(key.workspace_id.clone()),
                        error,
                        cx,
                    );
                }
                if this.doc_facts_key().as_ref() == Some(&key)
                    && let Some(read) = &mut this.cloud.doc_facts.filter_members
                    && read.revision == revision
                    && let Some(result) = result
                {
                    read.phase = match result {
                        Ok(mut page) => {
                            page.members.retain(|member| member.user_id.is_some());
                            this.state.store.set_workspace_member_labels(
                                &key.shell_id,
                                page.members.iter().filter_map(|member| {
                                    let label = member_label(
                                        member.name.as_deref(),
                                        member.email.as_deref(),
                                    )?;
                                    Some((member.user_id.clone()?, label))
                                }),
                            );
                            FilterMemberPhase::Ready(page.members.into())
                        }
                        Err(_) => FilterMemberPhase::Failed,
                    };
                }
                this.sync_cloud_doc_facts(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
