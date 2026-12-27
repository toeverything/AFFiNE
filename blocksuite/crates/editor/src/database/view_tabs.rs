use blocksuite_playground_doc::read::{DatabaseView, DatabaseViewMode};

use crate::i18n::{Key, Locale};

pub(super) fn tab_label_for(view: &DatabaseView, locale: Locale) -> &str {
    if view.name.is_empty() {
        match view.mode {
            DatabaseViewMode::Table => Key::EditorDatabaseViewTabsTableView.t(locale),
            DatabaseViewMode::Kanban => Key::EditorDatabaseViewTabsKanbanView.t(locale),
            DatabaseViewMode::Calendar => Key::EditorDatabaseViewTabsCalendarView.t(locale),
            DatabaseViewMode::Unknown(ref s) => s.as_str(),
        }
    } else {
        view.name.as_str()
    }
}

/// Partition desktop view tabs into `(visible_indices, overflow_indices)` within `avail_w`,
/// guaranteeing that `active_idx` always stays visible in natural order rather than hiding behind
/// an inactive index-0 tab.
pub(super) fn partition_desktop_view_tabs(
    tab_widths: &[f32],
    active_idx: usize,
    avail_w: f32,
    tab_gap: f32,
) -> (Vec<usize>, Vec<usize>) {
    if tab_widths.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let total_w: f32 =
        tab_widths.iter().sum::<f32>() + tab_widths.len().saturating_sub(1) as f32 * tab_gap;
    if total_w <= avail_w + 0.5 {
        return ((0..tab_widths.len()).collect(), Vec::new());
    }
    let active_idx = active_idx.min(tab_widths.len() - 1);
    let more_reserve = 68.0_f32 + tab_gap;
    let limit = (avail_w - more_reserve).max(tab_widths[active_idx]);
    let mut visible = Vec::with_capacity(tab_widths.len());
    let mut overflow = Vec::new();
    let mut used = tab_widths[active_idx];
    for (idx, &w) in tab_widths.iter().enumerate() {
        if idx == active_idx {
            visible.push(idx);
            continue;
        }
        let step = w + tab_gap;
        if used + step <= limit + 0.5 {
            used += step;
            visible.push(idx);
        } else {
            overflow.push(idx);
        }
    }
    (visible, overflow)
}

use blocksuite_playground_doc::{DocResult, read::DatabaseData, session::PageDocSession};
use y_octo::{Any, SessionReadValue, SessionValue};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    theme::{FONT_SANS, TYPOGRAPHY},
};

use super::{
    AuthoringActionResult, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseFlowState,
    DatabasePrim,
    authoring_id::fresh_database_id,
    render::DbRenderCtx,
    wire_entries::{copy_value, database_field, field, find_entry, set_entry_field},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewMenuState {
    pub view_id: String,
    pub name_draft: String,
    pub(super) initial_name: String,
    pub(super) settings: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMenuAction {
    EditView,
    MoveLeft,
    MoveRight,
    Duplicate,
    Delete,
}

pub fn rename_view(
    page: &mut PageDocSession,
    block_id: &str,
    view_id: &str,
    name: &str,
    now_ms: u64,
) -> DocResult<bool> {
    page.structural_edit(now_ms, |page| {
        let array = database_field(block_id, "prop:views");
        let entries = page.inner().read_array(&array)?;
        if let Some(i) = find_entry(page, &entries, view_id)?
            && !matches!(field(page, &entries[i], "name")?, Some(SessionReadValue::Any(Any::String(old))) if old == name)
        {
            set_entry_field(page, &array, i, &entries[i], "name", SessionValue::Any(Any::String(name.to_string())))?;
        }
        Ok(())
    }).map(|commit| commit.is_some())
}

pub(super) fn handle_view_menu(
    page: &mut PageDocSession,
    flow: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    action: &ViewMenuAction,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let Some(menu) = flow.authoring_mut(block_id).view_menu.take() else {
        return Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        });
    };
    if *action == ViewMenuAction::EditView {
        let mut menu = menu;
        let mut changed = false;
        if menu.name_draft != menu.initial_name {
            changed = rename_view(page, block_id, &menu.view_id, &menu.name_draft, now_ms)?;
            menu.initial_name.clone_from(&menu.name_draft);
        }
        flow.set_active_view(block_id, menu.view_id.clone());
        menu.settings = true;
        flow.authoring_mut(block_id).view_menu = Some(menu);
        return Ok(AuthoringActionResult {
            handled: true,
            doc_mutated: changed,
        });
    }
    let new_id =
        (*action == ViewMenuAction::Duplicate).then(|| fresh_database_id(page, data, "view"));
    let changed = page
        .structural_edit(now_ms, |page| {
            let array = database_field(block_id, "prop:views");
            let entries = page.inner().read_array(&array)?;
            let Some(i) = find_entry(page, &entries, &menu.view_id)? else {
                return Ok(());
            };
            match action {
                ViewMenuAction::Delete if entries.len() > 1 => {
                    page.inner_mut().array_remove(&array, i as u64, 1)?;
                }
                ViewMenuAction::Duplicate => {
                    let original = copy_view(page, entries[i].clone(), &menu)?;
                    if menu.name_draft != menu.initial_name {
                        set_entry_field(
                            page,
                            &array,
                            i,
                            &entries[i],
                            "name",
                            SessionValue::Any(Any::String(menu.name_draft.clone())),
                        )?;
                    }
                    if let (SessionValue::Map(mut fields), Some(id)) = (original, &new_id) {
                        fields.retain(|(key, _)| key != "id");
                        fields.push(("id".into(), SessionValue::Any(Any::String(id.clone()))));
                        page.inner_mut().array_insert(
                            &array,
                            i as u64 + 1,
                            vec![SessionValue::Map(fields)],
                        )?;
                    }
                }
                ViewMenuAction::MoveLeft | ViewMenuAction::MoveRight => {
                    let target = match action {
                        ViewMenuAction::MoveLeft if i > 0 => i - 1,
                        ViewMenuAction::MoveRight if i + 1 < entries.len() => i + 1,
                        _ => return Ok(()),
                    };
                    let value = copy_view(page, entries[i].clone(), &menu)?;
                    page.inner_mut().array_remove(&array, i as u64, 1)?;
                    page.inner_mut()
                        .array_insert(&array, target as u64, vec![value])?;
                }
                _ => {}
            }
            Ok(())
        })?
        .is_some();
    if changed && let Some(new_id) = new_id {
        flow.set_active_view(block_id, new_id);
    } else if changed
        && *action == ViewMenuAction::Delete
        && let Some(first) = data.views.iter().find(|view| view.id != menu.view_id)
    {
        flow.set_active_view(block_id, first.id.clone());
    }
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: changed,
    })
}

fn copy_view(
    page: &PageDocSession,
    entry: SessionReadValue,
    menu: &ViewMenuState,
) -> DocResult<SessionValue> {
    let mut value = match entry {
        SessionReadValue::Any(Any::Object(fields)) => SessionValue::Map(
            fields
                .into_iter()
                .map(|(key, value)| (key, SessionValue::Any(value)))
                .collect(),
        ),
        other => copy_value(page, other)?,
    };
    if menu.name_draft != menu.initial_name
        && let SessionValue::Map(fields) = &mut value
    {
        fields.retain(|(key, _)| key != "name");
        fields.push((
            "name".into(),
            SessionValue::Any(Any::String(menu.name_draft.clone())),
        ));
    }
    Ok(value)
}

pub(super) fn view_menu_rows(
    data: &DatabaseData,
    menu: &ViewMenuState,
) -> impl Iterator<Item = (ViewMenuAction, Key, &'static ui_tokens::icons::IconDef)> {
    use ui_tokens::icons;
    let position = data.views.iter().position(|view| view.id == menu.view_id);
    [
        (
            true,
            ViewMenuAction::EditView,
            Key::EditorDatabaseViewMenuEditView,
            &icons::INFO,
        ),
        (
            position.is_some_and(|i| i > 0),
            ViewMenuAction::MoveLeft,
            Key::EditorDatabaseViewMenuMoveLeft,
            &icons::MOVE_LEFT,
        ),
        (
            position.is_some_and(|i| i + 1 < data.views.len()),
            ViewMenuAction::MoveRight,
            Key::EditorDatabaseViewMenuMoveRight,
            &icons::MOVE_RIGHT,
        ),
        (
            true,
            ViewMenuAction::Duplicate,
            Key::EditorCommonDuplicate,
            &icons::DUPLICATE,
        ),
        (
            data.views.len() > 1,
            ViewMenuAction::Delete,
            Key::EditorCommonDelete,
            &icons::DELETE,
        ),
    ]
    .into_iter()
    .filter_map(|(show, action, label, icon)| show.then_some((action, label, icon)))
}

const VIEW_MENU_GROUP_DIVIDER: f32 = 9.0;

pub(super) fn measure_view_menu(
    data: &DatabaseData,
    menu: &ViewMenuState,
    touch: bool,
) -> (f32, f32) {
    if menu.settings {
        return super::view_settings::measure(data, menu, touch);
    }
    let dividers = if touch {
        0.0
    } else {
        2.0 * VIEW_MENU_GROUP_DIVIDER
    };
    (
        200.0,
        44.0 + dividers + 28.0 * view_menu_rows(data, menu).count() as f32,
    )
}

pub(super) fn render_view_menu(
    ctx: &DbRenderCtx<'_>,
    menu: &ViewMenuState,
    bounds: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> FlowRect {
    prims.push(DatabasePrim::Quad {
        rect: bounds,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let touch = ctx.form_factor.is_touch_form_factor();
    let input_y = if menu.settings {
        super::view_settings::render_title(ctx, bounds, prims);
        if !touch {
            prims.push(DbRenderCtx::hairline(
                FlowRect::new(bounds.x + 6.0, bounds.y + 36.0 + 4.0, bounds.w - 12.0, 1.0),
                ctx.palette.border,
            ));
            bounds.y + 36.0 + VIEW_MENU_GROUP_DIVIDER
        } else {
            bounds.y + 36.0
        }
    } else {
        bounds.y + 6.0
    };
    let input = FlowRect::new(bounds.x + 6.0, input_y, bounds.w - 12.0, 28.0);
    prims.push(DatabasePrim::Quad {
        rect: input,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.brand),
        radius: 4.0,
        dashed: false,
    });
    let font = TYPOGRAPHY.font_xs_px + 1.0;
    if menu.name_draft.is_empty() {
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseViewMenuNamePlaceholder.t(ctx.locale),
            InlineStyle::new(FONT_SANS, font, 400.0, ctx.palette.placeholder),
            input.x + 8.0,
            input.y,
            input.w - 16.0,
            input.h,
            InlineAlign::Left,
        ));
    }
    if menu.settings {
        super::view_settings::render_rows(ctx, bounds, input.bottom(), prims, hits);
        return input;
    }
    let mut y = input.bottom() + 4.0;
    if !touch {
        prims.push(DbRenderCtx::hairline(
            FlowRect::new(input.x, y + 4.0, input.w, 1.0),
            ctx.palette.border,
        ));
        y += VIEW_MENU_GROUP_DIVIDER;
    }
    for (action, label, icon) in view_menu_rows(ctx.data, menu) {
        if !touch && action == ViewMenuAction::Duplicate {
            prims.push(DbRenderCtx::hairline(
                FlowRect::new(input.x, y + 4.0, input.w, 1.0),
                ctx.palette.border,
            ));
            y += VIEW_MENU_GROUP_DIVIDER;
        }
        let rect = FlowRect::new(input.x, y, input.w, 28.0);
        y += 28.0;
        let (bg, icon_color, ink) = ctx.menu_item_colors(rect, action == ViewMenuAction::Delete);
        if let Some(fill) = bg {
            prims.push(DatabasePrim::Quad {
                rect,
                fill: Some(fill),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(rect.x + 6.0, rect.y + 7.0, 14.0, 14.0),
            icon: crate::theme::IconPaint::from_def(icon),
            color: icon_color,
        });
        prims.push(ctx.single_line_clipped(
            label.t(ctx.locale),
            InlineStyle::new(FONT_SANS, font, 400.0, ink),
            rect.x + 26.0,
            rect.y,
            rect.w - 30.0,
            rect.h,
            InlineAlign::Left,
        ));
        hits.push(DatabaseAuthoringHit {
            rect,
            kind: DatabaseAuthoringHitKind::ViewMenu(action),
            scrolls_x: false,
        });
    }
    input
}

pub(super) fn view_menu_anchor(
    hits: &[super::DatabaseHitTarget],
    more_views_anchor: Option<FlowRect>,
    active_tab: Option<super::authoring::DatabasePopoverAnchor>,
    view_id: &str,
) -> Option<super::authoring::DatabasePopoverAnchor> {
    hits.iter()
        .find(|hit| {
            matches!(
                &hit.kind,
                super::DatabaseHitKind::SwitchView { view_id: id } if id == view_id
            )
        })
        .map(|hit| super::authoring::DatabasePopoverAnchor {
            rect: hit.rect,
            scrolls_x: false,
        })
        .or_else(|| {
            more_views_anchor.map(|rect| super::authoring::DatabasePopoverAnchor {
                rect,
                scrolls_x: false,
            })
        })
        .or(active_tab)
}

pub(super) fn view_menu_trigger(
    hits: &[super::DatabaseHitTarget],
    active: &DatabaseView,
    writable: bool,
    authoring: &mut Vec<DatabaseAuthoringHit>,
) -> Option<super::DatabasePopoverAnchor> {
    if !writable {
        return None;
    }
    let tab = hits.iter().find(|hit| {
        matches!(&hit.kind,
        super::DatabaseHitKind::SwitchView { view_id } if view_id == &active.id)
    })?;
    authoring.push(DatabaseAuthoringHit {
        rect: tab.rect,
        kind: DatabaseAuthoringHitKind::OpenViewMenu {
            view_id: active.id.clone(),
        },
        scrolls_x: false,
    });
    Some(super::DatabasePopoverAnchor {
        rect: tab.rect,
        scrolls_x: false,
    })
}

pub(super) fn render_more_icon(
    tab: FlowRect,
    clip: Option<FlowRect>,
    direction: ui::Direction,
    ink: ui::Hsla,
    prims: &mut Vec<DatabasePrim>,
) {
    let x = if direction.is_rtl() {
        tab.x + 3.0
    } else {
        tab.right() - 15.0
    };
    if clip.is_none_or(|clip| x >= clip.x && x + 12.0 <= clip.right()) {
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(x, tab.y + (tab.h - 12.0) * 0.5, 12.0, 12.0),
            icon: crate::theme::IconPaint::from_def(&ui_tokens::icons::MORE_HORIZONTAL),
            color: ink,
        });
    }
}

pub(super) fn open_view_menu(
    flow: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    view_id: &str,
) -> AuthoringActionResult {
    let _ = flow.close_more_views(block_id);
    let auth = flow.authoring_mut(block_id);
    let open = auth
        .view_menu
        .as_ref()
        .is_none_or(|menu| menu.view_id != view_id);
    auth.dismiss_popovers();
    if open && let Some(view) = data.views.iter().find(|view| view.id == view_id) {
        auth.view_menu = Some(ViewMenuState {
            view_id: view.id.clone(),
            name_draft: view.name.clone(),
            initial_name: view.name.clone(),
            settings: false,
        });
    }
    AuthoringActionResult {
        handled: true,
        doc_mutated: false,
    }
}

pub(super) fn open_view_settings(
    flow: &mut DatabaseFlowState,
    block_id: &str,
    view: &DatabaseView,
) -> AuthoringActionResult {
    let auth = flow.authoring_mut(block_id);
    let open = auth.view_menu.as_ref().is_none_or(|menu| !menu.settings);
    auth.dismiss_popovers();
    if open {
        auth.view_menu = Some(ViewMenuState {
            view_id: view.id.clone(),
            name_draft: view.name.clone(),
            initial_name: view.name.clone(),
            settings: true,
        });
    }
    AuthoringActionResult {
        handled: true,
        doc_mutated: false,
    }
}

pub(super) fn default_table_view(locale: Locale) -> DatabaseView {
    DatabaseView {
        id: "default-table".to_string(),
        name: Key::EditorDatabaseViewTabsTableView.t(locale).to_string(),
        mode: DatabaseViewMode::Table,
        columns: Vec::new(),
        filter: None,
        sort: None,
        group_by: None,
        group_properties: Vec::new(),
        header: None,
        date: None,
        card: None,
        ui: None,
        extra: Default::default(),
    }
}

pub(super) fn active_render_view<'a>(
    data: &'a DatabaseData,
    active_view_id: Option<&str>,
) -> Option<&'a DatabaseView> {
    active_view_id
        .and_then(|id| data.views.iter().find(|view| view.id == id))
        .or_else(|| data.views.first())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::RichText;

    use super::*;

    #[test]
    fn view_menu_offers_delete_only_with_two_or_more_views() {
        for (views, delete) in [(1, false), (2, true)] {
            let data = DatabaseData {
                title: RichText::default(),
                columns: Vec::new(),
                rows: Vec::new(),
                views: (0..views)
                    .map(|i| DatabaseView {
                        id: format!("view-{i}"),
                        ..default_table_view(Locale::En)
                    })
                    .collect(),
                cells: BTreeMap::new(),
            };
            let menu = ViewMenuState {
                view_id: "view-0".into(),
                name_draft: String::new(),
                initial_name: String::new(),
                settings: false,
            };
            let has_delete =
                view_menu_rows(&data, &menu).any(|(action, ..)| action == ViewMenuAction::Delete);
            assert_eq!(has_delete, delete, "{views} views");
        }
    }
}
