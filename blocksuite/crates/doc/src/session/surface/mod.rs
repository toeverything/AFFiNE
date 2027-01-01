mod label;
mod paste;

pub use paste::{PasteParent, PasteRoot, PastedBlockNode};

use y_octo::{
    Any, RelativePosition, SessionCommit, SessionReadValue, SessionTxOrigin, SessionValue,
    TextDeltaOp, TextInsert, TypePath, TypeTarget,
};

use crate::{
    DocError, DocResult,
    schema::{BlockSpec, SurfaceElementSpec},
};

use super::{PageCommit, PageDocSession, SelectionSnapshot, block_target};

impl PageDocSession {
    /// Add a surface element inside `surface_block_id`'s `prop:elements.value` `Y.Map`.
    pub fn add_surface_element(
        &mut self,
        surface_block_id: &str,
        element_id: impl Into<String>,
        index: &str,
        spec: SurfaceElementSpec,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let element_id = element_id.into();
        let entries = spec.into_ymap_entries(&element_id, index);
        for (key, value) in &entries {
            ensure_finite_session_value(value)?;
            if key == "xywh"
                && let SessionValue::Any(Any::String(raw)) = value
            {
                let coords: [f64; 4] = serde_json::from_str(raw).map_err(|_| {
                    DocError::InvalidState("invalid xywh in surface element".into())
                })?;
                Self::try_format_xywh(coords)?;
            }
        }
        self.advance_time(now_ms)?;
        let elements_value_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value"),
        );
        let commit = self.session.map_set(
            &elements_value_target,
            element_id,
            SessionValue::Map(entries),
        )?;
        Ok(self.record_commit(commit))
    }

    /// Update a field on an existing surface element.
    pub fn set_surface_element_field(
        &mut self,
        surface_block_id: &str,
        element_id: &str,
        field: impl Into<String>,
        value: SessionValue,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        ensure_finite_session_value(&value)?;
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value")
                .key(element_id),
        );
        let commit = self.session.map_set(&target, field.into(), value)?;
        Ok(self.record_commit(commit))
    }

    /// Update one field on an existing surface element as an independent undo step without
    /// cloning a validation shadow document.
    pub fn set_surface_element_field_undo_step(
        &mut self,
        surface_block_id: &str,
        element_id: &str,
        field: impl Into<String>,
        value: SessionValue,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_finite_session_value(&value)?;
        let elements_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value"),
        );
        let target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value")
                .key(element_id),
        );
        self.single_map_set_undo_step(
            Some(&elements_target),
            element_id,
            &target,
            field.into(),
            value,
            now_ms,
        )
    }

    /// Maximum coordinate magnitude accepted by [`Self::try_format_xywh`] so `(v * 100.0).round()`
    /// stays exact in `f64` and never overflows `i64`.
    const MAX_XYWH_COORD: f64 = 1e15;

    /// Validate and format `[x, y, w, h]` into BlockSuite's wire `xywh` JSON string, rejecting
    /// non-finite or out-of-range coordinates with zero CRDT mutation.
    pub fn try_format_xywh(xywh: [f64; 4]) -> DocResult<String> {
        if !xywh
            .iter()
            .all(|v| v.is_finite() && v.abs() <= Self::MAX_XYWH_COORD)
        {
            return Err(DocError::InvalidState(format!(
                "non-finite or out-of-range xywh: {xywh:?}"
            )));
        }
        Ok(Self::format_xywh(xywh))
    }

    /// Format `[x, y, w, h]` into BlockSuite's wire `xywh` JSON string.
    /// Non-finite values are sanitized to `0` and out-of-range values are clamped so this never
    /// emits invalid JSON (`NaN`/`inf`) or overflows `i64`.
    pub fn format_xywh(xywh: [f64; 4]) -> String {
        let fmt = |v: f64| {
            let safe = if v.is_finite() {
                v.clamp(-Self::MAX_XYWH_COORD, Self::MAX_XYWH_COORD)
            } else {
                0.0
            };
            let rounded = (safe * 100.0).round() / 100.0;
            if (rounded - rounded.round()).abs() < 1e-6 {
                format!("{}", rounded.round() as i64)
            } else {
                format!("{rounded}")
            }
        };
        format!(
            "[{},{},{},{}]",
            fmt(xywh[0]),
            fmt(xywh[1]),
            fmt(xywh[2]),
            fmt(xywh[3])
        )
    }

    /// Find the page's existing `affine:surface` block, or create one under the root page.
    pub fn ensure_surface_block(&mut self, now_ms: u64) -> DocResult<String> {
        let snapshot = self.read_page_snapshot()?;
        let root = snapshot
            .root
            .as_ref()
            .ok_or_else(|| DocError::InvalidState("page has no root block".into()))?;
        if let Some(surface) = root
            .children
            .iter()
            .find(|c| matches!(c.content, crate::read::BlockContent::Surface { .. }))
        {
            return Ok(surface.id.clone());
        }
        let surface_id = format!("surface:{}", root.id);
        self.add_block(
            surface_id.clone(),
            BlockSpec::Surface,
            Some(&root.id),
            Some(0),
            now_ms,
        )?;
        Ok(surface_id)
    }

    /// Remove a surface element from `surface_block_id`'s `prop:elements.value` `Y.Map`.
    pub fn remove_surface_element(
        &mut self,
        surface_block_id: &str,
        element_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.advance_time(now_ms)?;
        let elements_value_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value"),
        );
        let commit = self
            .session
            .map_remove(&elements_value_target, element_id)?;
        Ok(self.record_commit(commit))
    }

    /// Update multiple fields on an existing surface element in one tracked transaction.
    pub fn update_surface_element_fields(
        &mut self,
        surface_block_id: &str,
        element_id: &str,
        fields: Vec<(String, SessionValue)>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        for (_, value) in &fields {
            ensure_finite_session_value(value)?;
        }
        let surface_block_id = surface_block_id.to_string();
        let element_id = element_id.to_string();
        self.structural_edit(now_ms, move |page| {
            let target = TypeTarget::Path(
                TypePath::root("blocks")
                    .key(&surface_block_id)
                    .key("prop:elements")
                    .key("value")
                    .key(&element_id),
            );
            for (field, value) in fields {
                page.session.map_set(&target, field, value)?;
            }
            Ok(())
        })
    }

    /// Splice a UTF-16 range on a block's `prop:title` `Y.Text` (e.g. `affine:frame`),
    /// preserving untouched prefix/suffix characters and marks.
    pub fn splice_block_title_text(
        &mut self,
        block_id: &str,
        utf16_start: u64,
        utf16_delete_len: u64,
        insert: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key("prop:title"));
        if self.session.read_text_len(&target).is_err() {
            return Ok(None);
        }
        self.splice_live_text(&target, utf16_start, utf16_delete_len, insert, now_ms)
    }

    /// Encode a `RelativePosition` at UTF-16 `offset` on a surface element's `Y.Text` field.
    pub fn encode_surface_text_relative_position(
        &self,
        surface_block_id: &str,
        element_id: &str,
        field: &str,
        offset: u64,
    ) -> DocResult<Option<RelativePosition>> {
        let elem_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value")
                .key(element_id),
        );
        let Some(SessionReadValue::Text(identity)) =
            self.session.get_map_value(&elem_target, field)?
        else {
            return Ok(None);
        };
        let target = TypeTarget::Identity(identity);
        let clamped = offset.min(self.session.read_text_len(&target)?);
        Ok(Some(
            self.session
                .create_relative_position(&target, clamped, -1)?,
        ))
    }

    /// Resolve a `RelativePosition` back to a UTF-16 offset on a surface element's `Y.Text` field.
    pub fn resolve_surface_text_relative_position(
        &self,
        surface_block_id: &str,
        element_id: &str,
        field: &str,
        pos: &RelativePosition,
    ) -> DocResult<Option<u64>> {
        let elem_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value")
                .key(element_id),
        );
        let Some(SessionReadValue::Text(identity)) =
            self.session.get_map_value(&elem_target, field)?
        else {
            return Ok(None);
        };
        let Some(abs) = self.session.resolve_relative_position(pos, true) else {
            return Ok(None);
        };
        Ok((abs.r#type == identity).then_some(abs.index))
    }

    /// Encode a `RelativePosition` at UTF-16 `offset` on a block's `prop:title` `Y.Text`.
    pub fn encode_block_title_relative_position(
        &self,
        block_id: &str,
        offset: u64,
    ) -> DocResult<Option<RelativePosition>> {
        let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let Some(SessionReadValue::Text(identity)) =
            self.session.get_map_value(&block, "prop:title")?
        else {
            return Ok(None);
        };
        let target = TypeTarget::Identity(identity);
        let clamped = offset.min(self.session.read_text_len(&target)?);
        Ok(Some(
            self.session
                .create_relative_position(&target, clamped, -1)?,
        ))
    }

    /// Resolve a `RelativePosition` back to a UTF-16 offset on a block's `prop:title` `Y.Text`.
    pub fn resolve_block_title_relative_position(
        &self,
        block_id: &str,
        pos: &RelativePosition,
    ) -> DocResult<Option<u64>> {
        let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let Some(SessionReadValue::Text(identity)) =
            self.session.get_map_value(&block, "prop:title")?
        else {
            return Ok(None);
        };
        let Some(abs) = self.session.resolve_relative_position(pos, true) else {
            return Ok(None);
        };
        Ok((abs.r#type == identity).then_some(abs.index))
    }

    /// Create an Edgeless-only Note (`prop:displayMode = "edgeless"`) with an initial paragraph
    /// child in one atomic undoable transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn add_edgeless_note(
        &mut self,
        root_id: &str,
        note_id: &str,
        para_id: &str,
        index: &str,
        xywh: [f64; 4],
        text: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let xywh_str = Self::try_format_xywh(xywh)?;
        let root_id = root_id.to_string();
        let note_id = note_id.to_string();
        let para_id = para_id.to_string();
        let index = index.to_string();
        let text = text.to_string();
        self.structural_edit(now_ms, move |page| {
            page.add_block(
                &note_id,
                BlockSpec::Note {
                    xywh: Some(xywh_str.clone()),
                },
                Some(&root_id),
                None,
                now_ms,
            )?;
            let note_target = block_target(&note_id);
            page.session.map_set(
                &note_target,
                "prop:displayMode".to_string(),
                SessionValue::Any(Any::String("edgeless".into())),
            )?;
            page.set_block_index(&note_id, &index, now_ms)?;
            page.add_block(
                &para_id,
                BlockSpec::Paragraph {
                    paragraph_type: crate::schema::ParagraphType::Text,
                    text,
                },
                Some(&note_id),
                None,
                now_ms,
            )?;
            Ok(())
        })
    }

    /// Create an `affine:edgeless-text` block under `surface_id` (creating `affine:surface`
    /// inside the same transaction when `surface_id` is `None`) with an initial paragraph child
    /// in one atomic undoable transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn add_edgeless_text(
        &mut self,
        surface_id: Option<&str>,
        text_block_id: &str,
        para_id: &str,
        index: &str,
        xywh: [f64; 4],
        text: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let xywh_str = Self::try_format_xywh(xywh)?;
        let surface_id = surface_id.map(str::to_string);
        let text_block_id = text_block_id.to_string();
        let para_id = para_id.to_string();
        let index = index.to_string();
        let text = text.to_string();
        self.structural_edit(now_ms, move |page| {
            let sid = match &surface_id {
                Some(id) => id.clone(),
                None => page.ensure_surface_block(now_ms)?,
            };
            page.add_block(
                &text_block_id,
                BlockSpec::EdgelessText {
                    xywh: Some(xywh_str.clone()),
                },
                Some(&sid),
                None,
                now_ms,
            )?;
            page.set_block_index(&text_block_id, &index, now_ms)?;
            page.add_block(
                &para_id,
                BlockSpec::Paragraph {
                    paragraph_type: crate::schema::ParagraphType::Text,
                    text,
                },
                Some(&text_block_id),
                None,
                now_ms,
            )?;
            Ok(())
        })
    }

    /// Create an `affine:frame` under `surface_id` (creating `affine:surface` inside the same
    /// transaction when `surface_id` is `None`), set its `prop:index`, and populate
    /// `prop:childElementIds` with `enclosed_ids` in one atomic undoable transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn add_frame_with_children(
        &mut self,
        surface_id: Option<&str>,
        frame_id: &str,
        title: &str,
        index: &str,
        xywh: [f64; 4],
        enclosed_ids: &[&str],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let xywh_str = Self::try_format_xywh(xywh)?;
        let surface_id = surface_id.map(str::to_string);
        let frame_id = frame_id.to_string();
        let title = title.to_string();
        let index = index.to_string();
        let enclosed_ids: Vec<String> = enclosed_ids.iter().map(|s| (*s).to_string()).collect();
        self.structural_edit(now_ms, move |page| {
            let sid = match &surface_id {
                Some(id) => id.clone(),
                None => page.ensure_surface_block(now_ms)?,
            };
            page.add_block(
                &frame_id,
                BlockSpec::Frame {
                    title,
                    xywh: Some(xywh_str.clone()),
                    presentation_index: Some(index.clone()),
                },
                Some(&sid),
                None,
                now_ms,
            )?;
            page.set_block_index(&frame_id, &index, now_ms)?;
            if !enclosed_ids.is_empty() {
                page.set_frame_child_element_ids(&frame_id, &enclosed_ids, now_ms)?;
            }
            Ok(())
        })
    }

    /// Commit a connector label on close (matching BlockSuite `edgeless-connector-label-editor.ts`):
    /// - If `trimmed_text.is_empty()`, removes `"text"`, `"labelXYWH"`, and `"labelOffset"`.
    /// - Otherwise sets `labelDisplay: true`, writes `labelOffset` (`{ distance: 0.5, anchor: "center" }`)
    ///   as a plain `Any::Object` if absent, and writes `labelXYWH` as a plain array.
    pub fn commit_connector_label(
        &mut self,
        surface_block_id: &str,
        element_id: &str,
        trimmed_text: &str,
        label_xywh: [f64; 4],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if !trimmed_text.is_empty() {
            return self.update_connector_label_geometry(
                surface_block_id,
                element_id,
                label_xywh,
                now_ms,
            );
        }
        self.advance_time(now_ms)?;
        let elem_target = connector_label_target(surface_block_id, element_id);
        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        for key in ["text", "labelXYWH", "labelOffset"] {
            let _ = self.session.map_remove(&elem_target, key);
        }
        let commit = self.session.commit_tx()?;
        Ok(self.record_commit(commit))
    }

    /// Update connector label geometry without replacing the text or an existing offset.
    pub fn update_connector_label_geometry(
        &mut self,
        surface_block_id: &str,
        element_id: &str,
        label_xywh: [f64; 4],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if !label_xywh.iter().all(|v| v.is_finite()) {
            return Err(DocError::InvalidState(format!(
                "non-finite connector label xywh for {element_id}"
            )));
        }
        self.advance_time(now_ms)?;
        let elem_target = connector_label_target(surface_block_id, element_id);
        let has_offset = self
            .session
            .get_map_value(&elem_target, "labelOffset")?
            .is_some();
        let mut fields = vec![
            ("labelDisplay".to_string(), SessionValue::Any(Any::True)),
            (
                "labelXYWH".to_string(),
                SessionValue::Any(Any::Array(
                    label_xywh
                        .into_iter()
                        .map(|v| Any::Float64(v.into()))
                        .collect(),
                )),
            ),
        ];
        if !has_offset {
            let mut offset_map = y_octo::AHashMap::default();
            offset_map.insert("distance".to_string(), Any::Float64(0.5.into()));
            offset_map.insert("anchor".to_string(), Any::String("center".to_string()));
            fields.push((
                "labelOffset".to_string(),
                SessionValue::Any(Any::Object(Box::new(offset_map))),
            ));
        }
        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        let res = (|| -> DocResult {
            for (field, value) in fields {
                self.session.map_set(&elem_target, field, value)?;
            }
            Ok(())
        })();
        let commit = self.session.commit_tx();
        res?;
        Ok(self.record_commit(commit?))
    }

    /// Replace the `Y.Text` field (`"text"` or `"title"`) on a surface element.
    pub fn set_surface_element_text(
        &mut self,
        surface_block_id: &str,
        element_id: &str,
        field: &str,
        text: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.advance_time(now_ms)?;
        let elem_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value")
                .key(element_id),
        );
        let existing = self.session.get_map_value(&elem_target, field)?;
        match existing {
            Some(SessionReadValue::Text(identity)) => {
                let target = TypeTarget::Identity(identity);
                let len = self.session.read_text_len(&target)?;
                let text = text.to_string();
                self.structural_edit(now_ms, move |page| {
                    if len > 0 {
                        page.session.text_remove(&target, 0, len)?;
                    }
                    if !text.is_empty() {
                        page.session.text_insert(&target, 0, &text)?;
                    }
                    Ok(())
                })
            }
            _ => {
                let delta = if text.is_empty() {
                    Vec::new()
                } else {
                    vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text(text.to_string()),
                        format: None,
                    }]
                };
                let commit = self.session.map_set(
                    &elem_target,
                    field.to_string(),
                    SessionValue::Text(delta),
                )?;
                Ok(self.record_commit(commit))
            }
        }
    }

    /// Replace `prop:title` `Y.Text` on a block (such as `affine:frame` or `affine:page`).
    pub fn set_block_title_text(
        &mut self,
        block_id: &str,
        text: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key("prop:title"));
        let len = self.session.read_text_len(&target).unwrap_or(0);
        let text = text.to_string();
        self.structural_edit(now_ms, move |page| {
            if len > 0 {
                page.session.text_remove(&target, 0, len)?;
            }
            if !text.is_empty() {
                page.session.text_insert(&target, 0, &text)?;
            }
            Ok(())
        })
    }
}

fn ensure_finite_any(any: &Any) -> DocResult {
    match any {
        Any::Float64(v) if !v.0.is_finite() => Err(DocError::InvalidState(
            "non-finite float in surface element field".into(),
        )),
        Any::Array(items) => {
            for item in items {
                ensure_finite_any(item)?;
            }
            Ok(())
        }
        Any::Object(map) => {
            for val in map.values() {
                ensure_finite_any(val)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn ensure_finite_session_value(value: &SessionValue) -> DocResult {
    match value {
        SessionValue::Any(any) => ensure_finite_any(any),
        SessionValue::Array(items) => {
            for item in items {
                ensure_finite_session_value(item)?;
            }
            Ok(())
        }
        SessionValue::Map(entries) => {
            for (_, v) in entries {
                ensure_finite_session_value(v)?;
            }
            Ok(())
        }
        SessionValue::Text(_)
        | SessionValue::Doc { .. }
        | SessionValue::XmlElement { .. }
        | SessionValue::XmlFragment(_)
        | SessionValue::XmlText(_)
        | SessionValue::XmlHook { .. } => Ok(()),
    }
}

fn connector_label_target(surface_id: &str, element_id: &str) -> TypeTarget {
    TypeTarget::Path(
        TypePath::root("blocks")
            .key(surface_id)
            .key("prop:elements")
            .key("value")
            .key(element_id),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xywh_rotate_and_connector_label_reject_non_finite_without_mutation() {
        assert_eq!(
            PageDocSession::format_xywh([f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e30]),
            "[0,0,0,1000000000000000]"
        );
        assert!(PageDocSession::try_format_xywh([f64::NAN, 0.0, 10.0, 10.0]).is_err());
        assert!(PageDocSession::try_format_xywh([0.0, f64::INFINITY, 10.0, 10.0]).is_err());
        assert!(PageDocSession::try_format_xywh([1e20, 0.0, 10.0, 10.0]).is_err());
        assert_eq!(
            PageDocSession::try_format_xywh([1.25, -2.0, 100.0, 50.5]).unwrap(),
            "[1.25,-2,100,50.5]"
        );

        let mut page = PageDocSession::new("p-geo", 1).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Geo".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note {
                xywh: Some("[0,0,100,100]".into()),
            },
            Some("root"),
            None,
            3,
        )
        .unwrap();
        let sv_before = page.encode_state_vector_v1().unwrap();

        assert!(
            page.set_block_xywh("note", [f64::NAN, 0.0, 10.0, 10.0], 10)
                .is_err()
        );
        assert!(
            page.set_block_xywh_undo_step("note", [0.0, f64::INFINITY, 10.0, 10.0], 11)
                .is_err()
        );
        assert!(page.set_block_rotate("note", f64::NAN, 12).is_err());
        assert!(
            page.set_block_rotate_undo_step("note", f64::NEG_INFINITY, 13)
                .is_err()
        );
        assert!(
            page.update_connector_label_geometry("surf", "conn", [0.0, 0.0, f64::NAN, 20.0], 14)
                .is_err()
        );
        assert!(
            page.add_edgeless_note("root", "n2", "p2", "a1", [1e20, 0.0, 10.0, 10.0], "hi", 15)
                .is_err()
        );
        // Verify batch xywh also rejects non-finite coordinates without mutating existing target.
        assert!(
            page.set_spatial_xywh_batch_undo_step(&[(None, "note", [f64::NAN, 2.0, 3.0, 4.0])], 16)
                .is_err()
        );
        assert!(
            page.set_surface_element_field(
                "surf",
                "s1",
                "rotate",
                SessionValue::Any(Any::Float64(f64::NAN.into())),
                17,
            )
            .is_err()
        );
        assert!(
            page.set_surface_element_field_undo_step(
                "surf",
                "s1",
                "labelXYWH",
                SessionValue::Any(Any::Array(vec![Any::Float64(f64::INFINITY.into())])),
                18,
            )
            .is_err()
        );
        assert!(
            page.update_surface_element_fields(
                "surf",
                "s1",
                vec![(
                    "rotate".into(),
                    SessionValue::Any(Any::Float64(f64::NEG_INFINITY.into()))
                )],
                19,
            )
            .is_err()
        );
        assert!(
            page.add_surface_element(
                "surf",
                "c-nan-end",
                "a1",
                SurfaceElementSpec::Connector {
                    mode: 1,
                    seed: 1,
                    source: crate::schema::ConnectorEndpointSpec::point(f64::NAN, 0.0),
                    target: crate::schema::ConnectorEndpointSpec::point(10.0, 10.0),
                    text: None,
                    label_xywh: None,
                },
                20,
            )
            .is_err()
        );
        assert!(
            page.add_surface_element(
                "surf",
                "c-inf-label",
                "a2",
                SurfaceElementSpec::Connector {
                    mode: 1,
                    seed: 2,
                    source: crate::schema::ConnectorEndpointSpec::point(0.0, 0.0),
                    target: crate::schema::ConnectorEndpointSpec::point(10.0, 10.0),
                    text: Some("lbl".into()),
                    label_xywh: Some([0.0, f64::INFINITY, 40.0, 20.0]),
                },
                21,
            )
            .is_err()
        );
        assert!(
            page.add_surface_element(
                "surf",
                "b-inf-pts",
                "a3",
                SurfaceElementSpec::Brush {
                    seed: 3,
                    points: vec![vec![0.0, f64::INFINITY, 0.5]],
                    xywh: "[0,0,10,10]".into(),
                },
                22,
            )
            .is_err()
        );
        assert!(
            page.add_surface_element(
                "surf",
                "s-bad-xywh",
                "a4",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[1e30,0,10,10]".into(),
                    seed: 4,
                    filled: true,
                    text: None,
                },
                23,
            )
            .is_err()
        );
        assert_eq!(page.encode_state_vector_v1().unwrap(), sv_before);
        let snap = page.read_page_snapshot().unwrap();
        assert_eq!(
            snap.block("note").unwrap().props["prop:xywh"],
            serde_json::json!("[0,0,100,100]")
        );
    }
}
