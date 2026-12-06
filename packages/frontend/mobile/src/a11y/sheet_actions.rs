//! Semantic accessibility actions on the nodes of the open modal bottom sheet.

use affine_client::{BreadcrumbAction, ContextState, LocationChoice, Origin};

use crate::state::{
    DocAction, ExperimentalFlag, MobileAppState, MobileRoute, MobileSheet, VIEW_MODE_SWITCH,
};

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
                if state.cloud.active_account_info().is_some() {
                    state.open_sheet_from(
                        MobileSheet::Account,
                        Some("mobile.sheet.ws.sign_in_btn"),
                        now_ms,
                    );
                } else {
                    state.open_sign_in_sheet(
                        None,
                        Some(MobileSheet::WorkspaceSelector),
                        Some("mobile.sheet.ws.sign_in_btn"),
                        now_ms,
                    );
                }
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
        MobileSheet::Backlinks => {
            let Some(rest) = node_id.strip_prefix("mobile.sheet.backlink.") else {
                return false;
            };
            let Ok(idx) = rest.parse::<usize>() else {
                return false;
            };
            let doc_id = match &state.route {
                MobileRoute::Page(id) => id.clone(),
                _ => return false,
            };
            let bl = state.backlinks_for(&doc_id);
            let Some(item) = bl.items.get(idx) else {
                return false;
            };
            let src_id = item.source_doc_id.clone();
            let block_id = item.source_block_id.clone();
            state.close_sheet(now_ms);
            state.open_doc(
                &src_id,
                Origin::Backlink {
                    source_doc_id: doc_id,
                    block_id: Some(block_id),
                },
            );
            true
        }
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
            match action {
                DocAction::DefaultMode(mode) => {
                    state.close_sheet(now_ms);
                    state.set_doc_primary_mode_scoped(&ws_id, &doc_id, mode)
                }
                DocAction::Favorite { .. } => {
                    let ok = state.toggle_favorite_scoped(&ws_id, &doc_id);
                    state.close_sheet(now_ms);
                    ok
                }
                DocAction::Share => {
                    state.open_share_sheet(&doc_id, Some("mobile.page.more_btn"), now_ms)
                }
                DocAction::History => {
                    state.open_history_sheet(&doc_id, Some("mobile.page.more_btn"), now_ms)
                }
                DocAction::ViewInfo
                | DocAction::LocationTrail
                | DocAction::Toc
                | DocAction::JournalConflicts => {
                    let sheet = match action {
                        DocAction::ViewInfo => MobileSheet::DocInfo,
                        DocAction::LocationTrail => MobileSheet::LocationAndTrail,
                        DocAction::Toc => MobileSheet::Toc,
                        _ => MobileSheet::JournalConflicts,
                    };
                    state.open_sheet_from(sheet, Some("mobile.page.more_btn"), now_ms);
                    true
                }
                DocAction::Trash => state.move_doc_to_trash_scoped(&ws_id, &doc_id, now_ms),
            }
        }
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
            let ws_id = state.active_workspace_id().to_string();
            let Some(doc_id) = state.page_doc_id().map(str::to_string) else {
                return false;
            };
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
        MobileSheet::WorkspaceDrawer => match node_id {
            "mobile.drawer.close_btn" => {
                state.close_sheet(now_ms);
                true
            }
            "mobile.drawer.account_btn" => {
                if state.cloud.active_account_info().is_some() {
                    state.open_sheet_from(
                        MobileSheet::Account,
                        Some("mobile.drawer.account_btn"),
                        now_ms,
                    );
                } else {
                    state.open_sign_in_sheet(
                        None,
                        Some(MobileSheet::WorkspaceDrawer),
                        Some("mobile.drawer.account_btn"),
                        now_ms,
                    );
                }
                true
            }
            "mobile.drawer.enable_cloud_btn" => {
                let ws_id = state.active_workspace_id().to_string();
                state.start_enable_cloud_for_workspace(
                    &ws_id,
                    Some("mobile.drawer.enable_cloud_btn"),
                    now_ms,
                );
                true
            }
            "mobile.drawer.switch_ws_btn" => {
                state.open_sheet_from(
                    MobileSheet::WorkspaceSelector,
                    Some("mobile.drawer.switch_ws_btn"),
                    now_ms,
                );
                true
            }
            "mobile.drawer.new_doc_btn" => {
                state.close_sheet(now_ms);
                state.create_doc(None, now_ms);
                true
            }
            "mobile.drawer.filter_bar" => true,
            "mobile.drawer.filter_clear_btn" => {
                let had_filter = !state.drawer_filter.is_empty();
                state.set_drawer_filter("");
                had_filter
            }
            _ => {
                let doc_id = node_id
                    .strip_prefix("mobile.drawer.fav.")
                    .or_else(|| node_id.strip_prefix("mobile.drawer.recent."))
                    .or_else(|| node_id.strip_prefix("mobile.drawer.doc."));
                let Some(doc_id) = doc_id else {
                    return false;
                };
                if state.doc_by_id(doc_id).is_none() {
                    return false;
                }
                state.open_document(doc_id, now_ms);
                true
            }
        },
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
                if let Some(info) = state.cloud.active_account_info().cloned() {
                    let pending = state.pending_updates_for_scope(&info.scope);
                    state.request_sign_out(&info.scope, pending, now_ms);
                    true
                } else {
                    false
                }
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
        | MobileSheet::None => false,
    }
}
