//! Page-route accessibility tree builder (breadcrumb landmark, drawer button, journal week
//! strip, document title heading, backlinks pill, trash actions, and block-level semantic nodes).

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState, ContextState,
};
use ui_kit::{
    BreadcrumbBarConfig, BreadcrumbBarLayout, BreadcrumbItem, BreadcrumbItemKind,
    layout_breadcrumb_bar,
};

use crate::state::{MobileAppState, MobileDocBlock, MobileSheet};

use super::SafeAreaMetrics;

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_page_a11y_nodes(
    state: &mut MobileAppState,
    doc_id: &str,
    content_left: f32,
    content_w: f32,
    safe: SafeAreaMetrics,
    is_rtl: bool,
    measured_breadcrumb: Option<&BreadcrumbBarLayout>,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    root_children: &mut Vec<String>,
    main_children: &mut Vec<String>,
) {
    let locale = state.locale();
    let strings = locale.strings();
    let safe_top = safe.top;
    let derivation = state.derive_breadcrumb();
    let toggles_readonly = !derivation.in_trash && state.page_toggles_readonly(doc_id);
    let toggle_w = if toggles_readonly { 48.0 } else { 0.0 };

    if !derivation.should_hide_bar_on_mobile && !derivation.crumbs.is_empty() {
        let nav_bc_id = "app.nav.breadcrumb".to_string();
        let owned_layout;
        let layout = if let Some(pre) = measured_breadcrumb {
            pre
        } else {
            let items: Vec<BreadcrumbItem> = derivation
                .crumbs
                .iter()
                .map(|c| {
                    let label = if c.is_switcher {
                        match &derivation.context {
                            ContextState::MultiLocation {
                                count,
                                owner_doc_id,
                                owner_doc_title,
                                ..
                            } if owner_doc_id != doc_id => strings
                                .compact_owner_multi_location_label(
                                    locale,
                                    owner_doc_title,
                                    *count,
                                ),
                            ContextState::MultiLocation { count, .. } => {
                                strings.multi_location_label(locale, *count)
                            }
                            _ => c.label.clone(),
                        }
                    } else if c.id == "root:trash" {
                        strings.trash.to_string()
                    } else if c.id == "root:journals" {
                        strings.tab_journals.to_string()
                    } else {
                        c.label.clone()
                    };
                    BreadcrumbItem {
                        id: c.id.clone(),
                        label,
                        kind: if c.is_current {
                            BreadcrumbItemKind::Current
                        } else if c.is_switcher {
                            BreadcrumbItemKind::Switcher
                        } else {
                            BreadcrumbItemKind::Segment
                        },
                        clickable: !c.is_current,
                    }
                })
                .collect();
            owned_layout = layout_breadcrumb_bar(
                &items,
                &BreadcrumbBarConfig::new(content_w, locale.direction())
                    .with_font_scale(state.font_scale),
            );
            &owned_layout
        };

        let mut bc_children = Vec::new();
        for slot in &layout.slots {
            let node_id = format!("breadcrumb.slot.{}", slot.id);
            let is_ellipsis = slot.kind == ui_kit::BreadcrumbSlotKind::Ellipsis;
            let a11y_name = if slot.kind == ui_kit::BreadcrumbSlotKind::Switcher {
                match &derivation.context {
                    ContextState::MultiLocation {
                        count,
                        owner_doc_id,
                        owner_doc_title,
                        ..
                    } if owner_doc_id != doc_id => {
                        strings.owner_multi_location_label(locale, owner_doc_title, *count)
                    }
                    _ => slot.full_title.clone(),
                }
            } else {
                slot.full_title.clone()
            };
            nodes.insert(
                node_id.clone(),
                AccessibilityNode {
                    id: node_id.clone(),
                    role: if is_ellipsis {
                        AccessibilityRole::Button
                    } else {
                        AccessibilityRole::Link
                    },
                    name: a11y_name,
                    value: None,
                    state: AccessibilityState {
                        current: slot.is_current,
                        expanded: if is_ellipsis
                            || slot.kind == ui_kit::BreadcrumbSlotKind::Switcher
                        {
                            Some(state.active_sheet == MobileSheet::LocationAndTrail)
                        } else {
                            None
                        },
                        ..AccessibilityState::default()
                    },
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: content_left + slot.x,
                        y: safe_top + 52.0,
                        width: slot.width,
                        height: slot.height,
                    },
                    children: Vec::new(),
                },
            );
            bc_children.push(node_id);
        }

        nodes.insert(
            nav_bc_id.clone(),
            AccessibilityNode {
                id: nav_bc_id.clone(),
                role: AccessibilityRole::Navigation,
                name: "Breadcrumb".to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left,
                    y: safe_top + 52.0,
                    width: content_w,
                    height: layout.height,
                },
                children: bc_children,
            },
        );
        root_children.push(nav_bc_id);
    }

    let drawer_id = "mobile.page.drawer_btn".to_string();
    nodes.insert(
        drawer_id.clone(),
        AccessibilityNode {
            id: drawer_id.clone(),
            role: AccessibilityRole::Button,
            name: strings.open_drawer_label.to_string(),
            value: None,
            state: AccessibilityState {
                expanded: Some(state.active_sheet == MobileSheet::WorkspaceDrawer),
                ..AccessibilityState::default()
            },
            focused: false,
            bounds: AccessibilityBounds {
                x: if is_rtl {
                    content_left + 56.0 + toggle_w
                } else {
                    content_left + (content_w - 100.0 - toggle_w).max(0.0)
                },
                y: safe_top + 4.0,
                width: 44.0,
                height: 44.0,
            },
            children: Vec::new(),
        },
    );
    main_children.push(drawer_id);

    if toggles_readonly {
        let toggle_id = "mobile.page.readonly_toggle".to_string();
        let readonly = state.page_readonly(doc_id);
        nodes.insert(
            toggle_id.clone(),
            AccessibilityNode {
                id: toggle_id.clone(),
                role: AccessibilityRole::Button,
                name: if readonly {
                    strings.readonly_toggle_read_only
                } else {
                    strings.readonly_toggle_editing
                }
                .to_string(),
                value: None,
                state: AccessibilityState {
                    checked: Some(readonly),
                    ..AccessibilityState::default()
                },
                focused: false,
                bounds: AccessibilityBounds {
                    x: if is_rtl {
                        content_left + 56.0
                    } else {
                        content_left + (content_w - 100.0).max(0.0)
                    },
                    y: safe_top + 4.0,
                    width: 44.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(toggle_id);
    }

    if !derivation.in_trash {
        let more_id = "mobile.page.more_btn".to_string();
        nodes.insert(
            more_id.clone(),
            AccessibilityNode {
                id: more_id.clone(),
                role: AccessibilityRole::Button,
                name: strings.doc_actions_title.to_string(),
                value: None,
                state: AccessibilityState {
                    expanded: Some(state.active_sheet == MobileSheet::DocActions),
                    ..AccessibilityState::default()
                },
                focused: false,
                bounds: AccessibilityBounds {
                    x: if is_rtl {
                        content_left + 8.0
                    } else {
                        content_left + (content_w - 52.0).max(0.0)
                    },
                    y: safe_top + 4.0,
                    width: 44.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(more_id);
    }

    if !derivation.in_trash {
        main_children.extend(insert_journal_strip_nodes(
            state,
            doc_id,
            content_left,
            content_w,
            safe_top,
            is_rtl,
            nodes,
        ));
    }

    let doc_opt = state.doc_by_id(doc_id).cloned();
    let ws_id = state.active_workspace_id().to_string();
    let Some(doc) = doc_opt else {
        let nf_id = "mobile.page.not_found_back_btn".to_string();
        nodes.insert(
            nf_id.clone(),
            AccessibilityNode {
                id: nf_id.clone(),
                role: AccessibilityRole::Button,
                name: strings.back_label.to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + (content_w - 120.0).max(0.0) * 0.5,
                    y: safe_top + 200.0,
                    width: 120.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(nf_id);
        return;
    };

    if derivation.in_trash {
        let scoped = crate::encode_scoped_doc_target(&ws_id, doc_id);
        let restore_id = format!("mobile.page.trash_restore_btn.{scoped}");
        nodes.insert(
            restore_id.clone(),
            AccessibilityNode {
                id: restore_id.clone(),
                role: AccessibilityRole::Button,
                name: strings.restore_doc_label.to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + 16.0,
                    y: safe_top + 114.0,
                    width: 72.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(restore_id);

        let delete_id = format!("mobile.page.trash_delete_btn.{scoped}");
        nodes.insert(
            delete_id.clone(),
            AccessibilityNode {
                id: delete_id.clone(),
                role: AccessibilityRole::Button,
                name: strings.delete_permanently_label.to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + 96.0,
                    y: safe_top + 114.0,
                    width: 120.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(delete_id);
    }

    let backlinks_id = "page.backlinks.pill".to_string();
    let bl = state.backlinks_for(doc_id);
    nodes.insert(
        backlinks_id.clone(),
        AccessibilityNode {
            id: backlinks_id.clone(),
            role: AccessibilityRole::Button,
            name: strings.backlinks_pill_label(
                locale,
                bl.items.len(),
                bl.completeness == affine_client::BacklinkCompleteness::Ready,
            ),
            value: None,
            state: AccessibilityState {
                expanded: Some(state.active_sheet == MobileSheet::Backlinks),
                ..AccessibilityState::default()
            },
            focused: false,
            bounds: AccessibilityBounds {
                x: content_left + 16.0,
                y: safe_top + 108.0,
                width: (content_w - 32.0).max(44.0),
                height: 44.0,
            },
            children: Vec::new(),
        },
    );
    main_children.push(backlinks_id);

    let title_id = "mobile.page.title".to_string();
    nodes.insert(
        title_id.clone(),
        AccessibilityNode {
            id: title_id.clone(),
            role: AccessibilityRole::Heading,
            name: doc.display_title(locale),
            value: None,
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: content_left + 16.0,
                y: safe_top + 114.0,
                width: (content_w - 32.0).max(44.0),
                height: 28.0,
            },
            children: Vec::new(),
        },
    );
    main_children.push(title_id);

    if doc.blocks.is_empty() {
        let body_id = "mobile.page.block.body".to_string();
        nodes.insert(
            body_id.clone(),
            AccessibilityNode {
                id: body_id.clone(),
                role: AccessibilityRole::Document,
                name: if doc.body_preview.trim().is_empty() {
                    strings.page_body_placeholder.to_string()
                } else {
                    doc.body_preview
                },
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + 16.0,
                    y: safe_top + 200.0,
                    width: (content_w - 32.0).max(44.0),
                    height: 60.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(body_id);
    } else {
        for (idx, block) in doc.blocks.iter().enumerate() {
            let block_id = format!("mobile.page.block.{}", block.id());
            let (role, name, value) = match block {
                MobileDocBlock::Paragraph { text, .. } => {
                    (AccessibilityRole::Document, text.clone(), None)
                }
                MobileDocBlock::Image {
                    caption,
                    width,
                    height,
                    mime_type,
                    ..
                } => (
                    AccessibilityRole::Image,
                    if caption.trim().is_empty() {
                        format!("{} {width}×{height}", strings.media_image_label)
                    } else {
                        caption.clone()
                    },
                    Some(mime_type.clone()),
                ),
                MobileDocBlock::Attachment {
                    name, mime_type, ..
                } => (
                    AccessibilityRole::Region,
                    name.clone(),
                    Some(mime_type.clone()),
                ),
            };
            nodes.insert(
                block_id.clone(),
                AccessibilityNode {
                    id: block_id.clone(),
                    role,
                    name,
                    value,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: content_left + 16.0,
                        y: safe_top + 200.0 + (idx as f32) * 72.0,
                        width: (content_w - 32.0).max(44.0),
                        height: 60.0,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(block_id);
        }
    }
}

/// Buttons of the journal week strip of `doc_id` in reading order, when the document is a
/// journal. Painted bounds replace these estimates once the frame is laid out.
fn insert_journal_strip_nodes(
    state: &MobileAppState,
    doc_id: &str,
    content_left: f32,
    content_w: f32,
    safe_top: f32,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
) -> Vec<String> {
    let (Some(selected), Some(week_date)) = (
        state.doc_by_id(doc_id).and_then(|d| d.journal_date.clone()),
        state.journal_strip_date(doc_id),
    ) else {
        return Vec::new();
    };
    let strings = state.locale().strings();
    let top = safe_top + 52.0;
    let inline_x = |start: f32, width: f32| {
        if is_rtl {
            content_left + (content_w - start - width).max(0.0)
        } else {
            content_left + start
        }
    };
    let mut buttons = vec![(
        "mobile.page.journal_strip.prev_btn".to_string(),
        strings.prev_week_label.to_string(),
        false,
        (inline_x(4.0, 44.0), top, 44.0),
    )];
    if state.journal_strip_shows_today(doc_id) {
        buttons.push((
            "mobile.page.journal_strip.today_btn".to_string(),
            strings.today_btn_label.to_string(),
            false,
            (inline_x(content_w - 112.0, 60.0), top, 60.0),
        ));
    }
    buttons.push((
        "mobile.page.journal_strip.next_btn".to_string(),
        strings.next_week_label.to_string(),
        false,
        (inline_x(content_w - 48.0, 44.0), top, 44.0),
    ));
    let cell_w = ((content_w - 8.0 - 24.0) / 7.0).max(1.0);
    for (idx, (_, day, date)) in crate::views::week_days_for_date(&week_date)
        .into_iter()
        .enumerate()
    {
        buttons.push((
            format!("mobile.page.journal_strip.day.{date}"),
            format!("{} {day}, {date}", strings.weekday_short[idx]),
            date == selected,
            (
                inline_x(4.0 + idx as f32 * (cell_w + 4.0), cell_w),
                top + 44.0,
                cell_w,
            ),
        ));
    }
    buttons
        .into_iter()
        .map(|(id, name, selected, (x, y, width))| {
            nodes.insert(
                id.clone(),
                AccessibilityNode {
                    id: id.clone(),
                    role: AccessibilityRole::Button,
                    name,
                    value: None,
                    state: AccessibilityState {
                        selected,
                        ..AccessibilityState::default()
                    },
                    focused: false,
                    bounds: AccessibilityBounds {
                        x,
                        y,
                        width,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            id
        })
        .collect()
}
