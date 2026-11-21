use blocksuite_editor::overlays::LinkedDocRowKind;
use blocksuite_playground_doc::DocResult;
use ui::Context;

use crate::{MentionInsertedEvent, PlaygroundMode, PlaygroundView};

impl PlaygroundView {
    pub fn mentioned_members(
        &self,
    ) -> Option<std::cell::Ref<'_, std::collections::BTreeSet<String>>> {
        self.page()?.referenced_mention_ids()
    }

    pub fn mention_menu_request(&self) -> Option<(&str, u64)> {
        let menu = self.overlays.linked_doc_menu()?;
        Some((menu.query.trim(), menu.member_request))
    }

    /// Refresh only member-dependent layout and the open member menu.
    pub fn notify_member_directory_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = self.overlays.linked_doc_menu() {
            let members = self.doc_directory().search_members(&menu.query);
            let has_more = self.doc_directory().member_search_has_more(&menu.query);
            let loading = self.doc_directory().member_search_loading(&menu.query);
            let raw_count = self.doc_directory().member_search_raw_count(&menu.query);
            let can_invite = self.can_invite_from(menu.table_cell.is_some());
            if let Some(menu) = self.overlays.linked_doc_menu_mut() {
                let selected = menu
                    .selection_explicit
                    .then(|| menu.rows().get(menu.selected).cloned())
                    .flatten();
                let selected_member = match &selected {
                    Some(LinkedDocRowKind::Member(index)) => {
                        menu.members.get(*index).map(|member| member.id.clone())
                    }
                    _ => None,
                };
                menu.members = members;
                menu.members_has_more = has_more;
                menu.members_loading = loading;
                menu.members_raw_count = raw_count;
                menu.can_invite_members = can_invite;
                let selected = if let Some(id) = selected_member {
                    menu.members
                        .iter()
                        .position(|member| member.id == id)
                        .map(LinkedDocRowKind::Member)
                } else {
                    selected
                };
                let row = selected
                    .and_then(|selected| menu.rows().iter().position(|row| *row == selected));
                menu.selection_explicit = row.is_some();
                let selected = row.unwrap_or_else(|| menu.default_selection());
                menu.reveal_selected |= menu.selected != selected;
                menu.selected = selected;
            }
        }
        cx.notify();
    }

    pub fn has_pending_mention(&self, event: &MentionInsertedEvent) -> bool {
        self.check_pending_mention(event).unwrap_or(false)
    }

    pub fn check_pending_mention(&self, event: &MentionInsertedEvent) -> DocResult<bool> {
        if self.page_readonly
            || event.mode == PlaygroundMode::Edgeless && self.edgeless_readonly
            || event.table_cell.is_some() && self.database_readonly
        {
            return Ok(false);
        }
        let Some(page) = self
            .state
            .workspace
            .page(&event.doc_id)
            .filter(|page| page.instance_id() == event.page_instance)
        else {
            return Ok(false);
        };
        page.has_pending_mention(&event.anchor)
    }

    pub fn attach_mention_notification(
        &mut self,
        event: &MentionInsertedEvent,
        receipt: &str,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if !self.check_pending_mention(event)? {
            return Ok(false);
        }
        let Some(page) = self.state.workspace.page_mut(&event.doc_id) else {
            return Ok(false);
        };
        let Some(commit) = page.attach_mention_notification(&event.anchor, receipt)? else {
            return Ok(false);
        };
        self.send_page_update(&event.doc_id, commit.update);
        if self.active_page_id() == Some(event.doc_id.as_str()) {
            self.refresh_document();
            cx.notify();
        }
        Ok(true)
    }
}
