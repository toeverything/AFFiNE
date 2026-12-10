//! Server facts for document filters and author labels in the active cloud workspace.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use affine_client::{
    AccountAccess,
    remote::{DocPublicationPort, WorkspaceMembersPort},
};
use ui::Context;

use super::{
    collab::{DocFactsRequests, FactsKey, FactsRead, ShareMarker, list_doc_fact_members},
    members_ops::member_label,
};
use crate::DesktopShellView;

const RETRY_AFTER: Duration = Duration::from_secs(60);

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

    pub(super) fn sync_cloud_doc_facts(&mut self, cx: &mut Context<Self>) -> bool {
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
        let Some(key) = key else { return false };
        if self.cloud.doc_facts.shared.is_none()
            && let Some(port) = self.collab_runtime.doc_facts_publication.take()
        {
            self.read_shared_docs(key.clone(), port, cx);
        }
        if self.cloud.doc_facts.members.is_none()
            && let Some(port) = self.collab_runtime.doc_facts_members.take()
        {
            self.read_member_names(key.clone(), port, cx);
        }
        self.apply_share_state(&key)
    }

    fn share_marker(&self, key: &FactsKey) -> Option<ShareMarker> {
        let share = &self.collab.share;
        let (scope, workspace) = share.workspace.as_ref()?;
        let state = share.state.as_ref()?;
        (scope == &key.scope
            && workspace == &key.workspace_id
            && share.doc_id.as_ref() == Some(&state.doc_id))
        .then(|| (share.generation, state.doc_id.clone(), state.public))
    }

    fn apply_share_state(&mut self, key: &FactsKey) -> bool {
        if self.collab.share.is_busy() {
            return false;
        }
        let Some(marker) = self.share_marker(key) else {
            return false;
        };
        let facts = &mut self.cloud.doc_facts;
        if facts.shared.is_none() || facts.share_state.as_ref() == Some(&marker) {
            return false;
        }
        let (_, doc_id, public) = &marker;
        if let Some(overrides) = &mut facts.in_flight_share_overrides {
            overrides.insert(doc_id.clone(), *public);
        }
        let changed = self
            .state
            .store
            .set_doc_shared(&key.shell_id, doc_id, *public);
        facts.share_state = Some(marker);
        changed
    }

    fn read_shared_docs(
        &mut self,
        key: FactsKey,
        mut port: Box<dyn DocPublicationPort>,
        cx: &mut Context<Self>,
    ) {
        self.cloud.doc_facts.share_state = self.share_marker(&key);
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
                if this.doc_facts_key().as_ref() == Some(&key)
                    && this.cloud.doc_facts.shared.is_some()
                {
                    this.apply_share_state(&key);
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
        let facts = &mut self.cloud.doc_facts;
        facts.members = Some(FactsRead {
            key: key.clone(),
            _retry: None,
        });
        let generation = facts.ports_generation;
        cx.spawn(async move |shell, cx| {
            let (members, failed) =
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
                this.collab_runtime.doc_facts_members = Some(port);
                if this.has_member_read(&key) {
                    let labels = members.into_iter().filter_map(|member| {
                        let label = member_label(member.name.as_deref(), member.email.as_deref())?;
                        Some((member.user_id?, label))
                    });
                    this.state
                        .store
                        .set_workspace_member_labels(&key.shell_id, labels);
                    if failed {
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
