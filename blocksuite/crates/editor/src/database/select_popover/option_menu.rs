//! Option edit submenu (rename, recolor, delete) for `Select` / `Multi-select` tag pickers.

use blocksuite_playground_doc::read::DatabaseData;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    theme::FONT_SANS,
};

use super::{
    ActiveCellEditor, AuthoringActionResult, DatabaseAuthoringHit, DatabaseAuthoringHitKind,
    DatabaseFlowState, DatabasePopoverSnapshotNode, DatabasePrim, DbRenderCtx, OPTION_MENU_INPUT_H,
    OPTION_MENU_PAD, SelectPopoverOutput, TAG_COLOR_PALETTE, resolve_tag_color,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn layout_option_menu(
    ctx: &DbRenderCtx<'_>,
    editor: &ActiveCellEditor,
    option_id: &str,
    fixed_size: (f32, f32),
    fit_option_menu: bool,
    place: impl FnOnce((f32, f32)) -> FlowRect,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
    snapshots: &mut Vec<DatabasePopoverSnapshotNode>,
) -> Option<SelectPopoverOutput> {
    let pop_rect = place(fixed_size);
    let pop_w = pop_rect.w;
    let pad = OPTION_MENU_PAD;
    let input_rect = FlowRect::new(
        pop_rect.x + pad,
        pop_rect.y + pad,
        (pop_w - 2.0 * pad).max(1.0),
        OPTION_MENU_INPUT_H,
    );
    if input_rect.bottom() > pop_rect.bottom() {
        return None;
    }
    prims.push(DatabasePrim::Quad {
        rect: pop_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    prims.push(DatabasePrim::Quad {
        rect: input_rect,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.brand),
        radius: 4.0,
        dashed: false,
    });
    snapshots.push(DatabasePopoverSnapshotNode {
        suffix: "select.option_menu".into(),
        rect: pop_rect,
        text: None,
        focused: false,
        ..Default::default()
    });
    snapshots.push(DatabasePopoverSnapshotNode {
        suffix: "select.option_menu.input".into(),
        rect: input_rect,
        text: Some(editor.select_filter.clone()),
        focused: true,
        ..Default::default()
    });

    let fits = |rect: FlowRect| !fit_option_menu || rect.bottom() <= pop_rect.bottom();
    let mut colors = TAG_COLOR_PALETTE.to_vec();
    colors.extend(["var(--affine-tag-white)", "#bfa889"]);
    for (i, color) in colors.into_iter().enumerate() {
        let size = ((pop_w - 12.0) / 11.0).min(22.0);
        let rect = FlowRect::new(
            input_rect.x + i as f32 * size,
            input_rect.bottom() + 14.0,
            size - 2.0,
            22.0,
        );
        if !fits(rect) {
            continue;
        }
        let (fill, _) = resolve_tag_color(color, ctx.theme);
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(fill),
            border: Some(ctx.palette.border),
            radius: 6.0,
            dashed: false,
        });
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: DatabaseAuthoringHitKind::SelectSaveOption {
                color: Some(color.into()),
            },
            scrolls_x: false,
        });
        snapshots.push(DatabasePopoverSnapshotNode {
            suffix: format!("select.option_menu.color.{i}"),
            rect,
            text: None,
            focused: false,
            ..Default::default()
        });
    }
    for (i, (suffix, label, kind)) in [
        (
            "select.option_menu.save",
            Key::EditorDatabaseSelectSaveName,
            DatabaseAuthoringHitKind::SelectSaveOption { color: None },
        ),
        (
            "select.option_menu.delete",
            Key::EditorDatabaseSelectDeleteOption,
            DatabaseAuthoringHitKind::SelectDeleteOption {
                column_id: editor.column_id.clone(),
                option_id: option_id.to_string(),
            },
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let rect = FlowRect::new(
            input_rect.x,
            input_rect.bottom() + 42.0 + i as f32 * 28.0,
            input_rect.w,
            28.0,
        );
        if !fits(rect) {
            continue;
        }
        let text = label.t(ctx.locale);
        prims.push(ctx.single_line_clipped(
            text,
            InlineStyle::new(FONT_SANS, 13.0, 500.0, ctx.palette.text_primary),
            rect.x + 6.0,
            rect.y,
            rect.w - 12.0,
            rect.h,
            InlineAlign::Left,
        ));
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind,
            scrolls_x: false,
        });
        snapshots.push(DatabasePopoverSnapshotNode {
            suffix: suffix.into(),
            rect,
            text: Some(text.to_string()),
            focused: false,
            ..Default::default()
        });
    }
    Some(SelectPopoverOutput {
        bounds: pop_rect,
        input_rect: Some(input_rect),
        max_scroll: 0.0,
        list_h: 0.0,
        filtered_len: 0,
        hit_nav_indices: Vec::new(),
    })
}

pub(crate) fn close_option_menu(flow: &mut DatabaseFlowState, block: &str) {
    let auth = flow.authoring_mut(block);
    auth.option_menu = None;
    if let Some(ed) = auth.active_cell.as_mut() {
        ed.select_filter.clear();
    }
}

pub(crate) fn save_option(
    page: &mut blocksuite_playground_doc::session::PageDocSession,
    flow: &mut DatabaseFlowState,
    block: &str,
    data: &DatabaseData,
    color: Option<&str>,
    now: u64,
) -> blocksuite_playground_doc::DocResult<AuthoringActionResult> {
    let auth = &flow.state_for(block).authoring;
    let mut mutated = false;
    if let Some(ed) = &auth.active_cell
        && let Some(id) = &auth.option_menu
        && let Some(opt) = data
            .columns
            .iter()
            .find(|c| c.id == ed.column_id)
            .and_then(|c| c.select_options().into_iter().find(|o| o.id == *id))
    {
        // A color swatch on an untyped name writes only the color: the name stays the live
        // one, so a peer's rename that arrived while the menu was open survives. A typed name
        // goes out with the swatch color, or with the live color on `Enter` / `Save name`.
        let name_typed = ed.select_filter.trim() != auth.option_menu_name.trim();
        let label = if color.is_some() && !name_typed {
            opt.value.as_str()
        } else {
            ed.select_filter.trim()
        };
        let color = color.unwrap_or(&opt.color);
        if !label.is_empty() && (label != opt.value || color != opt.color) {
            mutated = page
                .upsert_database_select_option(block, &ed.column_id, id, label, color, now)?
                .is_some();
        }
    }
    close_option_menu(flow, block);
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: mutated,
    })
}
