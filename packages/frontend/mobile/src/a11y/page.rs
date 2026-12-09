//! Document header and editor accessibility nodes.

use std::collections::BTreeMap;

use crate::{
    locale_format::WEEKDAY_SHORT,
    state::{MobileAppState, MobileDocBlock, MobileSheet},
};
use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
};
use affine_i18n::Key;

use super::SafeAreaMetrics;

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_page_a11y_nodes(
    state: &mut MobileAppState,
    doc_id: &str,
    (content_left, content_w): (f32, f32),
    chrome_hidden: bool,
    viewport_height: f32,
    safe: SafeAreaMetrics,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    main_children: &mut Vec<String>,
) {
    let locale = state.locale();
    let safe_top = safe.top;
    let in_trash = state.doc_by_id(doc_id).is_some_and(|doc| doc.trashed);
    let header = !chrome_hidden;
    if chrome_hidden {
        // The hidden chrome of an immersive page: one action shows `Back` and the tab bar.
        let id = crate::views::page_immersive::PAGE_SHOW_CHROME_ID.to_string();
        nodes.insert(
            id.clone(),
            AccessibilityNode {
                id: id.clone(),
                role: AccessibilityRole::Button,
                name: Key::MobileShellShowPageChrome.t(locale).to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left,
                    y: safe_top,
                    width: content_w,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(id);
    }
    let toggles_readonly = header && !in_trash && state.page_toggles_readonly(doc_id);
    let shows_share = header && state.page_shows_share(doc_id);
    // Header buttons from the end edge: `More`, then `Share`, then the `Read-only` toggle.
    let end_slot = |slot: f32| {
        let inset = 8.0 + slot * 48.0;
        if is_rtl {
            content_left + inset
        } else {
            content_left + (content_w - inset - 44.0).max(0.0)
        }
    };

    if toggles_readonly {
        let toggle_id = "mobile.page.readonly_toggle".to_string();
        let readonly = state.page_readonly(doc_id);
        nodes.insert(
            toggle_id.clone(),
            AccessibilityNode {
                id: toggle_id.clone(),
                role: AccessibilityRole::Button,
                name: if readonly {
                    Key::MobileShellReadonlyToggleReadOnly.t(locale)
                } else {
                    Key::MobileShellReadonlyToggleEditing.t(locale)
                }
                .to_string(),
                value: None,
                state: AccessibilityState {
                    checked: Some(readonly),
                    ..AccessibilityState::default()
                },
                focused: false,
                bounds: AccessibilityBounds {
                    x: end_slot(if shows_share { 2.0 } else { 1.0 }),
                    y: safe_top + 4.0,
                    width: 44.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(toggle_id);
    }

    if shows_share {
        let share_id = crate::views::page_immersive::PAGE_SHARE_ID.to_string();
        nodes.insert(
            share_id.clone(),
            AccessibilityNode {
                id: share_id.clone(),
                role: AccessibilityRole::Button,
                name: Key::MobileCollabShareTitle.t(locale).to_string(),
                value: None,
                state: AccessibilityState {
                    expanded: Some(state.active_sheet == MobileSheet::Share),
                    ..AccessibilityState::default()
                },
                focused: false,
                bounds: AccessibilityBounds {
                    x: end_slot(1.0),
                    y: safe_top + 4.0,
                    width: 44.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(share_id);
    }

    if header && !in_trash {
        for (idx, (id, label)) in state.contrib_page_header_a11y.iter().enumerate() {
            let slot = (idx as f32) + 1.0 + f32::from(shows_share) + f32::from(toggles_readonly);
            let node_id = (*id).to_string();
            nodes.insert(
                node_id.clone(),
                AccessibilityNode {
                    id: node_id.clone(),
                    role: AccessibilityRole::Button,
                    name: (*label).to_string(),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: end_slot(slot),
                        y: safe_top + 4.0,
                        width: 44.0,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(node_id);
        }
        let more_id = "mobile.page.more_btn".to_string();
        nodes.insert(
            more_id.clone(),
            AccessibilityNode {
                id: more_id.clone(),
                role: AccessibilityRole::Button,
                name: Key::MobileShellDocActionsTitle.t(locale).to_string(),
                value: None,
                state: AccessibilityState {
                    expanded: Some(state.active_sheet == MobileSheet::DocActions),
                    ..AccessibilityState::default()
                },
                focused: false,
                bounds: AccessibilityBounds {
                    x: end_slot(0.0),
                    y: safe_top + 4.0,
                    width: 44.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(more_id);
    }

    if !in_trash
        && !state.page_readonly(doc_id)
        && state.page_session.keyboard_toolbar_visible
        && !state.contrib_keyboard_toolbar_a11y.is_empty()
    {
        let bottom_inset = safe.keyboard.max(safe.bottom);
        let bar_y = (viewport_height
            - bottom_inset
            - playground::overlays::KEYBOARD_TOOLBAR_HEIGHT
            - 4.0
            - 44.0)
            .max(safe_top);
        for (idx, (id, label)) in state.contrib_keyboard_toolbar_a11y.iter().enumerate() {
            let node_id = (*id).to_string();
            nodes.insert(
                node_id.clone(),
                AccessibilityNode {
                    id: node_id.clone(),
                    role: AccessibilityRole::Button,
                    name: (*label).to_string(),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: end_slot(idx as f32),
                        y: bar_y,
                        width: 44.0,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(node_id);
        }
    }

    if header && !in_trash {
        main_children.extend(insert_journal_strip_nodes(
            state,
            viewport_height - safe.top - safe.bottom,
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
                name: Key::MobileShellBackLabel.t(locale).to_string(),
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

    let writable = state.can_write_doc(&ws_id, doc_id);
    if header && !writable && !in_trash {
        let id = "mobile.page.readonly_status".to_string();
        nodes.insert(
            id.clone(),
            AccessibilityNode {
                id: id.clone(),
                role: AccessibilityRole::Region,
                name: Key::MobileShellReadonlyToggleReadOnly.t(locale).to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + (content_w - 144.0).max(0.0),
                    y: safe_top + 12.0,
                    width: 90.0,
                    height: 26.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(id);
    }
    if in_trash && writable {
        let scoped = crate::encode_scoped_doc_target(&ws_id, doc_id);
        let restore_id = format!("mobile.page.trash_restore_btn.{scoped}");
        nodes.insert(
            restore_id.clone(),
            AccessibilityNode {
                id: restore_id.clone(),
                role: AccessibilityRole::Button,
                name: Key::MobileShellRestoreDocLabel.t(locale).to_string(),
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
                name: Key::MobileShellDeletePermanentlyLabel.t(locale).to_string(),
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
                    Key::MobileShellPageBodyPlaceholder.t(locale).to_string()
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
                        format!(
                            "{} {width}×{height}",
                            Key::MobileShellMediaImageLabel.t(locale)
                        )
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

/// Replace the document projections with geometry from the editor that painted this frame.
pub(crate) fn measure_page_content(
    tree: &mut affine_client::AccessibilityTree,
    editor: &playground::PlaygroundView,
    window: &ui::Window,
    clip: ui::Bounds<ui::Pixels>,
) {
    use playground::{PlaygroundMode, SelectionEndpointAnchor, editor_session::DocPoint};
    use ui::{Bounds, point, px, size};

    if editor.mode() != PlaygroundMode::Page {
        return;
    }
    let Some(layout) = editor.flow_layout() else {
        return;
    };
    let Some(anchor) = layout.blocks.iter().find(|block| block.is_title_block) else {
        return;
    };
    let position = DocPoint::new(&anchor.block_id, 0);
    let Some(world) = anchor.caret_rect(position.caret) else {
        return;
    };
    let Some(screen) =
        editor.caret_rect_for_anchor(&SelectionEndpointAnchor::Doc(position), window)
    else {
        return;
    };
    let measure = |rect: playground::block_flow::FlowRect| {
        let visible = Bounds::new(
            point(
                px(screen.x - world.x + rect.x),
                px(screen.y - world.y + rect.y),
            ),
            size(px(rect.w), px(rect.h)),
        )
        .intersect(&clip);
        AccessibilityBounds {
            x: visible.origin.x.into(),
            y: visible.origin.y.into(),
            width: f32::from(visible.size.width).max(0.0),
            height: f32::from(visible.size.height).max(0.0),
        }
    };
    if let Some(title) = tree.nodes.get_mut("mobile.page.title") {
        title.bounds = measure(anchor.rect());
    }
    for (id, node) in &mut tree.nodes {
        if id.starts_with("mobile.page.block.") {
            node.bounds = AccessibilityBounds::default();
        }
    }
    if let Some(body) = tree.nodes.get_mut("mobile.page.block.body")
        && let Some(first) = layout
            .blocks
            .iter()
            .find(|b| !b.is_title_block && b.editable())
    {
        body.bounds = measure(first.rect());
    }
    for block in layout.blocks.iter().filter(|block| !block.is_title_block) {
        let bounds = measure(block.rect());
        if bounds.height > 0.0
            && let Some(node) = tree
                .nodes
                .get_mut(&format!("mobile.page.block.{}", block.block_id))
        {
            node.bounds = bounds;
        }
    }
}

/// Buttons of the journal week strip of `doc_id` in reading order, when the document is a
/// journal. Painted bounds replace these estimates once the frame is laid out.
#[allow(clippy::too_many_arguments)]
fn insert_journal_strip_nodes(
    state: &MobileAppState,
    viewport_h: f32,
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
    let locale = state.locale();
    let expanded = state.page_session.journal_month_expanded;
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
        if expanded {
            Key::MobileShellPrevMonth.t(locale)
        } else {
            Key::MobileShellPrevWeekLabel.t(locale)
        }
        .to_string(),
        false,
        (inline_x(4.0, 44.0), top, 44.0),
    )];
    buttons.push((
        "mobile.page.journal_strip.calendar_btn".to_string(),
        Key::MobileShellJournalCalendar.t(locale).to_string(),
        false,
        (
            inline_x(48.0, (content_w - 96.0).max(44.0)),
            top,
            (content_w - 96.0).max(44.0),
        ),
    ));
    if state.journal_strip_shows_today(doc_id) {
        buttons.push((
            "mobile.page.journal_strip.today_btn".to_string(),
            Key::MobileShellTodayBtnLabel.t(locale).to_string(),
            false,
            (inline_x(content_w - 112.0, 60.0), top, 60.0),
        ));
    }
    buttons.push((
        "mobile.page.journal_strip.next_btn".to_string(),
        if expanded {
            Key::MobileShellNextMonth.t(locale)
        } else {
            Key::MobileShellNextWeekLabel.t(locale)
        }
        .to_string(),
        false,
        (inline_x(content_w - 48.0, 44.0), top, 44.0),
    ));
    let cell_w = ((content_w - 8.0 - 3.0) / 7.0).max(1.0);
    let weeks = if expanded {
        crate::views::month_weeks(&week_date)
    } else {
        vec![crate::views::week_days_for_date(&week_date)]
    };
    let grid_height = weeks.len() as f32 * 48.0;
    let visible_height = crate::views::journal_month_viewport_height(viewport_h).min(grid_height);
    let scroll_limit = (grid_height - visible_height).max(0.0);
    let scroll_y = if expanded {
        state
            .page_session
            .journal_month_scroll_y
            .clamp(0.0, scroll_limit)
    } else {
        0.0
    };
    let mut region = None;
    if expanded {
        let id = crate::views::JOURNAL_MONTH_VIEWPORT.to_string();
        nodes.insert(
            id.clone(),
            AccessibilityNode {
                id: id.clone(),
                role: AccessibilityRole::Region,
                name: Key::MobileShellJournalCalendar.t(locale).to_string(),
                value: (scroll_limit > 0.0).then(|| format!("{scroll_y:.0}/{scroll_limit:.0}")),
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + 4.0,
                    y: top + 64.0,
                    width: content_w - 8.0,
                    height: visible_height,
                },
                children: Vec::new(),
            },
        );
        region = Some(id);
    }
    for (row, week) in weeks.into_iter().enumerate() {
        let row_top = row as f32 * 48.0 - scroll_y;
        if expanded && (row_top < -0.5 || row_top + 48.0 > visible_height + 0.5) {
            continue;
        }
        for (idx, (_, day, date)) in week.into_iter().enumerate() {
            if expanded && date.get(..7) != week_date.get(..7) {
                continue;
            }
            buttons.push((
                format!("mobile.page.journal_strip.day.{date}"),
                format!("{} {day}, {date}", WEEKDAY_SHORT[idx].t(locale)),
                date == selected,
                (
                    inline_x(4.0 + idx as f32 * (cell_w + 0.5), cell_w),
                    top + 44.0 + if expanded { 20.0 } else { 0.0 } + row_top,
                    cell_w,
                ),
            ));
        }
    }
    region
        .into_iter()
        .chain(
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
                                expanded: id.ends_with(".calendar_btn").then_some(expanded),
                                disabled: id
                                    .strip_prefix("mobile.page.journal_strip.day.")
                                    .is_some_and(|date| {
                                        state.active_workspace_read_only()
                                            && !state.has_journal_on(date)
                                    }),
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
                }),
        )
        .collect()
}
