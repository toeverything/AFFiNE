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
                MobileSheet::ConfirmDeleteDoc | MobileSheet::ConfirmTrashDoc
            ) {
                return false;
            }
            state.close_sheet(now_ms);
            return true;
        }
        _ => {}
    }

    match state.active_sheet {
        MobileSheet::WorkspaceSelector => {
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
        MobileSheet::None => false,
    }
}
