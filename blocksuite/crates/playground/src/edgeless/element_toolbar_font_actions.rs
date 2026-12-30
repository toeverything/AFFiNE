//! Edgeless element toolbar typography mutations (`fontFamily`, `fontWeight`, `fontStyle`,
//! `fontSize`) with atomic single-step Undo and JS `0.27.5` font-family fallback.

use blocksuite_editor::edgeless::{is_font_style_supported, is_font_weight_supported};
use blocksuite_playground_doc::{read::SurfaceElementKind, session::PageDocSession};
use serde_json::{Value, json};
use ui::{Context, WindowTextSystem};
use y_octo::SessionValue;

use crate::PlaygroundView;

use super::{
    EdgelessElementAction, SpatialItemKind, measure_surface_text_xywh, paste_convert::json_to_any,
};

fn weight_wire_from_json(value: Option<&Value>) -> String {
    let raw = match value {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(|v| v.to_string())
            .or_else(|| n.as_u64().map(|v| v.to_string()))
            .or_else(|| n.as_f64().map(|v| (v.round() as i64).to_string()))
            .unwrap_or_default(),
        _ => String::new(),
    };
    match raw.as_str() {
        "" | "regular" | "Regular" | "normal" => "400".to_owned(),
        "light" | "Light" => "300".to_owned(),
        "medium" | "Medium" => "500".to_owned(),
        "semibold" | "Semibold" | "SemiBold" => "600".to_owned(),
        "bold" | "Bold" => "700".to_owned(),
        _ => raw,
    }
}

fn is_italic_from_json(value: Option<&Value>) -> bool {
    matches!(
        value.and_then(Value::as_str).unwrap_or("normal"),
        "italic" | "oblique"
    )
}

fn most_common<T: PartialEq>(values: Vec<T>) -> Option<T> {
    let mut groups: Vec<(T, usize)> = Vec::new();
    for value in values {
        if let Some((_, count)) = groups.iter_mut().find(|(v, _)| *v == value) {
            *count += 1;
        } else {
            groups.push((value, 1));
        }
    }
    groups
        .into_iter()
        .fold(None, |best: Option<(T, usize)>, item| match best {
            Some(prev) if prev.1 >= item.1 => Some(prev),
            _ => Some(item),
        })
        .map(|(value, _)| value)
}

fn most_common_weight(values: Vec<String>) -> Option<String> {
    let mut groups: Vec<(String, usize)> = Vec::new();
    for value in values {
        if let Some((_, count)) = groups.iter_mut().find(|(v, _)| *v == value) {
            *count += 1;
        } else {
            groups.push((value, 1));
        }
    }
    groups
        .into_iter()
        .min_by_key(|(value, count)| {
            let numeric = value.parse::<u32>().unwrap_or(u32::MAX);
            (std::cmp::Reverse(*count), numeric)
        })
        .map(|(value, _)| value)
}

impl PlaygroundView {
    pub(super) fn apply_element_font_action(
        &mut self,
        action: &EdgelessElementAction,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_edgeless_element_popovers();
        match action {
            EdgelessElementAction::SetFontFamily(family) => {
                self.apply_element_font_family(family, cx);
            }
            EdgelessElementAction::SetFontWeightAndStyle { weight, italic } => {
                self.apply_element_font_fields(
                    &[
                        ("fontWeight", json!(weight)),
                        (
                            "fontStyle",
                            json!(if *italic { "italic" } else { "normal" }),
                        ),
                    ],
                    cx,
                );
            }
            EdgelessElementAction::SetFontSize(size) => {
                self.apply_element_font_fields(&[("fontSize", json!(size))], cx);
            }
            EdgelessElementAction::SetFontWeight(weight) => {
                self.apply_element_font_fields(&[("fontWeight", json!(weight))], cx);
            }
            EdgelessElementAction::SetItalic(italic) => {
                self.apply_element_font_fields(
                    &[(
                        "fontStyle",
                        json!(if *italic { "italic" } else { "normal" }),
                    )],
                    cx,
                );
            }
            _ => {}
        }
        cx.notify();
    }

    /// Matches JS `0.27.5` `gfx/text/src/toolbar/actions.ts:127-143`: resolve selection-wide
    /// most common `fontWeight` and `fontStyle`, fall back to `Regular`/`Normal` when the
    /// target `family` does not support them, and write all three fields to every selected
    /// element in one atomic Undo step.
    fn apply_element_font_family(&mut self, family: &'static str, cx: &mut Context<Self>) {
        let Some(snap) = self.snapshot.as_deref() else {
            return;
        };
        let mut weights: Vec<String> = Vec::new();
        let mut italics: Vec<bool> = Vec::new();
        for item in self.edgeless.authoring.painted_items.iter() {
            if item.locked || !self.edgeless.authoring.selection.contains(&item.id) {
                continue;
            }
            if item.kind == SpatialItemKind::EdgelessText {
                if let Some(node) = snap.block(&item.id) {
                    weights.push(weight_wire_from_json(node.props.get("prop:fontWeight")));
                    italics.push(is_italic_from_json(node.props.get("prop:fontStyle")));
                }
                continue;
            }
            if let Some((_, el)) = super::find_surface_element(snap, &item.id) {
                match &el.kind {
                    SurfaceElementKind::Connector(conn) if !conn.text.is_empty() => {
                        let style = el.props.get("labelStyle").and_then(Value::as_object);
                        weights.push(weight_wire_from_json(
                            style.and_then(|s| s.get("fontWeight")),
                        ));
                        italics.push(is_italic_from_json(style.and_then(|s| s.get("fontStyle"))));
                    }
                    SurfaceElementKind::Shape(s) if !s.text.plain.is_empty() => {
                        weights.push(weight_wire_from_json(el.props.get("fontWeight")));
                        italics.push(is_italic_from_json(el.props.get("fontStyle")));
                    }
                    SurfaceElementKind::Text(_) => {
                        weights.push(weight_wire_from_json(el.props.get("fontWeight")));
                        italics.push(is_italic_from_json(el.props.get("fontStyle")));
                    }
                    _ => {}
                }
            }
        }
        let mut weight = most_common_weight(weights).unwrap_or_else(|| "400".to_owned());
        let mut italic = most_common(italics).unwrap_or(false);
        if !is_font_weight_supported(family, &weight) {
            weight = "400".to_owned();
        }
        if !is_font_style_supported(family, italic) {
            italic = false;
        }
        self.apply_element_font_fields(
            &[
                ("fontFamily", json!(family)),
                ("fontWeight", json!(weight)),
                ("fontStyle", json!(if italic { "italic" } else { "normal" })),
            ],
            cx,
        );
    }

    fn apply_element_font_fields(
        &mut self,
        fields_in: &[(&'static str, Value)],
        cx: &mut Context<Self>,
    ) {
        let Some(snap) = self.snapshot.as_deref() else {
            return;
        };
        let ts = WindowTextSystem::new(cx.text_system().clone());
        let updates: Vec<_> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|item| !item.locked && self.edgeless.authoring.selection.contains(&item.id))
            .filter_map(|item| {
                if item.kind == SpatialItemKind::EdgelessText {
                    let node = snap.block(&item.id)?;
                    let changed: Vec<(String, Value)> = fields_in
                        .iter()
                        .filter(|(field, _)| *field != "fontSize")
                        .filter_map(|(field, value)| {
                            let key = format!("prop:{field}");
                            (node.props.get(&key) != Some(value)).then(|| (key, value.clone()))
                        })
                        .collect();
                    return (!changed.is_empty()).then_some((item.id.clone(), None, changed));
                }

                let (surface_id, el) = super::find_surface_element(snap, &item.id)?;
                let fields = match &el.kind {
                    SurfaceElementKind::Connector(conn) if !conn.text.is_empty() => {
                        let mut style = el
                            .props
                            .get("labelStyle")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        let mut any_changed = false;
                        for (field, value) in fields_in {
                            if style.get(*field) != Some(value) {
                                style.insert((*field).into(), value.clone());
                                any_changed = true;
                            }
                        }
                        if !any_changed {
                            return None;
                        }
                        vec![("labelStyle".into(), Value::Object(style))]
                    }
                    SurfaceElementKind::Shape(_) => {
                        let changed: Vec<(String, Value)> = fields_in
                            .iter()
                            .filter(|(field, value)| el.props.get(*field) != Some(value))
                            .map(|(field, value)| ((*field).into(), value.clone()))
                            .collect();
                        if changed.is_empty() {
                            return None;
                        }
                        changed
                    }
                    SurfaceElementKind::Text(t) => {
                        let mut changed: Vec<(String, Value)> = Vec::new();
                        let mut text = t.clone();
                        for (field, value) in fields_in {
                            if el.props.get(*field) == Some(value) {
                                continue;
                            }
                            match *field {
                                "fontFamily" => text.font_family = value.as_str()?.into(),
                                "fontWeight" => text.font_weight = value.as_str()?.into(),
                                "fontStyle" => text.font_style = value.as_str()?.into(),
                                "fontSize" => text.font_size = value.as_f64()?,
                                _ => return None,
                            }
                            changed.push(((*field).into(), value.clone()));
                        }
                        if changed.is_empty() {
                            return None;
                        }
                        let xywh =
                            measure_surface_text_xywh(&text, text.font_size, self.theme, &ts);
                        changed.push(("xywh".into(), json!(PageDocSession::format_xywh(xywh))));
                        changed
                    }
                    _ => return None,
                };
                Some((item.id.clone(), Some(surface_id.to_string()), fields))
            })
            .collect();
        let now_ms = self.now_ms(cx) as u64;
        let Ok(page) = self.page_mut() else {
            return;
        };
        if let Ok(Some(commit)) = page.structural_edit(now_ms, |page| {
            for (id, surface_id, fields) in updates {
                for (key, value) in fields {
                    let value = SessionValue::Any(json_to_any(&value));
                    if let Some(surface_id) = &surface_id {
                        page.set_surface_element_field(surface_id, &id, key, value, now_ms)?;
                    } else {
                        page.set_block_prop(&id, key, value, now_ms)?;
                    }
                }
            }
            Ok(())
        }) {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }
}
