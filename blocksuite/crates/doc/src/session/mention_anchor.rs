use y_octo::{
    Any, RelativePosition, TextAttributes, TextDeltaOp, TextInsert, TypeIdentity, TypeTarget,
};

use super::{PageCommit, PageDocSession, table_cell::ResolvedCellValue};
use crate::DocResult;

/// Identifies the inserted CRDT character, even when surrounding text moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionAnchor {
    doc_id: String,
    block_id: String,
    property: MentionProperty,
    identity: TypeIdentity,
    position: RelativePosition,
    member_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MentionProperty {
    Block(&'static str),
    TableCell { row: String, column: String },
}

impl PageDocSession {
    pub fn capture_mention_anchor(
        &self,
        block_id: &str,
        cell: Option<&(String, String)>,
        offset: u64,
        member_id: &str,
    ) -> DocResult<Option<MentionAnchor>> {
        let (property, target) = if let Some((row, column)) = cell {
            let Some((_, ResolvedCellValue::LiveText(identity))) =
                self.resolve_live_table_cell_inner(block_id, row, column)?
            else {
                return Ok(None);
            };
            (
                MentionProperty::TableCell {
                    row: row.clone(),
                    column: column.clone(),
                },
                TypeTarget::Identity(identity),
            )
        } else {
            let (prop, target) = self.editable_text_key_and_target(block_id)?;
            (MentionProperty::Block(prop), target)
        };
        let TypeTarget::Identity(identity) = &target else {
            return Ok(None);
        };
        let position = self.session.create_relative_position(&target, offset, 0)?;
        if position.item.is_none() || self.mention_at(&target, offset, member_id)?.is_none() {
            return Ok(None);
        }
        Ok(Some(MentionAnchor {
            doc_id: self.guid().to_owned(),
            block_id: block_id.to_owned(),
            property,
            identity: identity.clone(),
            position,
            member_id: member_id.to_owned(),
        }))
    }

    pub fn has_pending_mention(&self, anchor: &MentionAnchor) -> DocResult<bool> {
        Ok(self.resolve_mention(anchor)?.is_some())
    }

    /// Write the receipt to the original character without adding an undo step.
    pub fn attach_mention_notification(
        &mut self,
        anchor: &MentionAnchor,
        notification: &str,
    ) -> DocResult<PageCommit> {
        if notification.trim().is_empty() {
            return Ok(None);
        }
        let Some((index, Any::Object(mut mention))) = self.resolve_mention(anchor)? else {
            return Ok(None);
        };
        mention.insert("notification".into(), Any::String(notification.to_owned()));
        let attrs = TextAttributes::from([("mention".into(), Any::Object(mention))]);
        match anchor.property {
            MentionProperty::Block(prop) => {
                self.format_text_untracked(&anchor.block_id, prop, index, 1, attrs)
            }
            MentionProperty::TableCell { .. } => {
                let target = TypeTarget::Identity(anchor.identity.clone());
                self.untracked_edit(move |page| {
                    page.session.text_format(&target, index, 1, attrs.clone())?;
                    Ok(())
                })
            }
        }
    }

    fn resolve_mention(&self, anchor: &MentionAnchor) -> DocResult<Option<(u64, Any)>> {
        if self.guid() != anchor.doc_id {
            return Ok(None);
        }
        let target = TypeTarget::Identity(anchor.identity.clone());
        let still_present = match &anchor.property {
            MentionProperty::Block(prop) => self
                .editable_text_key_and_target(&anchor.block_id)
                .is_ok_and(|(current_prop, current)| current_prop == *prop && current == target),
            MentionProperty::TableCell { row, column } => matches!(
                self.resolve_live_table_cell_inner(&anchor.block_id, row, column)?,
                Some((_, ResolvedCellValue::LiveText(id))) if id == anchor.identity
            ),
        };
        if !still_present {
            return Ok(None);
        }
        let Some(position) = self
            .session
            .resolve_relative_position(&anchor.position, false)
        else {
            return Ok(None);
        };
        if position.r#type != anchor.identity
            || self
                .session
                .create_relative_position(&target, position.index, 0)?
                .item
                != anchor.position.item
        {
            return Ok(None);
        }
        Ok(self
            .mention_at(&target, position.index, &anchor.member_id)?
            .map(|mention| (position.index, mention)))
    }

    fn mention_at(
        &self,
        target: &TypeTarget,
        index: u64,
        member_id: &str,
    ) -> DocResult<Option<Any>> {
        let mut start = 0;
        for op in self.session.read_text_delta(target)? {
            match op {
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(text),
                    format,
                } => {
                    let len = text.encode_utf16().count() as u64;
                    if index < start + len {
                        let Some(Any::Object(mention)) = format
                            .as_ref()
                            .and_then(|attributes| attributes.get("mention"))
                        else {
                            return Ok(None);
                        };
                        let matches = text.encode_utf16().nth((index - start) as usize)
                            == Some(u16::from(b' '))
                            && matches!(mention.get("member"), Some(Any::String(id)) if id == member_id)
                            && !mention.contains_key("notification");
                        return Ok(matches.then(|| Any::Object(mention.clone())));
                    }
                    start += len;
                }
                TextDeltaOp::Insert { .. } if start == index => return Ok(None),
                TextDeltaOp::Insert { .. } => start += 1,
                _ => {}
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{BlockSpec, ParagraphType};

    fn page() -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("mentions", 1)?;
        page.add_block(
            "body",
            BlockSpec::Paragraph {
                text: "😀".into(),
                paragraph_type: ParagraphType::Text,
            },
            None,
            None,
            1,
        )?;
        page.session.clear_history(true, true)?;
        Ok(page)
    }

    fn insert(page: &mut PageDocSession, offset: u64, time: u64) -> DocResult<MentionAnchor> {
        page.stop_capturing()?;
        page.apply_text_delta(
            "body",
            "prop:text",
            &[
                TextDeltaOp::Retain {
                    retain: offset,
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([(
                        "mention".into(),
                        Any::Object(Box::new(
                            [
                                ("member".into(), Any::String("user".into())),
                                ("extra".into(), Any::True),
                            ]
                            .into_iter()
                            .collect(),
                        )),
                    )])),
                },
            ],
            time,
        )?;
        Ok(page
            .capture_mention_anchor("body", None, offset, "user")?
            .unwrap())
    }

    #[test]
    fn mention_anchor_tracks_its_utf16_character_through_surrounding_edits() -> DocResult {
        let mut page = page()?;
        let anchor = insert(&mut page, 2, 2)?;
        assert!(anchor.position.item.is_some());
        assert_eq!(page.resolve_mention(&anchor)?.unwrap().0, 2);
        page.insert_text("body", "prop:text", 0, "😀", 3)?;
        page.insert_text("body", "prop:text", 5, "end", 4)?;
        assert_eq!(page.resolve_mention(&anchor)?.unwrap().0, 4);
        assert!(
            page.attach_mention_notification(&anchor, "receipt")?
                .is_some()
        );
        let (text, _) = page.read_editable_text("body")?;
        assert_eq!(text.plain, "😀😀 end");
        assert!(text.delta.iter().any(|op| matches!(op,
            TextDeltaOp::Insert { format: Some(attrs), .. }
            if matches!(attrs.get("mention"), Some(Any::Object(value))
                if value.get("notification") == Some(&Any::String("receipt".into()))
                    && value.get("extra") == Some(&Any::True))
        )));
        assert!(
            page.attach_mention_notification(&anchor, "again")?
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn mention_anchor_refuses_same_member_reinserted_at_same_offset() -> DocResult {
        let mut page = page()?;
        let anchor = insert(&mut page, 2, 2)?;
        page.remove_text("body", "prop:text", 2, 1, 3)?;
        let replacement = insert(&mut page, 2, 4)?;
        assert_ne!(anchor.position.item, replacement.position.item);
        assert!(page.attach_mention_notification(&anchor, "old")?.is_none());
        assert!(page.has_pending_mention(&replacement)?);
        Ok(())
    }

    #[test]
    fn receipt_changes_only_one_of_two_adjacent_mentions_of_the_same_member() -> DocResult {
        let mut page = page()?;
        let first = insert(&mut page, 2, 2)?;
        let second = insert(&mut page, 3, 3)?;
        assert_eq!(page.resolve_mention(&first)?.unwrap().0, 2);
        assert_eq!(page.resolve_mention(&second)?.unwrap().0, 3);
        assert!(page.attach_mention_notification(&first, "first")?.is_some());
        assert!(!page.has_pending_mention(&first)?);
        assert!(page.has_pending_mention(&second)?);
        Ok(())
    }

    #[test]
    fn mention_receipt_leaves_one_tracked_undo_and_preserves_redo() -> DocResult {
        let mut page = page()?;
        let anchor = insert(&mut page, 2, 2)?;
        let revision = page.revision();
        assert!(
            page.attach_mention_notification(&anchor, "receipt")?
                .is_some()
        );
        assert!(page.revision() > revision);
        assert!(page.undo()?.is_some());
        let (text, _) = page.read_editable_text("body")?;
        assert_eq!(text.plain, "😀");
        assert!(
            text.delta
                .iter()
                .all(|op| matches!(op, TextDeltaOp::Insert { format: None, .. }))
        );
        assert!(page.undo()?.is_none());
        assert!(page.redo()?.is_some());
        assert_eq!(page.read_editable_text("body")?.0.plain, "😀 ");
        Ok(())
    }
    #[test]
    fn table_cell_receipt_replicates_and_undo_still_removes_the_whole_mention() -> DocResult {
        let mut page = page()?;
        page.add_block(
            "table",
            BlockSpec::Table {
                rows: vec![vec!["😀".into()]],
            },
            None,
            None,
            3,
        )?;
        page.stop_capturing()?;
        page.session.clear_history(true, true)?;
        let table = page.read_table_block("table")?.unwrap();
        let cell = (
            table.rows[0].row_id.clone(),
            table.columns[0].column_id.clone(),
        );
        let mut peer = PageDocSession::new("mentions", 2)?;
        peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let insert = page
            .apply_table_cell_text_delta(
                "table",
                &cell.0,
                &cell.1,
                &[
                    TextDeltaOp::Retain {
                        retain: 2,
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(TextAttributes::from([(
                            "mention".into(),
                            Any::Object(Box::new(
                                [("member".into(), Any::String("user".into()))]
                                    .into_iter()
                                    .collect(),
                            )),
                        )])),
                    },
                ],
                4,
            )?
            .unwrap();
        peer.apply_remote_update_v1(&insert.update)?;
        let anchor = page
            .capture_mention_anchor("table", Some(&cell), 2, "user")?
            .unwrap();
        let peer_anchor = peer
            .capture_mention_anchor("table", Some(&cell), 2, "user")?
            .unwrap();
        let receipt = page
            .attach_mention_notification(&anchor, "notice")?
            .unwrap();
        peer.apply_remote_update_v1(&receipt.update)?;
        assert!(!peer.has_pending_mention(&peer_anchor)?);
        let table = peer.read_table_block("table")?.unwrap();
        let text = &table.cells[&cell].text;
        let TextDeltaOp::Insert {
            format: Some(attrs),
            ..
        } = text.delta.last().unwrap()
        else {
            panic!("peer lost the mention format");
        };
        let Any::Object(mark) = &attrs["mention"] else {
            panic!("peer lost the mention");
        };
        assert_eq!(mark["notification"], Any::String("notice".into()));
        let undo = page.undo()?.unwrap();
        peer.apply_remote_update_v1(&undo.update)?;
        for replica in [&page, &peer] {
            let table = replica.read_table_block("table")?.unwrap();
            assert_eq!(table.cells[&cell].text.plain, "😀");
        }
        assert!(page.undo()?.is_none());
        let redo = page.redo()?.unwrap();
        peer.apply_remote_update_v1(&redo.update)?;
        for replica in [&page, &peer] {
            let table = replica.read_table_block("table")?.unwrap();
            assert_eq!(table.cells[&cell].text.plain, "😀 ");
        }
        Ok(())
    }
}
