//! Interactive Page-layer controls for `affine:embed-*` external embed cards
//! (real block selection + external URL open).

use blocksuite_playground_doc::read::{BlockContent, ExternalEmbedKind};
use ui::{AnyElement, ClickEvent, Context, MouseButton, SharedString, prelude::*};

use crate::block_flow::{FlowBlock, FlowRect, PAGE_SURFACE_ID, PageViewport};

use super::{OverlayEvent, OverlayHost, OverlayScene, Overlays, emit, place};

impl Overlays {
    pub(super) fn push_external_embed_controls<V: OverlayHost>(
        &self,
        block: &FlowBlock,
        rect: FlowRect,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        let embed_meta = scene
            .snapshot
            .block(&block.block_id)
            .and_then(|n| match &n.content {
                BlockContent::ExternalEmbed { kind, url, .. } => Some((*kind, url.as_str())),
                _ => None,
            });
        let has_open_action = embed_meta.is_some_and(|(kind, url)| {
            if kind == ExternalEmbedKind::Html {
                cfg!(target_arch = "wasm32")
            } else {
                let u = url.trim();
                u.starts_with("https://") || u.starts_with("http://")
            }
        });
        let select_ev = OverlayEvent::ExternalEmbedInteract {
            block_id: block.block_id.clone(),
            activate: false,
        };
        let activate_ev = OverlayEvent::ExternalEmbedInteract {
            block_id: block.block_id.clone(),
            activate: true,
        };
        let mut shield = place(viewport.to_local(&rect))
            .id(SharedString::from(format!(
                "embed-shield-{}",
                block.block_id
            )))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit(cx, move |ev: &ClickEvent| {
                if ev.click_count() >= 2 && has_open_action {
                    activate_ev.clone()
                } else {
                    select_ev.clone()
                }
            }));
        if viewport.fully_visible(&rect) {
            shield = shield.snapshot(
                ui::snap_id!("{}.embed_shield", block.snapshot_id()),
                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
            );
        }
        elements.push(shield.into_any_element());

        if has_open_action {
            let touch = scene.form_factor != crate::block_flow::FormFactor::Desktop;
            let pill_w = 64.0;
            let pill_h = if touch { 32.0 } else { 24.0 };
            let pill_rect = FlowRect::new(
                (rect.right() - 14.0 - pill_w).max(rect.x + 14.0),
                rect.y + 13.0,
                pill_w,
                pill_h,
            );
            let act_ev = OverlayEvent::ExternalEmbedInteract {
                block_id: block.block_id.clone(),
                activate: true,
            };
            let mut act_btn = place(viewport.to_local(&pill_rect))
                .id(SharedString::from(format!(
                    "embed-activate-{}",
                    block.block_id
                )))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| act_ev.clone()));
            if viewport.fully_visible(&pill_rect) {
                act_btn = act_btn.snapshot(
                    ui::snap_id!("{}.embed_activate", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                );
            }
            elements.push(act_btn.into_any_element());
        }
    }
}
