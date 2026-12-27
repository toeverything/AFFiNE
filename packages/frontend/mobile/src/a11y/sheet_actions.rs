//! Semantic accessibility actions on the nodes of the open modal bottom sheet.

use affine_client::{BreadcrumbAction, ContextState, LocationChoice};
use affine_i18n::Key;

use crate::state::{DocAction, ExperimentalFlag, MobileAppState, MobileSheet, VIEW_MODE_SWITCH};
use crate::views::{doc_info_databases as databases, doc_info_editors as editors};

pub(super) fn perform_sheet_a11y_action(
    state: &mut MobileAppState,
    node_id: &str,
    now_ms: f64,
) -> bool {
    match node_id {
        "app.sheet.dialog" => return true,
        "mobile.sheet.done_btn" => {
            if matches!(
                state.active_sheet,
                MobileSheet::ConfirmDeleteDoc
                    | MobileSheet::ConfirmTrashDoc
                    | MobileSheet::AddServer
                    | MobileSheet::DocActions
            ) {
                return false;
            }
            state.close_sheet(now_ms);
            return true;
        }
        _ => {}
    }

    match state.active_sheet {
        MobileSheet::WorkspaceSelector => match node_id {
            "mobile.sheet.ws.members_btn" => state.open_members_sheet(Some(node_id), now_ms),
            "mobile.sheet.ws.enable_cloud_btn" => {
                let ws_id = state.active_workspace_id().to_string();
                state.start_enable_cloud_for_workspace(
                    &ws_id,
                    Some("mobile.sheet.ws.enable_cloud_btn"),
                    now_ms,
                );
                true
            }
            "mobile.sheet.ws.add_server_btn" => {
                state.open_add_server_sheet(Some("mobile.sheet.ws.add_server_btn"), now_ms)
            }
            "mobile.sheet.ws.sign_in_btn" => {
                state
                    .cloud
                    .select_server(affine_client::DEFAULT_CLOUD_SERVER_ID);
                state.open_sign_in_sheet(
                    None,
                    Some(MobileSheet::WorkspaceSelector),
                    Some("mobile.sheet.ws.sign_in_btn"),
                    now_ms,
                );
                true
            }
            _ => {
                let Some(ws_id) = node_id.strip_prefix("mobile.sheet.ws.") else {
                    return false;
                };
                let Some(idx) = state
                    .workspace_store
                    .iter()
                    .position(|w| w.summary.id == ws_id)
                else {
                    return false;
                };
                state.select_workspace(idx, now_ms);
                true
            }
        },
        MobileSheet::LocationAndTrail => {
            if node_id == "mobile.sheet.use_trail_btn" {
                let cur_seq = state
                    .active_workspace()
                    .history
                    .current()
                    .map(|e| e.seq)
                    .unwrap_or(0);
                state.pick_location(cur_seq, Some(LocationChoice::UseTrail), now_ms);
                return true;
            }
            if let Some(rest) = node_id.strip_prefix("mobile.sheet.trail.") {
                let Ok(idx) = rest.parse::<usize>() else {
                    return false;
                };
                let derivation = state.derive_breadcrumb();
                let trail = if derivation.can_return_to_trail {
                    &derivation.recoverable_trail
                } else {
                    &derivation.trail
                };
                let Some(step) = trail.get(idx) else {
                    return false;
                };
                let is_cur = step.is_current;
                let seq = step.seq;
                if !is_cur {
                    state.click_breadcrumb(
                        &BreadcrumbAction::NavigateHistoryAnchor { anchor_seq: seq },
                        now_ms,
                    );
                }
                state.close_sheet(now_ms);
                return true;
            }
            if let Some(rest) = node_id.strip_prefix("mobile.sheet.loc.") {
                let Ok(idx) = rest.parse::<usize>() else {
                    return false;
                };
                let cur_seq = state
                    .active_workspace()
                    .history
                    .current()
                    .map(|e| e.seq)
                    .unwrap_or(0);
                let derivation = state.derive_breadcrumb();
                let Some(opt) = derivation.current_doc_locations.get(idx) else {
                    return false;
                };
                state.pick_location(
                    cur_seq,
                    Some(LocationChoice::Location(opt.location.clone())),
                    now_ms,
                );
                return true;
            }
            if let Some(rest) = node_id.strip_prefix("mobile.sheet.owner_loc.") {
                let Ok(idx) = rest.parse::<usize>() else {
                    return false;
                };
                let derivation = state.derive_breadcrumb();
                let ContextState::MultiLocation {
                    owner_seq, options, ..
                } = derivation.context
                else {
                    return false;
                };
                let Some(opt) = options.get(idx) else {
                    return false;
                };
                state.pick_location(
                    owner_seq,
                    Some(LocationChoice::Location(opt.location.clone())),
                    now_ms,
                );
                return true;
            }
            false
        }
        MobileSheet::ExplorerDocActions | MobileSheet::ExplorerMenu | MobileSheet::Export => false,
        MobileSheet::DocActions => {
            let ws_id = state.active_workspace_id().to_string();
            let Some(doc_id) = state.page_doc_id().map(str::to_string) else {
                return false;
            };
            if let Some((mode, _, _)) = VIEW_MODE_SWITCH.iter().find(|(_, _, id)| *id == node_id) {
                state.set_page_view_mode(&doc_id, *mode, now_ms);
                return true;
            }
            let Some(action) = state
                .doc_actions(&doc_id)
                .into_iter()
                .find(|a| a.a11y_id() == node_id)
            else {
                return false;
            };
            if !state.doc_action_enabled(&doc_id, action) {
                return false;
            }
            match action {
                DocAction::DefaultMode(mode) => {
                    state.close_sheet(now_ms);
                    state.set_doc_primary_mode_scoped(&ws_id, &doc_id, mode)
                }
                DocAction::Favorite { .. } => {
                    let ok = state.toggle_favorite_scoped(&ws_id, &doc_id);
                    if ok {
                        state.show_favorite_toast_for(&ws_id, &doc_id, now_ms);
                    }
                    state.close_sheet(now_ms);
                    ok
                }
                DocAction::Share => {
                    state.open_share_sheet(&doc_id, Some("mobile.page.more_btn"), now_ms)
                }
                DocAction::History => {
                    state.open_history_sheet(&doc_id, Some("mobile.page.more_btn"), now_ms)
                }
                DocAction::Comments => {
                    state.open_comments_sheet(&doc_id, Some("mobile.page.more_btn"), now_ms)
                }
                DocAction::ViewInfo
                | DocAction::Toc
                | DocAction::JournalConflicts
                | DocAction::Export => {
                    let sheet = match action {
                        DocAction::ViewInfo => MobileSheet::DocInfo,
                        DocAction::Toc => MobileSheet::Toc,
                        DocAction::Export => MobileSheet::Export,
                        _ => MobileSheet::JournalConflicts,
                    };
                    state.open_sheet_from(sheet, Some("mobile.page.more_btn"), now_ms);
                    true
                }
                DocAction::JournalActivity => state.open_journal_activity(now_ms),
                DocAction::Trash => state.request_trash_doc_scoped(
                    &ws_id,
                    &doc_id,
                    Some("mobile.page.more_btn"),
                    now_ms,
                ),
                // The shell runs it in `perform_context_a11y_action`.
                DocAction::Contributed { .. } => false,
            }
        }
        MobileSheet::AppearancePicker
        | MobileSheet::FontStylePicker
        | MobileSheet::LanguagePicker => state
            .active_sheet
            .setting_picker()
            .is_some_and(|kind| state.select_setting_picker_option(kind, node_id, now_ms)),
        MobileSheet::Experimental => {
            let Some(flag) = ExperimentalFlag::ALL
                .into_iter()
                .find(|f| f.a11y_id() == node_id)
            else {
                return false;
            };
            state.toggle_experimental_flag(flag);
            true
        }
        MobileSheet::DocInfo => {
            if node_id == "mobile.sheet.doc_info.location_trail" {
                state.open_sheet_from(
                    MobileSheet::LocationAndTrail,
                    Some("mobile.page.more_btn"),
                    now_ms,
                );
                return true;
            }
            if let Some(id) = node_id.strip_prefix("mobile.sheet.doc_info.crumb.") {
                return state
                    .page_session
                    .doc_info
                    .as_ref()
                    .and_then(|info| {
                        info.breadcrumb
                            .crumbs
                            .iter()
                            .position(|crumb| crumb.id == id)
                    })
                    .is_some_and(|index| state.activate_doc_info_crumb(index, now_ms));
            }
            if let Some(index) = node_id
                .strip_prefix("mobile.sheet.backlink.")
                .and_then(|id| id.parse().ok())
            {
                return state.activate_doc_info_backlink(index, now_ms);
            }
            match node_id {
                "mobile.sheet.doc_info.outgoing_links" => return state.toggle_doc_info_outgoing(),
                "mobile.sheet.doc_info.backlinks" => return state.toggle_doc_info_backlinks(),
                "mobile.sheet.doc_info.properties_toggle" => {
                    return state.toggle_doc_info_properties();
                }
                editors::DOC_INFO_ADD_PROPERTY => return state.toggle_doc_info_add_property(),
                editors::DOC_INFO_DATE_PREV => return state.shift_doc_property_month(-1),
                editors::DOC_INFO_DATE_NEXT => return state.shift_doc_property_month(1),
                _ => {}
            }
            let rows = state
                .page_session
                .doc_info
                .as_ref()
                .map_or(0, |info| info.database_rows.len());
            for index in 0..rows {
                if node_id == databases::doc_info_database_id(index) {
                    return state.toggle_doc_info_database_row(index);
                }
                if node_id == databases::doc_info_database_doc_id(index) {
                    return state.activate_doc_info_database_doc(index, now_ms);
                }
            }
            if let Some(index) = node_id
                .strip_prefix("mobile.sheet.doc_info.outgoing.")
                .and_then(|id| id.parse().ok())
            {
                return state.activate_doc_info_outgoing(index, now_ms);
            }
            let ws_id = state.active_workspace_id().to_string();
            let Some(doc_id) = state.page_doc_id().map(str::to_string) else {
                return false;
            };
            if let Some(property_id) =
                node_id.strip_prefix(crate::views::doc_info_properties::DOC_INFO_PROPERTY_PREFIX)
            {
                if let Some(changed) =
                    state.activate_builtin_doc_property_state(&ws_id, &doc_id, property_id)
                {
                    return changed;
                }
                // A checkbox toggles, and another value opens its editor.
                return match state.toggled_doc_property(&doc_id, property_id) {
                    Some(value) => {
                        state.set_doc_property_scoped(&ws_id, &doc_id, property_id, &value)
                    }
                    None => state.toggle_doc_property_edit(property_id),
                };
            }
            let Some(tags) = node_id
                .strip_prefix("mobile.sheet.doc_info.tag.")
                .filter(|tag| {
                    state
                        .active_workspace()
                        .tags
                        .iter()
                        .any(|(id, _)| id == tag)
                })
                .and_then(|tag| state.toggled_doc_tags(&doc_id, tag))
            else {
                return false;
            };
            state.set_doc_tags_scoped(&ws_id, &doc_id, tags)
        }
        MobileSheet::JournalActivity => node_id
            .strip_prefix("mobile.sheet.journal_activity.")
            .and_then(|rest| rest.split_once('.'))
            .is_some_and(|(_, doc_id)| {
                let doc_id = doc_id.to_string();
                state.activate_journal_activity(&doc_id, now_ms)
            }),
        MobileSheet::Toc => {
            let Some(entry) = node_id
                .strip_prefix("mobile.sheet.toc.")
                .and_then(|i| i.parse::<usize>().ok())
                .and_then(|i| state.page_session.toc.get(i))
            else {
                return false;
            };
            let heading = entry.heading.clone();
            state.reveal_toc_entry(heading, now_ms);
            true
        }
        MobileSheet::JournalConflicts => {
            let listed = |id: &str| state.listed_journal_conflicts().iter().any(|d| d.id == id);
            if let Some(id) = node_id.strip_prefix("mobile.sheet.journal_conflict.doc.")
                && listed(id)
            {
                let id = id.to_string();
                state.close_sheet(now_ms);
                state.open_document(&id, now_ms);
                return true;
            }
            if let Some(id) = node_id.strip_prefix("mobile.sheet.journal_conflict.edit.")
                && listed(id)
            {
                let id = id.to_string();
                state.open_journal_conflict_ops(&id, now_ms);
                return true;
            }
            false
        }
        MobileSheet::JournalConflictOps => {
            let ws_id = state.active_workspace_id().to_string();
            let Some(doc_id) = state.journal_conflict_target().map(str::to_string) else {
                return false;
            };
            match node_id {
                "mobile.sheet.journal_conflict.remove_mark" => {
                    state.close_sheet(now_ms);
                    state.remove_journal_date_scoped(&ws_id, &doc_id)
                }
                "mobile.sheet.journal_conflict.trash" => state.request_trash_doc_scoped(
                    &ws_id,
                    &doc_id,
                    Some("mobile.sheet.journal_conflict.trash"),
                    now_ms,
                ),
                _ => false,
            }
        }
        MobileSheet::ConfirmDeleteDoc | MobileSheet::ConfirmTrashDoc => {
            let kind = if state.active_sheet == MobileSheet::ConfirmTrashDoc {
                "trash"
            } else {
                "delete"
            };
            let pending = |rest: &str| {
                crate::decode_scoped_doc_target(rest)
                    .filter(|(w, d)| {
                        state
                            .pending_delete_target
                            .as_ref()
                            .is_some_and(|(pw, pd)| pw == w && pd == d)
                    })
                    .map(|(w, d)| (w.to_string(), d.to_string()))
            };
            if let Some(rest) = node_id.strip_prefix(&format!("app.sheet.{kind}_cancel.")) {
                if pending(rest).is_some() {
                    state.close_sheet(now_ms);
                    return true;
                }
                return false;
            }
            if let Some(rest) = node_id.strip_prefix(&format!("app.sheet.{kind}_confirm."))
                && let Some((ws_id, doc_id)) = pending(rest)
            {
                return if kind == "trash" {
                    state.move_doc_to_trash_scoped(&ws_id, &doc_id, now_ms)
                } else {
                    state.delete_doc_permanently_scoped(&ws_id, &doc_id, now_ms)
                };
            }
            false
        }
        MobileSheet::SignIn => {
            if node_id == "mobile.sheet.sign_in.add_server_btn" {
                return state
                    .open_add_server_sheet(Some("mobile.sheet.sign_in.add_server_btn"), now_ms);
            }
            if node_id == "mobile.sheet.sign_in.change_email_btn" {
                state.cloud.bump_cloud_generation();
                if let Some(flow) = state.cloud.sign_in_flow.as_mut() {
                    flow.cancel();
                }
                state.cloud.sign_in_error = None;
                state.cloud.sign_in_focused_field = crate::state::SignInField::Email;
                return true;
            }
            if let Some(server_id) = node_id.strip_prefix("mobile.sheet.sign_in.server.") {
                state.cloud.select_server(server_id);
                state.cloud.ensure_sign_in_flow();
                return true;
            }
            matches!(
                node_id,
                "mobile.sheet.sign_in.email_field"
                    | "mobile.sheet.sign_in.password_field"
                    | "mobile.sheet.sign_in.code_field"
                    | "mobile.sheet.sign_in.captcha_field"
            )
        }
        MobileSheet::AddServer => match node_id {
            "mobile.sheet.add_server.back_btn" => {
                state.open_sign_in_sheet(None, None, None, now_ms);
                true
            }
            "mobile.sheet.add_server.connect_btn" => state.submit_add_server_local(now_ms).is_ok(),
            "mobile.sheet.add_server.url_field" => true,
            _ => false,
        },
        MobileSheet::Account => match node_id {
            "mobile.sheet.account.sign_in_btn" => {
                state.open_sign_in_sheet(
                    None,
                    Some(MobileSheet::Account),
                    Some("mobile.sheet.account.sign_in_btn"),
                    now_ms,
                );
                true
            }
            "mobile.sheet.account.reauth_btn" => {
                if let Some(info) = state.cloud.active_account_info().cloned() {
                    state.open_sign_in_sheet(
                        Some(&info.scope),
                        Some(MobileSheet::Account),
                        Some("mobile.sheet.account.reauth_btn"),
                        now_ms,
                    );
                    true
                } else {
                    false
                }
            }
            "mobile.sheet.account.enable_cloud_btn" => {
                let ws_id = state.active_workspace_id().to_string();
                state.start_enable_cloud_for_workspace(
                    &ws_id,
                    Some("mobile.sheet.account.enable_cloud_btn"),
                    now_ms,
                );
                true
            }
            "mobile.sheet.account.sign_out_btn" => {
                state.cloud.pending_device_revoke = None;
                if let Some(info) = state.cloud.active_account_info().cloned() {
                    let pending = state.pending_updates_for_scope(&info.scope);
                    state.request_sign_out(&info.scope, pending, now_ms);
                    true
                } else {
                    false
                }
            }
            "mobile.sheet.account.device_revoke_cancel" => {
                if state.cloud.cloud_request_in_flight {
                    return false;
                }
                state.cloud.pending_device_revoke.take().is_some()
            }
            "mobile.sheet.account.devices_sign_out_all" => state.cloud.trigger_revoke_all_devices(),
            "mobile.sheet.account.device_revoke_confirm" => {
                if state.cloud.cloud_request_in_flight {
                    return false;
                }
                let Some(pending) = state.cloud.pending_device_revoke.take() else {
                    return false;
                };
                let Some(info) = state.cloud.active_account_info().cloned() else {
                    return false;
                };
                if pending.scope != info.scope
                    || pending.session_epoch != state.cloud.session_epoch_for(&info.scope)
                {
                    return false;
                }
                match pending.target {
                    crate::state::PendingDeviceRevokeTarget::Single {
                        session_id,
                        is_current,
                        ..
                    } => {
                        let Some(sess) = state
                            .cloud
                            .active_sessions
                            .get(&info.scope)
                            .and_then(|list| list.iter().find(|s| s.id == session_id))
                            .cloned()
                        else {
                            return false;
                        };
                        if is_current
                            || crate::state::is_current_device_session(
                                &sess,
                                state.cloud.auth.session_id(&info.scope),
                            )
                        {
                            let pending_count = state.pending_updates_for_scope(&info.scope);
                            state.request_sign_out(&info.scope, pending_count, now_ms);
                            true
                        } else {
                            false
                        }
                    }
                    crate::state::PendingDeviceRevokeTarget::All => {
                        let has_multiple = state
                            .cloud
                            .active_sessions
                            .get(&info.scope)
                            .is_some_and(|list| list.len() > 1);
                        if !state.cloud.device_revoke_all_supported || !has_multiple {
                            return false;
                        }
                        let pending_count = state.pending_updates_for_scope(&info.scope);
                        state.request_revoke_all_sessions(
                            &info.scope,
                            pending.session_epoch,
                            pending_count,
                            now_ms,
                        );
                        true
                    }
                }
            }
            id if id.starts_with("mobile.sheet.account.device_sign_out.") => {
                let Some(idx) = id
                    .strip_prefix("mobile.sheet.account.device_sign_out.")
                    .and_then(|s| s.parse::<usize>().ok())
                else {
                    return false;
                };
                let fallback = Key::MobileShellDeviceFallbackName.t(state.locale());
                state.cloud.trigger_device_sign_out_row(idx, fallback)
            }
            _ => false,
        },
        MobileSheet::ConfirmSignOut => match node_id {
            "mobile.sheet.sign_out.wait_btn" => {
                state
                    .resolve_sign_out_choice(affine_client::SignOutChoice::WaitUntilSynced, now_ms);
                true
            }
            "mobile.sheet.sign_out.save_local_btn" => {
                state.resolve_sign_out_choice(
                    affine_client::SignOutChoice::SaveLocalCopyThenSignOut,
                    now_ms,
                );
                true
            }
            "mobile.sheet.sign_out.discard_btn" => {
                state.resolve_sign_out_choice(
                    affine_client::SignOutChoice::DiscardUnsyncedAndSignOut,
                    now_ms,
                );
                true
            }
            _ => false,
        },
        MobileSheet::EnableCloud => {
            if node_id == "mobile.sheet.enable_cloud.cancel_btn" {
                state.cloud.bump_cloud_generation();
                state.cloud.clear_enable_cloud_state();
                state.close_sheet(now_ms);
                return true;
            }
            if let Some(rest) = node_id.strip_prefix("mobile.sheet.enable_cloud.candidate.")
                && let Ok(idx) = rest.parse::<usize>()
                && let Some(cand) = state.cloud.enable_cloud_candidates.get(idx).cloned()
            {
                state.cloud.enable_cloud_selected_candidate = Some(cand);
                return true;
            }
            if node_id == "mobile.sheet.enable_cloud.adopt_btn" {
                let locale = state.locale();
                let cand = state
                    .cloud
                    .enable_cloud_selected_candidate
                    .clone()
                    .or_else(|| state.cloud.enable_cloud_candidates.first().cloned());
                if let (Some(c), Some(ec)) = (cand, state.cloud.enable_cloud.as_mut()) {
                    match ec.adopt(&c) {
                        Ok(()) => {
                            state.cloud.enable_cloud_candidates.clear();
                            state.cloud.enable_cloud_error = None;
                        }
                        Err(err) => {
                            state.cloud.enable_cloud_error =
                                Some(crate::state::format_client_error(&err, locale));
                        }
                    }
                    return true;
                }
            }
            false
        }
        // The collaboration sheets start host requests in `perform_collab_a11y_action`.
        MobileSheet::Members
        | MobileSheet::InviteAccept
        | MobileSheet::Share
        | MobileSheet::History
        | MobileSheet::Comments
        | MobileSheet::Notifications
        | MobileSheet::Contributed
        | MobileSheet::None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::perform_sheet_a11y_action;
    use crate::state::MobileSheet;

    #[test]
    fn doc_actions_a11y_omits_done_btn_and_reports_disabled_readonly_rows() {
        let mut state = crate::seed_showcase_state(
            crate::Locale::En,
            ui_tokens::ThemeMode::Light,
            "2026-12-15",
        );
        state.open_doc(
            "doc-arch",
            affine_client::Origin::Direct(affine_client::DirectKind::Home),
        );
        state
            .active_workspace_mut()
            .set_doc_role("doc-arch", crate::state::DocRole::Reader);
        state.open_sheet(MobileSheet::DocActions, 1.0);

        let tree = crate::a11y::build_accessibility_tree(&mut state, 390.0, 844.0);
        assert!(!tree.nodes.contains_key("mobile.sheet.done_btn"));
        assert!(
            tree.nodes["mobile.sheet.doc_action.default_mode"]
                .state
                .disabled
        );
        assert!(tree.nodes["mobile.sheet.doc_action.trash"].state.disabled);
        assert!(
            !tree.nodes["mobile.sheet.doc_action.favorite"]
                .state
                .disabled
        );

        assert!(!perform_sheet_a11y_action(
            &mut state,
            "mobile.sheet.done_btn",
            2.0
        ));
        assert!(!perform_sheet_a11y_action(
            &mut state,
            "mobile.sheet.doc_action.default_mode",
            2.0
        ));
        assert!(!perform_sheet_a11y_action(
            &mut state,
            "mobile.sheet.doc_action.trash",
            2.0
        ));
        assert!(perform_sheet_a11y_action(
            &mut state,
            "mobile.sheet.doc_action.favorite",
            2.0
        ));
    }
}
