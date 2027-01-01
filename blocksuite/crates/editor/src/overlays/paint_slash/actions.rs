//! Slash menu actions: the scene context, pointer hover, item execution, and the key state
//! machine.

use super::*;

pub(super) fn slash_context_for_scene(
    scene: &OverlayScene<'_>,
    block_id: &str,
    calendar_now: Option<(i64, i32)>,
    host_actions: &[HostAction],
) -> SlashContext {
    slash_context_for_block(
        scene.snapshot,
        block_id,
        scene.screen_transform.is_some(),
        scene.is_touch || scene.form_factor.is_touch_form_factor(),
        calendar_now,
        host_actions,
        scene.locale,
    )
}

impl Overlays {
    fn current_slash_entries(&self, query: &str, mut context: SlashContext) -> Vec<SlashEntry> {
        context.host_actions = self.host_slash_actions().to_vec();
        let caps = self.keyboard_toolbar.capabilities;
        slash_entries_in_context(
            query,
            !self.database_readonly,
            caps.can_pick_images,
            caps.can_pick_attachments,
            context,
        )
    }

    pub(in crate::overlays) fn slash_hover(
        &mut self,
        index: usize,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        let Some((q, ctx)) = self
            .slash_menu()
            .map(|m| (m.query.clone(), m.context.clone()))
        else {
            return;
        };
        let entries = self.current_slash_entries(&q, ctx);
        let Some(menu) = self.open_slash_mut() else {
            return;
        };
        let Some(entry) = entries.get(index) else {
            return;
        };
        let want_sub = matches!(entry, SlashEntry::Submenu { .. }) && menu.query.trim().is_empty();
        if menu.selected != index || menu.submenu_open != want_sub {
            menu.selected = index;
            menu.submenu_open = want_sub;
            menu.hover_since_ms = now_ms;
            if want_sub {
                menu.submenu_selected = 0;
            }
            effects.slash_preview_timer = true;
            effects.redraw = true;
        }
    }

    pub(in crate::overlays) fn slash_submenu_hover(
        &mut self,
        index: usize,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        if let Some(menu) = self.open_slash_mut()
            && menu.submenu_open
            && menu.submenu_selected != index
        {
            menu.submenu_selected = index;
            menu.hover_since_ms = now_ms;
            effects.slash_preview_timer = true;
            effects.redraw = true;
        }
    }

    pub(in crate::overlays) fn execute_slash(
        &mut self,
        index: Option<usize>,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        let Some((q, ctx)) = self
            .slash_menu()
            .map(|m| (m.query.clone(), m.context.clone()))
        else {
            return;
        };
        let entries = self.current_slash_entries(&q, ctx);
        let Some(menu) = self.open_slash_mut() else {
            return;
        };
        let idx = index.unwrap_or(menu.selected);
        let Some(entry) = entries.get(idx) else {
            return;
        };
        match entry.command() {
            Some(command) => {
                effects.edits.push(DocEdit::Slash {
                    block_id: menu.block_id.clone(),
                    command,
                    typed: menu.query_in_document,
                });
                self.close_slash(now_ms);
            }
            None => {
                menu.selected = idx;
                menu.submenu_open = true;
                menu.submenu_selected = 0;
            }
        }
        effects.redraw = true;
    }

    pub(in crate::overlays) fn execute_slash_submenu(
        &mut self,
        index: Option<usize>,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        let Some(menu) = self.slash_menu() else {
            return;
        };
        let sub_items = slash_submenu_items(OTHER_HEADINGS_SUBMENU_ID);
        let Some(item) = sub_items.get(index.unwrap_or(menu.submenu_selected)) else {
            return;
        };
        effects.edits.push(DocEdit::Slash {
            block_id: menu.block_id.clone(),
            command: item.command,
            typed: menu.query_in_document,
        });
        self.close_slash(now_ms);
        effects.redraw = true;
    }

    pub(in crate::overlays) fn slash_key_down(
        &mut self,
        keystroke: &ui::Keystroke,
        secondary: bool,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        let key = keystroke.key.as_str();
        let shift = keystroke.modifiers.shift;
        let ctrl_nav = keystroke.modifiers.control && !keystroke.modifiers.alt;
        let nav_down = key == "down" || (ctrl_nav && key == "n");
        let nav_up = key == "up" || (ctrl_nav && key == "p");
        let Some((q, ctx)) = self
            .slash_menu()
            .map(|m| (m.query.clone(), m.context.clone()))
        else {
            return;
        };
        let entries = self.current_slash_entries(&q, ctx);
        let Some(menu) = self.open_slash_mut() else {
            return;
        };
        if menu.submenu_open && menu.query.trim().is_empty() {
            let sub_count = slash_submenu_items(OTHER_HEADINGS_SUBMENU_ID).len();
            effects.handled = true;
            effects.redraw = true;
            match key {
                _ if (nav_down || nav_up || key == "tab") && sub_count > 0 => {
                    let back = nav_up || (key == "tab" && shift);
                    menu.submenu_selected =
                        (menu.submenu_selected + if back { sub_count - 1 } else { 1 }) % sub_count;
                    menu.hover_since_ms = now_ms;
                    effects.slash_preview_timer = true;
                }
                "left" | "escape" => {
                    menu.submenu_open = false;
                    menu.hover_since_ms = now_ms;
                    effects.slash_preview_timer = true;
                }
                "enter" if sub_count > 0 => self.execute_slash_submenu(None, now_ms, effects),
                _ => {
                    effects.handled = false;
                    effects.redraw = false;
                }
            }
            return;
        }
        let count = entries.len();
        effects.handled = true;
        effects.redraw = true;
        match key {
            _ if (nav_down || nav_up || key == "tab") && count > 0 => {
                let back = nav_up || (key == "tab" && shift);
                menu.selected = (menu.selected + if back { count - 1 } else { 1 }) % count;
                menu.submenu_open = false;
                menu.hover_since_ms = now_ms;
                menu.reveal_selected = true;
                effects.slash_preview_timer = true;
            }
            "right"
                if count > 0
                    && menu.query.trim().is_empty()
                    && matches!(entries.get(menu.selected), Some(SlashEntry::Submenu { .. })) =>
            {
                menu.submenu_open = true;
                menu.submenu_selected = 0;
                menu.hover_since_ms = now_ms;
                effects.slash_preview_timer = true;
            }
            _ if count == 0
                && (nav_down
                    || nav_up
                    || matches!(key, "tab" | "enter" | "left" | "right" | "home" | "end")) =>
            {
                self.close_slash(now_ms);
                effects.handled = false;
            }
            "tab" => {}
            "enter" if count > 0 => self.execute_slash(None, now_ms, effects),
            "enter" | "escape" => {
                self.close_slash(now_ms);
            }
            _ if menu.query_in_document => {
                effects.handled = false;
                effects.redraw = false;
            }
            "backspace" => {
                if menu.query.pop().is_none() {
                    self.close_slash(now_ms);
                } else {
                    menu.selected = 0;
                    menu.submenu_open = false;
                    menu.hover_since_ms = now_ms;
                    menu.reveal_selected = true;
                    effects.slash_preview_timer = true;
                }
            }
            _ => match typed_text(keystroke, secondary) {
                Some(text) => {
                    menu.query.push_str(&text);
                    menu.selected = 0;
                    menu.submenu_open = false;
                    menu.hover_since_ms = now_ms;
                    menu.reveal_selected = true;
                    effects.slash_preview_timer = true;
                }
                None => {
                    effects.handled = false;
                    effects.redraw = false;
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_result_slash_menu_closes_and_does_not_swallow_nav_keys() {
        for query_in_document in [false, true] {
            for key in ["up", "down", "tab", "enter", "left", "right", "home", "end"] {
                let mut overlays = Overlays::new();
                overlays.open_slash("b-1".into(), 0, query_in_document, 0.0);
                overlays.open_slash_mut().unwrap().query = "zzzz_no_such_slash_item".into();
                let ks = ui::Keystroke {
                    key: key.into(),
                    ..Default::default()
                };
                let mut effects = OverlayEffects::default();
                overlays.slash_key_down(&ks, false, 10.0, &mut effects);
                assert!(
                    !effects.handled,
                    "query_in_document={query_in_document} key={key}: hidden zero-result menu must not swallow key"
                );
                assert!(
                    overlays.slash_menu().is_none(),
                    "query_in_document={query_in_document} key={key}: zero-result menu must close"
                );
            }
        }
    }
}
