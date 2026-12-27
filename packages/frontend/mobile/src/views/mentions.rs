use std::{cell::RefCell, rc::Rc};

use affine_client::{
    AccountAccess, WorkspaceSyncStatus,
    mention_members::{
        MentionMembers, MentionQueue, MentionScope, MentionScopeRef, mention_username,
    },
    remote::{CommentDocMode, MentionInput, MentionOutcome},
};
use affine_i18n::{Key, collab_mention_access_needed_message};
use blocksuite_playground_doc::{session::PageDocSession, try_random_client_id};
use playground::{MentionInsertedEvent, PlaygroundMode, PlaygroundView};
use ui::{Context, Entity, WeakEntity};
use ui_kit::notification::{Notification, NotificationAction};

use crate::{
    cloud_actions::HostCheckout,
    collab_actions::{HostTurn, wait_for_host},
};

use super::{MobileShellView, notices::MobileNoticeCallbacks, page_directory::MobileDirShared};

#[derive(Default)]
pub(super) struct MobileMentions {
    members: MentionMembers,
    notifications: MentionQueue<PendingMention>,
    running: bool,
    online: bool,
    showing_page: bool,
    account: Option<MentionAccount>,
}

struct MentionAccount {
    workspace: affine_client::Scope,
    is_cloud: bool,
    account: Option<affine_store::AccountScope>,
}

struct PendingMention {
    scope: MentionScope,
    generation: u64,
    visit: (u64, u64),
    invite: bool,
    event: MentionInsertedEvent,
}

enum MentionPage {
    WaitingForProjection,
    Active(Entity<PlaygroundView>, u64),
    Stored(Box<PageDocSession>),
}

pub(super) fn defer_mention_sync(cx: &mut Context<MobileShellView>) {
    let shell = cx.weak_entity();
    cx.defer(move |cx| {
        let _ = shell.update(cx, |shell, cx| shell.sync_inline_mentions(cx));
    });
}

impl MobileShellView {
    fn mention_scope(&self) -> Option<MentionScope> {
        self.cloud_host.as_ref()?;
        let (account, workspace, _) = self.state.active_cloud_target()?;
        if self.state.cloud.effective_access(&account) != AccountAccess::Active
            || self.state.cloud.is_workspace_sealed(&account, &workspace)
        {
            return None;
        }
        Some(MentionScope {
            account_generation: self.state.cloud.session_epoch_for(&account),
            account,
            workspace,
            workspace_generation: self.state.workspace_visit,
            workspace_readonly: self.state.active_workspace_read_only(),
        })
    }

    fn update_inline_mention_scope(&mut self) -> bool {
        let mentions = &mut self.page_editor.mentions;
        let workspace = self.state.active_workspace();
        let visit = self.state.workspace_visit;
        let online = matches!(
            workspace.sync_status,
            WorkspaceSyncStatus::Synced
                | WorkspaceSyncStatus::Syncing { .. }
                | WorkspaceSyncStatus::Failed { .. }
        );
        if mentions.account.as_ref().is_none_or(|active| {
            active.workspace != workspace.scope || active.is_cloud != workspace.summary.is_cloud
        }) {
            mentions.account = Some(MentionAccount {
                workspace: workspace.scope.clone(),
                is_cloud: workspace.summary.is_cloud,
                account: crate::state::workspace_account_scope(workspace),
            });
        }
        let scope = mentions
            .account
            .as_ref()
            .and_then(|active| active.account.as_ref())
            .filter(|account| {
                self.cloud_host.is_some()
                    && self.state.cloud.effective_access(account) == AccountAccess::Active
                    && !self
                        .state
                        .cloud
                        .is_workspace_sealed(account, &workspace.summary.id)
            })
            .map(|account| MentionScopeRef {
                account,
                workspace: &workspace.summary.id,
                account_generation: self.state.cloud.session_epoch_for(account),
                workspace_generation: visit,
                workspace_readonly: self.state.active_workspace_read_only(),
            });
        let name = scope.and_then(|scope| {
            self.state
                .cloud
                .active_account_info()
                .filter(|info| &info.scope == scope.account)
                .map(|info| info.display_name.as_str())
        });
        let came_online = online && !mentions.online;
        if came_online {
            mentions.members.retry_reads();
        }
        mentions.online = online;
        let showing_page = self.state.page_doc_id().is_some();
        let route_changed = showing_page != mentions.showing_page;
        mentions.showing_page = showing_page;
        let changed = mentions.members.sync_scope(scope, name, None);
        self.page_editor
            .dir
            .borrow_mut()
            .set_mention_directory(mentions.members.directory_ref());
        changed || came_online || route_changed
    }

    pub(crate) fn sync_inline_mention_context(&mut self, cx: &mut Context<Self>) {
        if self.update_inline_mention_scope() {
            if self.page_editor.mentions.members.publish() {
                self.wake_mention_editor(cx);
            }
            defer_mention_sync(cx);
        }
    }

    pub(super) fn sync_inline_mentions(&mut self, cx: &mut Context<Self>) {
        self.update_inline_mention_scope();
        self.page_editor.mentions.members.begin_demand();
        if self.page_editor.mentions.members.has_scope()
            && let Some(editor) = self.page_editor.entity().map(|editor| editor.read(cx))
            && editor.active_page_id() == self.state.page_doc_id()
        {
            if let Some(ids) = editor.mentioned_members() {
                self.page_editor.mentions.members.include_body(&ids);
            }
            if let Some((query, request)) = editor.mention_menu_request() {
                self.page_editor
                    .mentions
                    .members
                    .include_menu(query, request);
            }
        }
        self.page_editor.mentions.members.finish_demand();
        let generation = self.page_editor.mentions.members.generation();
        self.page_editor
            .mentions
            .notifications
            .retain(|task| task.generation == generation);
        if self.page_editor.mentions.members.publish() {
            self.wake_mention_editor(cx);
        }
        self.run_inline_mention_work(cx);
    }

    fn enqueue_inline_mention(
        &mut self,
        event: MentionInsertedEvent,
        (scope, generation): (MentionScope, u64),
        cx: &mut Context<Self>,
    ) {
        self.sync_inline_mentions(cx);
        if self.mention_scope().as_ref() != Some(&scope)
            || scope.account.user_id == event.member_id
            || generation != self.page_editor.mentions.members.generation()
        {
            return;
        }
        let task = PendingMention {
            scope,
            generation,
            visit: self.state.visit(),
            invite: false,
            event,
        };
        if self.mention_context_is_current(&task) {
            self.page_editor.mentions.notifications.enqueue(task);
            self.run_inline_mention_work(cx);
        }
    }

    fn mention_context_is_current(&self, task: &PendingMention) -> bool {
        task.generation == self.page_editor.mentions.members.generation()
            && self.mention_scope().as_ref() == Some(&task.scope)
            && !self.state.page_readonly(&task.event.doc_id)
            && (task.event.mode != PlaygroundMode::Edgeless
                || self.state.settings.enable_mobile_edgeless_editing)
    }

    fn inline_invite_current(&self, task: &PendingMention, cx: &ui::App) -> bool {
        self.state.visit() == task.visit
            && self.mention_context_is_current(task)
            && self
                .active_mention_page(&task.event.doc_id, cx)
                .is_some_and(|(editor, _)| {
                    matches!(editor.read(cx).check_pending_mention(&task.event), Ok(true))
                })
    }

    fn offer_inline_mention_invite(
        &mut self,
        task: PendingMention,
        username: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let locale = self.state.locale();
        let username = username
            .as_deref()
            .unwrap_or_else(|| Key::MobileCollabUnknownEditor.t(locale));
        let id = self.notify(
            Notification::error(Key::CollabMentionAccessNeeded.t(locale))
                .message(collab_mention_access_needed_message(locale, &username))
                .action(NotificationAction::new(
                    "invite",
                    Key::SettingsWorkspaceInvite.t(locale),
                )),
            cx,
        );
        let pending = RefCell::new(Some(task));
        self.set_notice_callbacks(
            id,
            MobileNoticeCallbacks {
                on_action: Some(Box::new(move |key, shell, _, cx| {
                    if key == "invite"
                        && let Some(mut task) = pending.borrow_mut().take()
                        && shell.inline_invite_current(&task, cx)
                    {
                        task.invite = true;
                        shell.page_editor.mentions.notifications.enqueue(task);
                        shell.run_inline_mention_work(cx);
                    }
                })),
                ..Default::default()
            },
        );
    }

    fn active_mention_page<'a>(
        &'a self,
        id: &str,
        cx: &'a ui::App,
    ) -> Option<(&'a Entity<PlaygroundView>, &'a PageDocSession)> {
        if self.state.page_doc_id() != Some(id) {
            return None;
        }
        let entity = self.page_editor.entity()?;
        let editor = entity.read(cx);
        if editor.active_page_id() != Some(id) {
            return None;
        }
        Some((entity, editor.document().workspace.page(id)?))
    }

    fn stored_mention_page(&self, task: &PendingMention) -> anyhow::Result<Option<PageDocSession>> {
        let id = &task.event.doc_id;
        let Some(update) = self.state.active_workspace().doc_crdt_updates().get(id) else {
            return Ok(None);
        };
        let mut page = PageDocSession::new(id, try_random_client_id()?)?;
        page.apply_remote_update_v1(update)?;
        page.rotate_client_id_if_required()?;
        Ok(page
            .has_pending_mention(&task.event.anchor)?
            .then_some(page))
    }

    fn locate_mention(
        &self,
        task: &PendingMention,
        cx: &ui::App,
    ) -> anyhow::Result<Option<MentionPage>> {
        if !self.mention_context_is_current(task) {
            return Ok(None);
        }
        if let Some((editor, page)) = self.active_mention_page(&task.event.doc_id, cx) {
            if !page.has_pending_mention(&task.event.anchor)? {
                return Ok(None);
            }
            let instance = page.instance_id();
            if instance == task.event.page_instance
                && self.page_editor.last_doc_rev < task.event.view_revision
                && self.stored_mention_page(task)?.is_none()
            {
                return Ok(Some(MentionPage::WaitingForProjection));
            }
            return Ok(Some(MentionPage::Active(editor.clone(), instance)));
        }
        Ok(self
            .stored_mention_page(task)?
            .map(|page| MentionPage::Stored(Box::new(page))))
    }

    fn next_mention_notification(&mut self, cx: &mut Context<Self>) -> Option<PendingMention> {
        while let Some(task) = self.page_editor.mentions.notifications.front() {
            let location = if task.invite && !self.inline_invite_current(task, cx) {
                Ok(None)
            } else {
                self.locate_mention(task, cx)
            };
            let task = self.page_editor.mentions.notifications.take(!matches!(
                location,
                Ok(Some(MentionPage::WaitingForProjection))
            ))?;
            match location {
                Ok(Some(_)) => return Some(task),
                Ok(None) => {}
                Err(err) => self.report_mention_error(err, false, cx),
            }
        }
        None
    }

    fn run_inline_mention_work(&mut self, cx: &mut Context<Self>) {
        if self.page_editor.mentions.running
            || (self.page_editor.mentions.notifications.is_empty()
                && !self.page_editor.mentions.members.has_read_work())
        {
            return;
        }
        if self
            .page_editor
            .mentions
            .notifications
            .front()
            .is_some_and(|task| {
                self.mention_context_is_current(task)
                    && self.page_editor.last_doc_rev < task.event.view_revision
                    && self
                        .active_mention_page(&task.event.doc_id, cx)
                        .is_some_and(|(_, page)| page.instance_id() == task.event.page_instance)
                    && matches!(
                        self.locate_mention(task, cx),
                        Ok(Some(MentionPage::WaitingForProjection))
                    )
            })
        {
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let Some(scope) = self.mention_scope() else {
            return;
        };
        let first = HostCheckout::take(&shared);
        let generation = self.page_editor.mentions.members.generation();
        self.page_editor.mentions.running = true;
        cx.spawn(async move |shell, cx| {
            let turn = wait_for_host(first, &shared, &shell, cx, |view| {
                view.page_editor.mentions.members.generation() == generation
                    && view.mention_scope().as_ref() == Some(&scope)
            })
            .await;
            if let HostTurn::Ready(mut checkout) = turn {
                let job = shell
                    .update(cx, |view, cx| {
                        if view.page_editor.mentions.members.generation() != generation
                            || view.mention_scope().as_ref() != Some(&scope)
                        {
                            return None;
                        }
                        if let Some(task) = view.next_mention_notification(cx) {
                            return Some(Ok(task));
                        }
                        let read = view.page_editor.mentions.members.next_read();
                        if view.page_editor.mentions.members.publish() {
                            view.wake_mention_editor(cx);
                        }
                        read.map(Err)
                    })
                    .ok()
                    .flatten();
                let port = checkout.as_mut().and_then(|host| host.members_port());
                match job {
                    Some(Ok(task)) => async {
                        let input = MentionInput {
                            workspace_id: task.scope.workspace.clone(),
                            user_id: task.event.member_id.clone(),
                            doc_id: task.event.doc_id.clone(),
                            title: task.event.title.clone(),
                            block_id: task.event.block_id.clone(),
                            mode: match task.event.mode {
                                PlaygroundMode::Page => CommentDocMode::Page,
                                PlaygroundMode::Edgeless => CommentDocMode::Edgeless,
                            },
                        };
                        let Some(port) = port else {
                            let _ = shell.update(cx, |view, cx| {
                                if task.invite {
                                    view.report_inline_invite_failure(&task, cx);
                                } else {
                                    view.finish_mention_notification(
                                        task,
                                        Ok(MentionOutcome::Unsupported),
                                        false,
                                        None,
                                        cx,
                                    );
                                }
                            });
                            return;
                        };
                        if task.invite
                            && !shell
                                .update(cx, |view, cx| view.inline_invite_current(&task, cx))
                                .unwrap_or(false)
                        {
                            return;
                        }
                        let mut result = port.mention_user(&task.scope.account, &input).await;
                        if task.invite {
                            match result {
                                Ok(MentionOutcome::Sent(_)) => {}
                                Ok(MentionOutcome::DocAccessDenied) => {
                                    if !shell
                                        .update(cx, |view, cx| {
                                            view.inline_invite_current(&task, cx)
                                        })
                                        .unwrap_or(false)
                                    {
                                        return;
                                    }
                                    if let Err(err) =
                                        port.grant_mention_reader(&task.scope.account, &input).await
                                    {
                                        eprintln!(
                                            "Could not grant document access for the mention: {err}"
                                        );
                                        let _ = shell.update(cx, |view, cx| {
                                            view.report_inline_invite_failure(&task, cx)
                                        });
                                        return;
                                    }
                                    if !shell
                                        .update(cx, |view, cx| {
                                            matches!(view.locate_mention(&task, cx), Ok(Some(_)))
                                        })
                                        .unwrap_or(false)
                                    {
                                        return;
                                    }
                                    result = port.mention_user(&task.scope.account, &input).await;
                                }
                                _ => {
                                    let _ = shell.update(cx, |view, cx| {
                                        view.report_inline_invite_failure(&task, cx)
                                    });
                                    return;
                                }
                            }
                        }
                        let can_invite = !task.invite
                            && matches!(result, Ok(MentionOutcome::DocAccessDenied))
                            && shell
                                .update(cx, |view, cx| view.inline_invite_current(&task, cx))
                                .unwrap_or(false)
                            && port.can_manage_doc_users(&task.scope.account, &input).await
                                == Ok(true);
                        let username = if can_invite
                            && shell
                                .update(cx, |view, cx| view.inline_invite_current(&task, cx))
                                .unwrap_or(false)
                        {
                            mention_username(port, &task.scope, &input.user_id).await
                        } else {
                            None
                        };
                        let _ = shell.update(cx, |view, cx| {
                            view.finish_mention_notification(
                                task, result, can_invite, username, cx,
                            );
                        });
                    }
                    .await,
                    Some(Err(read)) => {
                        let result = read.fetch(port).await;
                        let _ = shell.update(cx, |view, cx| {
                            view.sync_inline_mentions(cx);
                            view.page_editor.mentions.members.complete(&read, result);
                        });
                    }
                    None => {}
                }
            }
            let _ = shell.update(cx, |view, cx| {
                view.page_editor.mentions.running = false;
                view.sync_inline_mentions(cx);
            });
        })
        .detach();
    }

    fn report_inline_invite_failure(&mut self, task: &PendingMention, cx: &mut Context<Self>) {
        if self.inline_invite_current(task, cx) {
            self.notify(
                Notification::error(Key::CollabMentionInviteFailed.t(self.state.locale())),
                cx,
            );
        }
    }

    fn finish_mention_notification(
        &mut self,
        task: PendingMention,
        result: Result<MentionOutcome, affine_client::remote::RemoteError>,
        can_invite: bool,
        username: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let sent = matches!(result, Ok(MentionOutcome::Sent(_)));
        let page = match self.locate_mention(&task, cx) {
            Ok(Some(page)) => page,
            Ok(None) => return,
            Err(err) => {
                self.report_mention_error(err, sent, cx);
                return;
            }
        };
        let locale = self.state.locale();
        match result {
            Ok(MentionOutcome::Sent(receipt)) => {
                if let Err(err) = self.apply_mention_receipt(&task, page, &receipt, cx) {
                    self.report_mention_error(err, true, cx);
                } else if task.invite {
                    self.notify(
                        Notification::success(Key::CollabMentionInvitedAndNotified.t(locale)),
                        cx,
                    );
                }
            }
            _ if task.invite => {
                self.notify(
                    Notification::error(Key::CollabMentionResendFailed.t(locale)),
                    cx,
                );
            }
            Ok(MentionOutcome::DocAccessDenied) => {
                if can_invite && self.inline_invite_current(&task, cx) {
                    self.offer_inline_mention_invite(task, username, cx);
                } else {
                    self.show_inline_mention_error(true, cx);
                }
            }
            _ => self.show_inline_mention_error(false, cx),
        }
    }

    fn apply_mention_receipt(
        &mut self,
        task: &PendingMention,
        page: MentionPage,
        receipt: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        match page {
            MentionPage::Active(editor, instance) => {
                let mut event = task.event.clone();
                event.page_instance = instance;
                editor.update(cx, |editor, cx| {
                    editor.attach_mention_notification(&event, receipt, cx)
                })?;
            }
            MentionPage::Stored(mut page) => {
                let doc = &task.event.doc_id;
                let before = page.encode_state_vector_v1()?;
                if page
                    .attach_mention_notification(&task.event.anchor, receipt)?
                    .is_none()
                {
                    return Ok(());
                }
                let diff = page.encode_diff_v1(&before)?;
                let update = page.encode_update_v1()?;
                let now_ms = self.now_ms(cx);
                let now_ms = self.doc_edit_time_ms(now_ms);
                let workspace = self.state.active_workspace_mut();
                workspace.set_doc_crdt_update(doc, update);
                cx.notify();
                if let Some(shared) = &self.workspace_bridge {
                    let mut bridge = shared.lock().unwrap_or_else(|err| err.into_inner());
                    if bridge.is_for(workspace) {
                        bridge.merge_local_doc_diff(doc, &diff, now_ms)?;
                    }
                }
            }
            MentionPage::WaitingForProjection => {
                anyhow::bail!("Mention receipt reached a page whose insertion has not been saved");
            }
        }
        Ok(())
    }

    fn report_mention_error(&mut self, err: anyhow::Error, sent: bool, cx: &mut Context<Self>) {
        eprintln!("Could not update the inline mention: {err}");
        if sent {
            self.notify(
                Notification::error(Key::CollabMentionReceiptFailed.t(self.state.locale())),
                cx,
            );
        } else {
            self.show_inline_mention_error(false, cx);
        }
    }

    fn show_inline_mention_error(&mut self, denied: bool, cx: &mut Context<Self>) {
        let locale = self.state.locale();
        let mut notice = Notification::error(Key::CollabMentionNotNotified.t(locale));
        if denied {
            notice = notice.message(Key::CollabMentionNoAccess.t(locale));
        }
        self.notify(notice, cx);
    }

    pub(crate) fn mention_permission_generation(
        &self,
        account: &affine_store::AccountScope,
        workspace: &str,
    ) -> Option<u64> {
        let scope = self.mention_scope()?;
        let (published, generation) = self.page_editor.mentions.members.directory_ref().scope()?;
        (&scope.account == account && scope.workspace == workspace && scope == published)
            .then_some(generation)
    }

    pub(crate) fn sync_mention_invite_permission(
        &mut self,
        generation: Option<u64>,
        allowed: bool,
        cx: &mut Context<Self>,
    ) {
        self.update_inline_mention_scope();
        if let Some(generation) = generation {
            self.page_editor
                .mentions
                .members
                .set_invite_permission(generation, allowed);
        }
        if self.page_editor.mentions.members.publish() {
            self.wake_mention_editor(cx);
        }
    }

    fn wake_mention_editor(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = self.page_editor.entity().cloned() {
            editor.update(cx, |editor, cx| editor.notify_member_directory_changed(cx));
        }
    }
}

pub(super) fn bind_mention_handler(
    view: &mut PlaygroundView,
    shell: &WeakEntity<MobileShellView>,
    directory: &Rc<RefCell<MobileDirShared>>,
) {
    let (shell, directory) = (shell.clone(), directory.clone());
    let (invite_shell, invite_directory) = (shell.clone(), directory.clone());
    view.set_invite_members_handler(move |request, window, app| {
        let Some((scope, generation)) = invite_directory.borrow().mention_scope() else {
            return;
        };
        let Ok(visit) = invite_shell.read_with(app, |shell, _| shell.state.visit()) else {
            return;
        };
        let shell = invite_shell.clone();
        window.defer(app, move |window, app| {
            let _ = shell.update(app, |shell, cx| {
                if shell.mention_scope().as_ref() != Some(&scope)
                    || shell.page_editor.mentions.members.generation() != generation
                    || !shell
                        .page_editor
                        .mentions
                        .members
                        .directory_ref()
                        .can_invite()
                    || shell.state.visit() != visit
                    || shell.state.page_readonly(&request.doc_id)
                    || !shell
                        .active_mention_page(&request.doc_id, cx)
                        .is_some_and(|(editor, _)| editor.downgrade() == request.source)
                {
                    return;
                }
                if request
                    .source
                    .clone()
                    .update(cx, |view, cx| {
                        view.complete_invite_members(request, window, cx)
                    })
                    .unwrap_or(false)
                {
                    shell.open_members_action(None, cx);
                    cx.notify();
                }
            });
        });
    });
    view.set_mention_inserted_handler(Some(Box::new(move |event, _, app| {
        let Some(scope) = directory.borrow().mention_scope() else {
            return;
        };
        let shell = shell.clone();
        app.defer(move |app| {
            let _ = shell.update(app, |shell, cx| {
                shell.enqueue_inline_mention(event, scope, cx)
            });
        });
    })));
}

#[cfg(test)]
mod tests {
    use ui::{AppContext, Application, HeadlessPlatform};
    use ui_kit::MotionPolicy;
    use ui_tokens::ThemeMode;

    use super::MobileShellView;
    use crate::{Locale, seed_showcase_state};

    #[test]
    fn mention_receipt_write_failure_reports_that_the_member_was_notified() {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        app.update(|cx| {
            let shell = cx.new(|cx| {
                MobileShellView::new(
                    seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-21"),
                    cx,
                )
            });
            shell.update(cx, |view, cx| {
                view.report_mention_error(anyhow::anyhow!("Write failed"), true, cx);
                let now = view.now_ms(cx);
                let pills = view.state.notifications.pills(now, MotionPolicy::INSTANT);
                assert_eq!(pills.len(), 1);
                assert_eq!(
                    pills[0].notification.title.as_ref(),
                    "Member notified. The local notification receipt could not be saved."
                );
            });
        });
    }
}
