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
