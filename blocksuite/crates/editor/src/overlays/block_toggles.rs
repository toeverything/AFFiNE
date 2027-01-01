use blocksuite_playground_doc::read::BlockContent;
use y_octo::Any;

use super::*;

impl Overlays {
    /// Flip a to-do box, pulsing it when it becomes checked.
    pub(super) fn toggle_checked(
        &mut self,
        block_id: String,
        scene: Option<&OverlayScene<'_>>,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        if let Some(scene) = scene
            && !scene.page_readonly
            && let Some(BlockContent::List { checked, .. }) =
                scene.snapshot.block(&block_id).map(|node| &node.content)
        {
            if !*checked {
                self.todo_pulses.insert(
                    block_id.clone(),
                    Motion::new(0.0, 1.0, MotionCurve::Linear, now_ms, TODO_PULSE_MS),
                );
            } else {
                self.todo_pulses.remove(&block_id);
            }
            effects.edits.push(DocEdit::SetProp {
                block_id,
                key: "prop:checked",
                value: if *checked { Any::False } else { Any::True },
            });
            effects.redraw = true;
        }
    }

    /// Turn the chevron of `block_id` from open to collapsed, for a fold that only the local
    /// view state held open.
    pub fn collapse_chevron_motion(&mut self, block_id: String, now_ms: f64) {
        self.chevrons
            .insert(block_id, EaseOut::new(1.0, 0.0, now_ms));
    }

    /// Collapse or expand a heading, toggle, or local Paragraph/Quote disclosure.
    pub(super) fn toggle_collapsed(
        &mut self,
        block_id: String,
        scene: Option<&OverlayScene<'_>>,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        let Some(scene) = scene else {
            return;
        };
        let Some(node) = scene.snapshot.block(&block_id) else {
            return;
        };
        let is_local_paragraph = matches!(
            node.content,
            BlockContent::Paragraph {
                kind: blocksuite_playground_doc::schema::ParagraphType::Text
                    | blocksuite_playground_doc::schema::ParagraphType::Quote,
                ..
            }
        );
        if is_local_paragraph {
            // Non-heading Paragraph/Quote collapse is stored strictly in local view state
            // (zero CRDT `prop:collapsed` writeback) to prevent Web collaborative ping-pong.
            if node.children.is_empty() {
                return;
            }
            let collapsed = scene.local_collapsed.contains(&block_id);
            let rest = |c: bool| if c { 0.0 } else { 1.0 };
            let from = self
                .chevrons
                .get(&block_id)
                .map_or(rest(collapsed), |motion| motion.value_at(now_ms));
            self.chevrons.insert(
                block_id.clone(),
                EaseOut::new(from, rest(!collapsed), now_ms),
            );
            effects.toggle_local_collapse = Some(block_id);
            effects.redraw = true;
            return;
        }
        // A toggle without children shows no state to turn between.
        let (collapsed, animated) = match &node.content {
            BlockContent::List { collapsed, .. } => (*collapsed, !node.children.is_empty()),
            BlockContent::Paragraph { collapsed, .. } => (*collapsed, true),
            _ => return,
        };
        if animated {
            let rest = |collapsed: bool| if collapsed { 0.0 } else { 1.0 };
            let from = self
                .chevrons
                .get(&block_id)
                .map_or(rest(collapsed), |motion| motion.value_at(now_ms));
            self.chevrons.insert(
                block_id.clone(),
                EaseOut::new(from, rest(!collapsed), now_ms),
            );
        }
        effects.edits.push(DocEdit::SetProp {
            block_id,
            key: "prop:collapsed",
            value: if collapsed { Any::False } else { Any::True },
        });
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ListType},
        session::PageDocSession,
    };

    use super::*;

    #[test]
    fn readonly_blocks_todo_toggle_and_equation_editor() {
        let mut page = PageDocSession::new("ro-doc", 1).expect("page");
        page.add_block(
            "root",
            BlockSpec::Page { title: "RO".into() },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "todo-1",
            BlockSpec::List {
                list_type: ListType::Todo,
                text: "Task".into(),
                checked: false,
                order: None,
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "latex-1",
            BlockSpec::Latex {
                latex: "E=mc^2".into(),
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();
        let snap = page.read_page_snapshot().unwrap();
        let layout = std::rc::Rc::new(crate::block_flow::FlowLayout {
            blocks: Vec::new(),
            width: 800.0,
            height: 600.0,
            direction: ui::Direction::Ltr,
            stats: Default::default(),
            lookup: Default::default(),
        });
        let collapsed = std::collections::BTreeSet::new();
        let make_scene = |page_readonly: bool| OverlayScene {
            snapshot: &snap,
            surface_ref_owner: None,
            layout: &layout,
            geometry: crate::block_flow::page_geometry(800.0),
            window: (800.0, 600.0),
            pane_origin: ui::Point::default(),
            bottom_inset: 0.0,
            bottom_toolbar_inset: 0.0,
            scroll_y: 0.0,
            direction: ui::Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: crate::block_flow::FormFactor::Desktop,
            default_code_line_numbers: None,
            is_touch: false,
            focused_code_block: None,
            selected_code_block: None,
            selected_image_block: None,
            can_download_blobs: false,
            can_reload_attachment: false,
            selected_attachment_block: None,
            audio_ui: None,
            selected_bookmark_block: None,
            selected_embed_block: None,
            selected_callout_block: None,
            selected_latex_block: None,
            selection: None,
            selection_inside_callout: false,
            screen_transform: None,
            suppress_floating_format_buttons: false,
            page_readonly,
            local_collapsed: &collapsed,
            topbar_height: 0.0,
        };
        let ro_scene = make_scene(true);

        let mut overlays = Overlays::new();
        let effects = overlays.handle(
            OverlayEvent::ToggleChecked("todo-1".into()),
            Some(&ro_scene),
            100.0,
        );
        assert!(effects.edits.is_empty(), "readonly todo must emit no edits");
        assert!(!effects.redraw, "readonly todo must not trigger redraw");
        assert!(
            overlays.todo_pulses.is_empty(),
            "readonly todo must not start check pulse animation"
        );

        let eq_effects = overlays.handle(
            OverlayEvent::OpenEquationEditor {
                target: EquationTarget::Block {
                    block_id: "latex-1".into(),
                },
                initial: "E=mc^2".into(),
            },
            Some(&ro_scene),
            110.0,
        );
        assert!(
            overlays.equation_editor().is_none(),
            "readonly page must block OpenEquationEditor"
        );
        assert!(!eq_effects.redraw);

        // Writable scene still toggles todo and opens equation editor normally.
        let rw_scene = make_scene(false);
        let rw_todo = overlays.handle(
            OverlayEvent::ToggleChecked("todo-1".into()),
            Some(&rw_scene),
            120.0,
        );
        assert_eq!(rw_todo.edits.len(), 1);
        assert!(overlays.todo_pulses.contains_key("todo-1"));
        let _ = overlays.handle(
            OverlayEvent::OpenEquationEditor {
                target: EquationTarget::Block {
                    block_id: "latex-1".into(),
                },
                initial: "E=mc^2".into(),
            },
            Some(&rw_scene),
            130.0,
        );
        assert!(overlays.equation_editor().is_some());
    }
}
