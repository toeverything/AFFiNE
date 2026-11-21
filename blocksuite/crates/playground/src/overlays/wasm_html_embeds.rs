//! Reconciles active HTML code-block previews and HTML external embeds against DOM `#embed-layer`.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::atomic::{AtomicU64, Ordering},
};

use blocksuite_playground_doc::read::{BlockContent, ExternalEmbedKind, PageSnapshot};

use crate::{
    PlaygroundMode,
    block_flow::{CODE_PADDING, CodePreviewKind, EmbedCardState},
};

static NEXT_HTML_EMBED_SCOPE_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub(crate) struct ScopedHtmlEmbedMount {
    pub id: String,
    pub html: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub visible: bool,
}

#[derive(Default)]
struct ScopedHtmlEmbedRegistry {
    scopes: BTreeMap<u64, Vec<ScopedHtmlEmbedMount>>,
    last_reconciled_json: String,
}

impl ScopedHtmlEmbedRegistry {
    fn update_scope(
        &mut self,
        scope_id: u64,
        mounts: Vec<ScopedHtmlEmbedMount>,
    ) -> Option<Vec<ScopedHtmlEmbedMount>> {
        if mounts.is_empty() {
            let removed_non_empty = self
                .scopes
                .remove(&scope_id)
                .is_some_and(|prev| !prev.is_empty());
            if !removed_non_empty {
                return None;
            }
        } else {
            if self.scopes.get(&scope_id) == Some(&mounts) {
                return None;
            }
            self.scopes.insert(scope_id, mounts);
        }
        self.diff_aggregated()
    }

    fn diff_aggregated(&mut self) -> Option<Vec<ScopedHtmlEmbedMount>> {
        let total: usize = self.scopes.values().map(Vec::len).sum();
        let mut aggregated = Vec::with_capacity(total);
        for mounts in self.scopes.values() {
            aggregated.extend(mounts.iter().cloned());
        }
        let next_json = if aggregated.is_empty() {
            "[]".to_string()
        } else {
            serde_json::to_string(&aggregated).unwrap_or_else(|_| "[]".to_string())
        };
        if self.last_reconciled_json == next_json {
            return None;
        }
        self.last_reconciled_json = next_json;
        Some(aggregated)
    }
}

std::thread_local! {
    static SCOPED_HTML_EMBEDS: RefCell<ScopedHtmlEmbedRegistry> =
        RefCell::new(ScopedHtmlEmbedRegistry::default());
}

fn apply_scoped_html_embeds(scope_id: u64, mounts: Vec<ScopedHtmlEmbedMount>) {
    let next = SCOPED_HTML_EMBEDS.with(|slot| slot.borrow_mut().update_scope(scope_id, mounts));
    if let Some(aggregated) = next {
        reconcile_platform_html_embeds(aggregated);
    }
}

fn reconcile_platform_html_embeds(aggregated: Vec<ScopedHtmlEmbedMount>) {
    #[cfg(target_arch = "wasm32")]
    {
        let entries: Vec<crate::wasm_preview::HtmlEmbedMount> = aggregated
            .into_iter()
            .map(|m| crate::wasm_preview::HtmlEmbedMount {
                id: m.id,
                html: m.html,
                x: m.x,
                y: m.y,
                w: m.w,
                h: m.h,
                visible: m.visible,
            })
            .collect();
        crate::wasm_preview::reconcile_html_embeds(&entries);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = aggregated;
}

#[derive(Clone, Copy)]
struct PageBlockBounds<'a> {
    block_id: &'a str,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

#[allow(clippy::too_many_arguments)]
fn collect_page_html_embed_mounts<'a>(
    scope_id: u64,
    mode: PlaygroundMode,
    snapshot: Option<&PageSnapshot>,
    blocks: impl IntoIterator<Item = PageBlockBounds<'a>>,
    code_preview_blocks: &BTreeSet<String>,
    embed_states: &HashMap<String, EmbedCardState>,
    embeds_shielded: bool,
    column_x: f32,
    vp_left: f32,
    vp_top: f32,
    vp_bottom: f32,
    scroll_y: f32,
) -> Vec<ScopedHtmlEmbedMount> {
    if mode != PlaygroundMode::Page
        || (code_preview_blocks.is_empty()
            && !embed_states
                .values()
                .any(|state| *state == EmbedCardState::Active))
    {
        return Vec::new();
    }
    let Some(snap) = snapshot else {
        return Vec::new();
    };

    let mut mounts = Vec::new();
    let mut push_mount = |id: String,
                          html: String,
                          b: PageBlockBounds<'a>,
                          pad_x: f32,
                          pad_y: f32,
                          header_h: f32| {
        let top = (vp_top + b.y + header_h - scroll_y).max(vp_top);
        let bot = (vp_top + b.y + b.height - pad_y - scroll_y).min(vp_bottom);
        let (w, h) = ((b.width - pad_x * 2.0).max(0.0), (bot - top).max(0.0));
        mounts.push(ScopedHtmlEmbedMount {
            id,
            html,
            x: vp_left + column_x + b.x + pad_x,
            y: top,
            w,
            h,
            visible: !embeds_shielded && w > 0.0 && h > 0.0,
        });
    };

    for b in blocks {
        let is_code_preview = code_preview_blocks.contains(b.block_id);
        let is_active_embed = embed_states.get(b.block_id) == Some(&EmbedCardState::Active);
        if !is_code_preview && !is_active_embed {
            continue;
        }
        let Some(node) = snap.block(b.block_id) else {
            continue;
        };
        match &node.content {
            BlockContent::Code { language, text, .. }
                if is_code_preview
                    && CodePreviewKind::from_language(language) == Some(CodePreviewKind::Html) =>
            {
                let (pad_x, pad_y) = CODE_PADDING;
                push_mount(
                    format!("p{scope_id}-code-html-{}", b.block_id),
                    text.clone(),
                    b,
                    pad_x,
                    pad_y,
                    34.0,
                );
            }
            BlockContent::ExternalEmbed {
                kind: ExternalEmbedKind::Html,
                html,
                ..
            } if is_active_embed => {
                push_mount(
                    format!("p{scope_id}-ext-html-{}", b.block_id),
                    html.clone().unwrap_or_default(),
                    b,
                    14.0,
                    14.0,
                    48.0,
                );
            }
            _ => {}
        }
    }
    mounts
}

impl crate::PlaygroundView {
    pub(crate) fn alloc_html_embed_scope_id() -> u64 {
        NEXT_HTML_EMBED_SCOPE_ID.fetch_add(1, Ordering::Relaxed)
    }

    /// Clear all HTML embed mounts owned by this view scope and reconcile `#embed-layer`.
    pub fn clear_wasm_html_embeds(&self) {
        apply_scoped_html_embeds(self.html_embed_scope_id, Vec::new());
    }

    /// Enable or disable an HTML code-block preview on this view.
    pub fn set_html_code_preview_active(
        &mut self,
        block_id: &str,
        active: bool,
        cx: &mut ui::Context<Self>,
    ) {
        let changed = if active {
            self.flow.code_preview_blocks.insert(block_id.to_string())
        } else {
            self.flow.code_preview_blocks.remove(block_id)
        };
        if changed {
            self.env_rev += 1;
            cx.notify();
        }
    }

    /// Hide or restore this view's HTML embed mounts when occluded by a host-shell modal.
    pub fn set_host_embeds_shielded(&mut self, shielded: bool, cx: &mut ui::Context<Self>) {
        if self.host_embeds_shielded == shielded {
            return;
        }
        self.host_embeds_shielded = shielded;
        let (w, h) = self.embedded_bounds.unwrap_or_else(|| {
            (
                self.window_size.0,
                (self.window_size.1 - self.topbar_height()).max(0.0),
            )
        });
        if w > 0.0 && h > 0.0 {
            self.reconcile_wasm_html_embeds(w, h);
        }
        cx.notify();
    }

    /// Return `(mount_id, visible)` pairs currently registered for this view's HTML embed scope.
    pub fn wasm_html_embed_mounts(&self) -> Vec<(String, bool)> {
        SCOPED_HTML_EMBEDS.with(|slot| {
            slot.borrow()
                .scopes
                .get(&self.html_embed_scope_id)
                .map(|mounts| mounts.iter().map(|m| (m.id.clone(), m.visible)).collect())
                .unwrap_or_default()
        })
    }

    /// Reconcile every active HTML code preview and active `ExternalEmbedKind::Html` iframe
    /// for this view scope against `#embed-layer` on every frame.
    pub fn reconcile_wasm_html_embeds(&self, viewport_width: f32, viewport_height: f32) {
        if self.mode != PlaygroundMode::Page
            || (self.flow.code_preview_blocks.is_empty()
                && !self
                    .flow
                    .embed_states
                    .values()
                    .any(|state| *state == EmbedCardState::Active))
        {
            apply_scoped_html_embeds(self.html_embed_scope_id, Vec::new());
            return;
        }
        let Some(layout) = self.flow_layout() else {
            apply_scoped_html_embeds(self.html_embed_scope_id, Vec::new());
            return;
        };
        let geom = self.current_page_geometry(viewport_width);
        let origin = self.canvas_origin();
        let vp_left = f32::from(origin.x);
        let vp_top = f32::from(origin.y);
        let blocks = layout.blocks.iter().map(|b| PageBlockBounds {
            block_id: &b.block_id,
            x: b.x,
            y: b.y,
            width: b.body.width,
            height: b.body.height,
        });
        let mounts = collect_page_html_embed_mounts(
            self.html_embed_scope_id,
            self.mode,
            self.snapshot.as_deref(),
            blocks,
            &self.flow.code_preview_blocks,
            &self.flow.embed_states,
            self.flow.embeds_shielded || self.host_embeds_shielded,
            geom.column_x,
            vp_left,
            vp_top,
            vp_top + viewport_height,
            self.scroll_y,
        );
        apply_scoped_html_embeds(self.html_embed_scope_id, mounts);
    }
}

impl Drop for crate::PlaygroundView {
    fn drop(&mut self) {
        apply_scoped_html_embeds(self.html_embed_scope_id, Vec::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    fn sample_mount(scope_id: u64, block_id: &str, x: f32, html: &str) -> ScopedHtmlEmbedMount {
        ScopedHtmlEmbedMount {
            id: format!("p{scope_id}-code-html-{block_id}"),
            html: html.to_string(),
            x,
            y: 80.0,
            w: 400.0,
            h: 160.0,
            visible: true,
        }
    }

    fn apply_test(
        reg: &mut ScopedHtmlEmbedRegistry,
        calls: &mut usize,
        scope_id: u64,
        mounts: Vec<ScopedHtmlEmbedMount>,
    ) -> Option<Vec<ScopedHtmlEmbedMount>> {
        let res = reg.update_scope(scope_id, mounts);
        if res.is_some() {
            *calls += 1;
        }
        res
    }

    #[test]
    fn scoped_registry_isolates_split_panes_drops_removed_views_and_skips_empty_frames() {
        let mut reg = ScopedHtmlEmbedRegistry::default();
        let mut reconcile_calls = 0usize;

        // Empty frames on Page and Edgeless panes trigger 0 reconciliations.
        assert_eq!(
            apply_test(&mut reg, &mut reconcile_calls, 1, Vec::new()),
            None
        );
        assert_eq!(
            apply_test(&mut reg, &mut reconcile_calls, 2, Vec::new()),
            None
        );
        assert_eq!(reconcile_calls, 0);

        // Page pane 1 mounts one HTML embed; Edgeless pane 2 alternating frames must not clear it.
        let m1 = sample_mount(1, "b1", 40.0, "<p>left</p>");
        let out = apply_test(&mut reg, &mut reconcile_calls, 1, vec![m1.clone()])
            .expect("initial mount reconciles");
        assert_eq!(out, vec![m1.clone()]);
        assert_eq!(reconcile_calls, 1);

        assert_eq!(
            apply_test(&mut reg, &mut reconcile_calls, 2, Vec::new()),
            None
        );
        assert_eq!(
            apply_test(&mut reg, &mut reconcile_calls, 1, vec![m1.clone()]),
            None
        );
        assert_eq!(
            apply_test(&mut reg, &mut reconcile_calls, 2, Vec::new()),
            None
        );
        assert_eq!(reconcile_calls, 1);
        assert_eq!(reg.scopes.get(&1), Some(&vec![m1.clone()]));

        // Two Page panes showing the same block get distinct scoped IDs and stay stable across frames.
        let m2 = sample_mount(2, "b1", 520.0, "<p>left</p>");
        let out = apply_test(&mut reg, &mut reconcile_calls, 2, vec![m2.clone()])
            .expect("second page mount reconciles");
        assert_eq!(out.len(), 2);
        assert_ne!(out[0].id, out[1].id);
        assert_eq!(out, vec![m1.clone(), m2.clone()]);
        assert_eq!(reconcile_calls, 2);
        assert_eq!(
            apply_test(&mut reg, &mut reconcile_calls, 1, vec![m1.clone()]),
            None
        );
        assert_eq!(
            apply_test(&mut reg, &mut reconcile_calls, 2, vec![m2.clone()]),
            None
        );
        assert_eq!(reconcile_calls, 2);

        // Switching pane 1 to Edgeless (empty) or dropping pane 1 keeps pane 2's mount intact.
        let out = apply_test(&mut reg, &mut reconcile_calls, 1, Vec::new())
            .expect("clearing pane 1 reconciles down to pane 2");
        assert_eq!(out, vec![m2.clone()]);
        assert_eq!(reconcile_calls, 3);
        assert_eq!(
            apply_test(&mut reg, &mut reconcile_calls, 1, Vec::new()),
            None
        );
        assert_eq!(reconcile_calls, 3);

        // Re-adding pane 1 then removing pane 2 cleans up pane 2 while preserving pane 1.
        assert_eq!(
            apply_test(&mut reg, &mut reconcile_calls, 1, vec![m1.clone()]),
            Some(vec![m1.clone(), m2])
        );
        let out = apply_test(&mut reg, &mut reconcile_calls, 2, Vec::new())
            .expect("dropping pane 2 removes its mount");
        assert_eq!(out, vec![m1]);
        let out = apply_test(&mut reg, &mut reconcile_calls, 1, Vec::new())
            .expect("dropping final pane clears #embed-layer");
        assert!(out.is_empty());
        assert_eq!(
            apply_test(&mut reg, &mut reconcile_calls, 1, Vec::new()),
            None
        );
    }

    #[test]
    fn collect_page_html_embed_mounts_skips_non_preview_blocks_and_prefixes_scope_id() {
        let mut session = PageDocSession::new("doc:test", 1).unwrap();
        session
            .add_block("page", BlockSpec::Page { title: "T".into() }, None, None, 1)
            .unwrap();
        session
            .add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("page"),
                None,
                2,
            )
            .unwrap();

        let mut block_ids = Vec::with_capacity(1001);
        for i in 0..1000 {
            let id = format!("p-{i}");
            session
                .add_block(
                    &id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Line {i}"),
                    },
                    Some("note"),
                    None,
                    i as u64 + 3,
                )
                .unwrap();
            block_ids.push((id, i as f32 * 24.0, 24.0_f32));
        }
        session
            .add_block(
                "code-1",
                BlockSpec::Code {
                    language: Some("html".into()),
                    text: "<h1>Hi</h1>".into(),
                    caption: String::new(),
                },
                Some("note"),
                None,
                1003,
            )
            .unwrap();
        block_ids.push(("code-1".to_string(), 24_000.0, 200.0));

        let snapshot = session.read_page_snapshot().unwrap();
        let make_bounds = || {
            block_ids.iter().map(|(id, y, h)| PageBlockBounds {
                block_id: id,
                x: 0.0,
                y: *y,
                width: 600.0,
                height: *h,
            })
        };

        // Empty preview/embed sets short-circuit immediately even with 1001 blocks.
        let empty_previews = BTreeSet::new();
        let empty_embeds = HashMap::new();
        assert!(
            collect_page_html_embed_mounts(
                7,
                PlaygroundMode::Page,
                Some(&snapshot),
                make_bounds(),
                &empty_previews,
                &empty_embeds,
                false,
                24.0,
                480.0,
                48.0,
                848.0,
                0.0,
            )
            .is_empty()
        );

        let previews = BTreeSet::from(["code-1".to_string()]);
        let mounts = collect_page_html_embed_mounts(
            7,
            PlaygroundMode::Page,
            Some(&snapshot),
            make_bounds(),
            &previews,
            &empty_embeds,
            false,
            24.0,
            480.0,
            48.0,
            848.0,
            23_980.0,
        );
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].id, "p7-code-html-code-1");
        assert_eq!(mounts[0].html, "<h1>Hi</h1>");
        assert!(mounts[0].visible);

        // Shielded views keep the mount bounds while forcing `visible: false`.
        let shielded = collect_page_html_embed_mounts(
            7,
            PlaygroundMode::Page,
            Some(&snapshot),
            make_bounds(),
            &previews,
            &empty_embeds,
            true,
            24.0,
            480.0,
            48.0,
            848.0,
            23_980.0,
        );
        assert_eq!(shielded.len(), 1);
        assert!(!shielded[0].visible);
    }

    #[test]
    fn view_drop_unregisters_its_html_embed_scope_from_thread_registry() {
        let scope_id = crate::PlaygroundView::alloc_html_embed_scope_id();
        apply_scoped_html_embeds(
            scope_id,
            vec![sample_mount(scope_id, "b1", 10.0, "<b>x</b>")],
        );
        SCOPED_HTML_EMBEDS.with(|slot| {
            assert!(slot.borrow().scopes.contains_key(&scope_id));
        });
        let other = crate::PlaygroundView::alloc_html_embed_scope_id();
        apply_scoped_html_embeds(other, vec![sample_mount(other, "b2", 500.0, "<b>y</b>")]);
        apply_scoped_html_embeds(scope_id, Vec::new());
        SCOPED_HTML_EMBEDS.with(|slot| {
            let reg = slot.borrow();
            assert!(!reg.scopes.contains_key(&scope_id));
            assert!(reg.scopes.contains_key(&other));
        });
        apply_scoped_html_embeds(other, Vec::new());
    }
}
