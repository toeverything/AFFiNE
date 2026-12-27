//! Async delivery, invite fallback, and receipt persistence for inline mentions.

use std::cell::RefCell;

use affine_client::{
    mention_members::mention_username,
    remote::{CommentDocMode, MentionInput, MentionOutcome},
};
use affine_i18n::{Key, collab_mention_access_needed_message};
use playground::PlaygroundMode;
use ui::Context;
use ui_kit::notification::{Notification, NotificationAction};

use super::PendingMention;
use crate::{DesktopShellView, workbench::notifications::NotificationCallbacks};

impl DesktopShellView {
    pub(super) fn offer_inline_mention_invite(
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
        self.set_notification_callbacks(
            id,
            NotificationCallbacks {
                on_action: Some(Box::new(move |key, shell, _, cx| {
                    if key == "invite"
                        && let Some(mut task) = pending.borrow_mut().take()
                        && shell.inline_invite_current(&task, cx)
                    {
                        task.invite = true;
                        shell.editor_host.mentions.notifications.enqueue(task);
                        shell.run_inline_mention_work(cx);
                    }
                })),
                ..Default::default()
            },
        );
    }

    pub(super) fn run_inline_mention_work(&mut self, cx: &mut Context<Self>) {
        let mentions = &mut self.editor_host.mentions;
        if mentions.running
            || (mentions.notifications.is_empty() && !mentions.members.has_read_work())
        {
            return;
        }
        let Some(mut port) = mentions.port.take() else {
            return;
        };
        let port_generation = mentions.port_generation;
        let mut notification = mentions.notifications.take(true);
        while notification.as_ref().is_some_and(|task| {
            !(self.inline_mention_current(task, cx)
                && (!task.invite || self.inline_invite_current(task, cx)))
        }) {
            notification = self.editor_host.mentions.notifications.take(true);
        }
        let read = if notification.is_none() {
            self.editor_host.mentions.members.next_read()
        } else {
            None
        };
        if notification.is_none() && read.is_none() {
            self.editor_host.mentions.port = Some(port);
            return;
        }
        self.editor_host.mentions.running = true;
        if self.editor_host.mentions.members.publish() {
            self.wake_mention_editors(cx);
        }
        cx.spawn(async move |shell, cx| {
            if let Some(task) = notification {
                let current = shell
                    .update(cx, |shell, cx| {
                        if task.invite {
                            shell.inline_invite_current(&task, cx)
                        } else {
                            shell.inline_mention_current(&task, cx)
                        }
                    })
                    .unwrap_or(false);
                if current {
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
                    async {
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
                                            view.inline_mention_current(&task, cx)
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
                            mention_username(port.as_mut(), &task.scope, &input.user_id).await
                        } else {
                            None
                        };
                        let _ = shell.update(cx, |view, cx| {
                            view.finish_inline_mention(task, result, can_invite, username, cx);
                        });
                    }
                    .await;
                }
            } else if let Some(read) = read {
                let result = read.fetch(Some(port.as_mut())).await;
                let _ = shell.update(cx, |shell, cx| {
                    shell.sync_inline_mentions(cx);
                    shell.editor_host.mentions.members.complete(&read, result);
                });
            }
            let _ = shell.update(cx, |shell, cx| {
                let mentions = &mut shell.editor_host.mentions;
                if mentions.port_generation == port_generation {
                    mentions.port = Some(port);
                }
                mentions.running = false;
                shell.sync_inline_mentions(cx);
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

    fn finish_inline_mention(
        &mut self,
        task: PendingMention,
        outcome: Result<MentionOutcome, affine_client::remote::RemoteError>,
        can_invite: bool,
        username: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let sent = matches!(outcome, Ok(MentionOutcome::Sent(_)));
        match self.check_inline_mention(&task, cx) {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) => {
                self.report_mention_error(&err, sent, cx);
                return;
            }
        }
        let locale = self.state.locale();
        match outcome {
            Ok(MentionOutcome::Sent(receipt)) => {
                match self.state.store.attach_mention_receipt(
                    &task.event.doc_id,
                    task.stored_instance,
                    &task.event.anchor,
                    &receipt,
                ) {
                    Ok(true) => self.sync_editors_from_observer(cx),
                    Ok(false) => {}
                    Err(err) => {
                        self.report_mention_error(err.as_ref(), true, cx);
                        return;
                    }
                }
                if task.invite {
                    self.notify_success(Key::CollabMentionInvitedAndNotified.t(locale), cx);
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
}

impl crate::doc_store::DesktopDocStore {
    pub(super) fn attach_mention_receipt(
        &mut self,
        doc: &str,
        instance: u64,
        anchor: &blocksuite_playground_doc::session::MentionAnchor,
        receipt: &str,
    ) -> anyhow::Result<bool> {
        self.try_commit_inline_mark(doc, |entry| {
            if entry.session_instance_id() != instance {
                return Ok(false);
            }
            Ok(entry
                .ensure_session()?
                .attach_mention_notification(anchor, receipt)?
                .is_some())
        })
    }
}
