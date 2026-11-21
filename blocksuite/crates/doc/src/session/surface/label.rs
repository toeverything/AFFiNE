use y_octo::{
    Any, SessionReadValue, SessionValue, TextAttributes, TextDeltaOp, TextInsert, TypePath,
    TypeTarget,
};

use crate::{
    DocResult,
    session::{PageCommit, PageDocSession, split_delta},
};

impl PageDocSession {
    /// Splice a UTF-16 range on a surface element's `Y.Text` field (`"text"` or `"title"`),
    /// preserving untouched prefix/suffix characters and formatting marks under concurrent edits.
    #[allow(clippy::too_many_arguments)]
    pub fn splice_surface_element_text(
        &mut self,
        surface_block_id: &str,
        element_id: &str,
        field: &str,
        utf16_start: u64,
        utf16_delete_len: u64,
        insert: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let elem_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value")
                .key(element_id),
        );
        match self.session.get_map_value(&elem_target, field)? {
            Some(SessionReadValue::Text(identity)) => {
                let target = TypeTarget::Identity(identity);
                self.splice_live_text(&target, utf16_start, utf16_delete_len, insert, now_ms)
            }
            other => {
                let old = match other {
                    Some(SessionReadValue::Any(Any::String(s))) => s,
                    _ => String::new(),
                };
                let mut u16_buf: Vec<u16> = old.encode_utf16().collect();
                let start = (utf16_start as usize).min(u16_buf.len());
                let del = (utf16_delete_len as usize).min(u16_buf.len() - start);
                if del == 0 && insert.is_empty() {
                    return Ok(None);
                }
                u16_buf.splice(start..start + del, insert.encode_utf16());
                let upgraded = String::from_utf16_lossy(&u16_buf);
                let delta = if upgraded.is_empty() {
                    Vec::new()
                } else {
                    vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text(upgraded),
                        format: None,
                    }]
                };
                self.advance_time(now_ms)?;
                let commit = self.session.map_set(
                    &elem_target,
                    field.to_string(),
                    SessionValue::Text(delta),
                )?;
                Ok(self.record_commit(commit))
            }
        }
    }

    /// Format a UTF-16 range in a surface label. Upgrade legacy string labels in the same edit.
    pub fn format_surface_label(
        &mut self,
        surface_id: &str,
        element_id: &str,
        range: std::ops::Range<u64>,
        attrs: TextAttributes,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if range.is_empty() {
            return Ok(None);
        }
        let elem = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_id)
                .key("prop:elements")
                .key("value")
                .key(element_id),
        );
        let field = self.session.get_map_value(&elem, "text")?;
        match field {
            Some(SessionReadValue::Text(identity)) => {
                self.advance_time(now_ms)?;
                let target = TypeTarget::Identity(identity);
                let commit = self.session.text_format(
                    &target,
                    range.start,
                    range.end - range.start,
                    attrs,
                )?;
                Ok(self.record_commit(commit))
            }
            Some(SessionReadValue::Any(Any::String(text))) => {
                let delta = [TextDeltaOp::Insert {
                    insert: TextInsert::Text(text),
                    format: None,
                }];
                let (mut head, tail) = split_delta(&delta, range.start)?;
                let (mut selected, tail) = split_delta(&tail, range.end - range.start)?;
                let mut attrs = attrs;
                attrs.retain(|_, value| !matches!(value, Any::Null));
                let format_attrs = (!attrs.is_empty()).then_some(attrs);
                for op in &mut selected {
                    if let TextDeltaOp::Insert { format, .. } = op {
                        *format = format_attrs.clone();
                    }
                }
                head.extend(selected);
                head.extend(tail);
                self.advance_time(now_ms)?;
                let commit =
                    self.session
                        .map_set(&elem, "text".into(), SessionValue::Text(head))?;
                Ok(self.record_commit(commit))
            }
            _ => Ok(None),
        }
    }
}
