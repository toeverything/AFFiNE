//! Edgeless element color and Note appearance edits.

use std::collections::HashSet;

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, ColorValue, PageSnapshot, StrokeStyle, SurfaceElementKind},
    session::PageDocSession,
};
use ui::{Context, KeyDownEvent};
use y_octo::{AHashMap, Any, SessionValue};

use crate::PlaygroundView;

use super::{
    EdgelessElementAction, ElementColorSlot, SpatialItemKind, adjust_color_alpha,
    is_neutral_shape_text_color, is_transparent_color, note_collapse, note_collapsed_height,
    note_scale, shape_text_color_for_fill,
};

impl PlaygroundView {
    /// Handle keystrokes when the element toolbar's custom `#RRGGBB` input is focused.
    pub(super) fn handle_edgeless_custom_color_key_down(
        &mut self,
        e: &KeyDownEvent,
        key: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((slot, _)) = self.edgeless_element_color_picker.clone() else {
            return false;
        };
        if e.keystroke.modifiers.platform || e.keystroke.modifiers.control {
            match key {
                "v" => {
                    if let Some(raw) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        let trimmed = raw.trim();
                        let stripped = trimmed.strip_prefix('#').unwrap_or(trimmed);
                        let sanitized: String = stripped
                            .chars()
                            .filter(|c| c.is_ascii_hexdigit())
                            .take(6)
                            .collect();
                        if !sanitized.is_empty() {
                            self.edgeless.authoring.custom_color_hex = sanitized;
                            cx.notify();
                        }
                    }
                    return true;
                }
                "backspace" => {
                    self.edgeless.authoring.custom_color_hex.clear();
                    cx.notify();
                    return true;
                }
                _ => return false,
            }
        }
        match key {
            "escape" => {
                self.edgeless.authoring.custom_color_editing = false;
                self.edgeless.authoring.custom_color_hex.clear();
                cx.notify();
            }
            "enter" => {
                self.apply_edgeless_element_action(
                    EdgelessElementAction::ApplyCustomColor(slot),
                    cx,
                );
            }
            "backspace" => {
                self.edgeless.authoring.custom_color_hex.pop();
                cx.notify();
            }
            _ => {
                if let Some(ch) = e.keystroke.key_char.as_deref() {
                    for c in ch.chars() {
                        if (c == '#' || c.is_ascii_hexdigit())
                            && self.edgeless.authoring.custom_color_hex.len() < 9
                        {
                            self.edgeless.authoring.custom_color_hex.push(c);
                        }
                    }
                    cx.notify();
                }
            }
        }
        true
    }
}

pub(super) fn color_value_to_any(color: &ColorValue) -> Any {
    match color {
        ColorValue::Single(s) => Any::String(s.clone()),
        ColorValue::Themed { light, dark } => {
            let mut map = AHashMap::default();
            map.insert("dark".into(), Any::String(dark.clone()));
            map.insert("light".into(), Any::String(light.clone()));
            Any::Object(Box::new(map))
        }
    }
}

/// Encode a `ColorValue` for block-level `prop:*` fields (`affine:note` / `affine:frame`
/// `prop:background`, `affine:edgeless-text` `prop:color`) matching BlockSuite `native2Y`:
/// themed `{ dark, light }` values are stored as a nested `Y.Map` (`SessionValue::Map`),
/// while single strings stay `Any::String`.
pub(super) fn color_value_to_block_prop(color: &ColorValue) -> SessionValue {
    match color {
        ColorValue::Single(s) => SessionValue::Any(Any::String(s.clone())),
        ColorValue::Themed { light, dark } => SessionValue::Map(vec![
            ("dark".into(), SessionValue::Any(Any::String(dark.clone()))),
            (
                "light".into(),
                SessionValue::Any(Any::String(light.clone())),
            ),
        ]),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_color_to_element(
    page: &mut PageDocSession,
    id: &str,
    kind: SpatialItemKind,
    surface_id: Option<&str>,
    slot: ElementColorSlot,
    color: &ColorValue,
    legacy_note_token: bool,
    auto_shape_text_color: bool,
    now_ms: u64,
) -> DocResult<()> {
    match (slot, kind) {
        (ElementColorSlot::Fill, SpatialItemKind::Shape) => {
            if let Some(sid) = surface_id {
                let transparent = is_transparent_color(color);
                page.set_surface_element_field(
                    sid,
                    id,
                    "filled",
                    SessionValue::Any(if transparent { Any::False } else { Any::True }),
                    now_ms,
                )?;
                page.set_surface_element_field(
                    sid,
                    id,
                    "fillColor",
                    SessionValue::Any(color_value_to_any(color)),
                    now_ms,
                )?;
                if auto_shape_text_color {
                    let text_col = shape_text_color_for_fill(color);
                    page.set_surface_element_field(
                        sid,
                        id,
                        "color",
                        SessionValue::Any(color_value_to_any(&text_col)),
                        now_ms,
                    )?;
                }
            }
        }
        (ElementColorSlot::Fill, SpatialItemKind::Note) => {
            let wire = if legacy_note_token
                && let ColorValue::Single(token) = color
                && let Some(hue) = token.strip_prefix("--affine-palette-shape-")
            {
                SessionValue::Any(Any::String(format!("--affine-v2-edgeless-note-{hue}")))
            } else {
                color_value_to_block_prop(color)
            };
            page.set_block_prop(id, "prop:background", wire, now_ms)?;
        }
        (ElementColorSlot::Fill, SpatialItemKind::Frame) => {
            page.set_block_prop(
                id,
                "prop:background",
                color_value_to_block_prop(color),
                now_ms,
            )?;
        }
        (ElementColorSlot::Stroke, SpatialItemKind::Shape) => {
            if let Some(sid) = surface_id {
                page.set_surface_element_field(
                    sid,
                    id,
                    "strokeColor",
                    SessionValue::Any(color_value_to_any(color)),
                    now_ms,
                )?;
            }
        }
        (ElementColorSlot::Stroke, SpatialItemKind::Connector) => {
            if let Some(sid) = surface_id {
                page.set_surface_element_field(
                    sid,
                    id,
                    "stroke",
                    SessionValue::Any(color_value_to_any(color)),
                    now_ms,
                )?;
            }
        }
        (ElementColorSlot::Stroke, SpatialItemKind::SurfaceText | SpatialItemKind::Brush) => {
            if let Some(sid) = surface_id {
                page.set_surface_element_field(
                    sid,
                    id,
                    "color",
                    SessionValue::Any(color_value_to_any(color)),
                    now_ms,
                )?;
            }
        }
        (ElementColorSlot::Stroke, SpatialItemKind::Highlighter) => {
            if let Some(sid) = surface_id {
                let with_alpha = adjust_color_alpha(color, 0x4d);
                page.set_surface_element_field(
                    sid,
                    id,
                    "color",
                    SessionValue::Any(color_value_to_any(&with_alpha)),
                    now_ms,
                )?;
            }
        }
        (ElementColorSlot::Stroke, SpatialItemKind::EdgelessText) => {
            page.set_block_prop(id, "prop:color", color_value_to_block_prop(color), now_ms)?;
        }
        (ElementColorSlot::Text, SpatialItemKind::Shape) => {
            if let Some(sid) = surface_id {
                page.set_surface_element_field(
                    sid,
                    id,
                    "color",
                    SessionValue::Any(color_value_to_any(color)),
                    now_ms,
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}

impl PlaygroundView {
    pub(super) fn precompute_auto_shape_text_ids(
        &self,
        snapshot: &PageSnapshot,
        action: &EdgelessElementAction,
    ) -> HashSet<String> {
        let mut out = HashSet::new();
        if matches!(
            action,
            EdgelessElementAction::SetColor {
                slot: ElementColorSlot::Fill,
                ..
            } | EdgelessElementAction::SetFillColor(_)
        ) && let Some(root) = snapshot.root.as_ref()
        {
            for node in root.walk() {
                if let BlockContent::Surface { elements, .. } = &node.content {
                    for el in elements {
                        if self.edgeless.authoring.selection.contains(&el.id)
                            && let SurfaceElementKind::Shape(s) = &el.kind
                            && is_neutral_shape_text_color(&s.color)
                        {
                            out.insert(el.id.clone());
                        }
                    }
                }
            }
        }
        out
    }
}

fn note_border_style_wire(style: StrokeStyle) -> &'static str {
    match style {
        StrokeStyle::Solid => "solid",
        StrokeStyle::Dash => "dash",
        StrokeStyle::None => "none",
    }
}

impl PlaygroundView {
    pub(super) fn apply_note_appearance(
        &mut self,
        action: &EdgelessElementAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            EdgelessElementAction::SetNoteBorderStyle(_)
            | EdgelessElementAction::SetNoteBorderSize(_)
            | EdgelessElementAction::SetNoteBorderRadius(_) => {
                let (field, value) = match action {
                    EdgelessElementAction::SetNoteBorderStyle(style) => (
                        "borderStyle",
                        Any::String(note_border_style_wire(*style).into()),
                    ),
                    EdgelessElementAction::SetNoteBorderSize(size) => {
                        ("borderSize", Any::Float64((*size).into()))
                    }
                    EdgelessElementAction::SetNoteBorderRadius(radius) => {
                        ("borderRadius", Any::Float64((*radius).into()))
                    }
                    _ => unreachable!(),
                };
                let ids = self.selected_unlocked_note_ids();
                if !ids.is_empty() {
                    let now_ms = self.now_ms(cx) as u64;
                    let commit = self.page_mut().ok().and_then(|page| {
                        page.structural_edit(now_ms, move |page| {
                            for id in &ids {
                                page.set_note_edgeless_prop(
                                    id,
                                    &["style", field],
                                    SessionValue::Any(value.clone()),
                                    now_ms,
                                )?;
                            }
                            Ok(())
                        })
                        .ok()
                        .flatten()
                    });
                    if let Some(commit) = commit {
                        self.did_edgeless_doc_commit(commit, cx);
                    }
                }
            }
            EdgelessElementAction::ToggleNoteAutoHeight => {
                let Some(snapshot) = self.snapshot.clone() else {
                    return;
                };
                let updates: Vec<(String, bool, Option<[f64; 4]>)> = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .filter(|i| {
                        self.edgeless.authoring.selection.contains(&i.id)
                            && !i.locked
                            && i.kind == SpatialItemKind::Note
                    })
                    .filter_map(|item| {
                        let node = snapshot.block(&item.id)?;
                        if note_collapse(node) {
                            Some((item.id.clone(), false, None))
                        } else {
                            let ch = note_collapsed_height(node).filter(|ch| *ch > 52.0)?;
                            let sc = note_scale(node) as f64;
                            let new_h = (ch * sc).max(40.0);
                            Some((
                                item.id.clone(),
                                true,
                                Some([
                                    item.rect.x as f64,
                                    item.rect.y as f64,
                                    item.rect.w as f64,
                                    new_h,
                                ]),
                            ))
                        }
                    })
                    .collect();
                if updates.is_empty() {
                    return;
                }
                let now_ms = self.now_ms(cx) as u64;
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        for (id, collapse, xywh) in &updates {
                            page.set_note_edgeless_prop(
                                id,
                                &["collapse"],
                                SessionValue::Any(if *collapse { Any::True } else { Any::False }),
                                now_ms,
                            )?;
                            if let Some(rect) = xywh {
                                page.set_block_xywh(id, *rect, now_ms)?;
                            }
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(c) = commit {
                    self.did_edgeless_doc_commit(c, cx);
                }
            }
            EdgelessElementAction::SetNoteScale(scale) => {
                self.edgeless.authoring.open_sub_menu = None;
                let Some(snapshot) = self.snapshot.clone() else {
                    return;
                };
                let target_scale = *scale;
                let updates: Vec<(String, [f64; 4])> = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .filter(|i| {
                        self.edgeless.authoring.selection.contains(&i.id)
                            && !i.locked
                            && i.kind == SpatialItemKind::Note
                    })
                    .filter_map(|item| {
                        let node = snapshot.block(&item.id)?;
                        let old_scale = (note_scale(node) as f64).max(0.1);
                        let ratio = (target_scale / old_scale).clamp(0.1, 10.0);
                        let new_w = (item.rect.w as f64 * ratio).max(40.0);
                        let new_h = (item.rect.h as f64 * ratio).max(40.0);
                        Some((
                            item.id.clone(),
                            [item.rect.x as f64, item.rect.y as f64, new_w, new_h],
                        ))
                    })
                    .collect();
                if updates.is_empty() {
                    return;
                }
                let now_ms = self.now_ms(cx) as u64;
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        for (id, xywh) in &updates {
                            page.set_note_edgeless_prop(
                                id,
                                &["scale"],
                                SessionValue::Any(Any::Float64(target_scale.into())),
                                now_ms,
                            )?;
                            page.set_block_xywh(id, *xywh, now_ms)?;
                        }
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(c) = commit {
                    self.did_edgeless_doc_commit(c, cx);
                }
            }
            _ => unreachable!(),
        }
    }

    fn selected_unlocked_note_ids(&self) -> Vec<String> {
        self.edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| {
                self.edgeless.authoring.selection.contains(&i.id)
                    && !i.locked
                    && i.kind == SpatialItemKind::Note
            })
            .map(|i| i.id.clone())
            .collect()
    }
}
