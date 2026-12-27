//! Document replacement, page width, preview wakeup wiring, and CLI option parsing.

use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

#[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
use {
    crate::theme::Palette,
    blocksuite_editor::i18n::Key,
    ui::{AnyElement, FontWeight, div, prelude::*, px},
};

use crate::{
    PlaygroundView,
    block_flow::{
        PageGeometry, PreviewWakeupSubscription, notify_preview_wakeup,
        page_geometry_with_full_width, subscribe_preview_wakeup,
    },
    overlays::InlineTargetEnd,
};

impl PlaygroundView {
    /// Replace the shown document, e.g. with one prepared by a host or a test.
    pub fn set_document(&mut self, state: crate::DocState, cx: &mut ui::Context<Self>) {
        self.dismiss_host_undo_notice(cx);
        self.clear_embedded_awareness(cx);
        self.dismiss_page_find(None, cx);
        self.finish_inline_targets(InlineTargetEnd::DiscardPreedit, None, Some(cx));
        self.dismiss_all_database_authoring(None, cx);
        self.editor = Default::default();
        self.full_width_pages.clear();
        self.overlays.reset();
        self.reading_anchor = None;
        self.outline_pin = None;
        self.flow = crate::block_flow::BlockFlow::new();
        self.flow.database_state.mobile_readonly = self.database_readonly;
        self.flow.database_state.clock_ms = self.local_calendar_now(cx).0;
        self.layout = None;
        self.images.discard_dirty_tracking();
        self.pending_edgeless_focus = None;
        self.reset_document_interaction();
        self.last_opened_link_url = None;
        self.last_link_popup_caret = None;
        self.database_readonly_toast_shown = false;
        self.database_record_sheet = None;
        self.database_hover = Default::default();
        self.doc_epoch = self.doc_epoch.wrapping_add(1);
        self.bump_page_generation();
        self.state = state;
        self.default_doc_directory = crate::directory::InMemoryDocDirectory::with_namespace(
            format!("doc:{:x}", self.state.awareness.local_client_id()),
        );
        self.doc_panel_tab = None;
        self.doc_panel_scroll_y = 0.0;
        self.preflight_renamed_title = None;
        self.page_dir_sync.clear();
        self.pending_sync_since_sv.clear();
        self.images.clear();
        for (_, page) in self.pdf_previews.drain() {
            self.images.retire_render_image(page.image);
        }
        self.pdf_preview_keys.clear();
        self.failed_pdf_blobs.clear();
        self.pdf_page_indices.clear();
        self.pdf_viewer.clear(&mut self.images);
        self.audio.release_and_clear();
        self.last_opened_embed_doc = None;
        self.nav_history.clear();
        self.page_id = None;
        self.comment_hooks.focused = None;
        self.blob_fetches.clear();
        self.blob_uploads.clear();
        self.scroll_y = 0.0;
        self.refresh_document();
        cx.notify();
    }

    #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
    pub(crate) fn render_nav_back(
        &self,
        palette: &Palette,
        cx: &mut ui::Context<Self>,
    ) -> Option<AnyElement> {
        if self.nav_history.is_empty() {
            return None;
        }
        let hover = palette.hover;
        Some(
            div()
                .id("chrome-nav-back")
                .h(px(28.0))
                .px(px(10.0))
                .rounded(px(6.0))
                .bg(palette.background)
                .border_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .hover(move |style| style.bg(hover))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.navigate_back(Some(window), cx);
                }))
                .snapshot(
                    ui::snap_id!("chrome.nav_back"),
                    Some(ui::snap_id!("chrome.topbar")),
                )
                .snapshot_text(Key::EditorCommonBack.t(self.locale))
                .child(Key::EditorNavBackLabel.t(self.locale))
                .into_any_element(),
        )
    }

    pub fn set_page_full_width(&mut self, page_id: impl Into<String>, full_width: bool) {
        let id = page_id.into();
        let changed = if full_width {
            self.full_width_pages.insert(id)
        } else {
            self.full_width_pages.remove(&id)
        };
        if changed {
            self.env_rev += 1;
        }
    }

    pub fn is_current_page_full_width(&self) -> bool {
        self.page_id
            .as_deref()
            .is_some_and(|id| self.full_width_pages.contains(id))
    }

    pub(crate) fn current_page_geometry(&self, viewport_width: f32) -> PageGeometry {
        page_geometry_with_full_width(viewport_width, self.is_current_page_full_width())
    }
}

#[allow(dead_code)]
pub(crate) const WAKEUP_PDF: u8 = 1 << 0;
#[allow(dead_code)]
pub(crate) const WAKEUP_DIAGRAM_OR_MATH: u8 = 1 << 1;
const WAKEUP_ALL: u8 = WAKEUP_PDF | WAKEUP_DIAGRAM_OR_MATH;

std::thread_local! {
    static CURRENT_WAKEUP_KIND: Cell<u8> = const { Cell::new(0) };
}

#[allow(dead_code)]
pub(crate) fn notify_preview_wakeup_kind(kind: u8) {
    let prev = CURRENT_WAKEUP_KIND.with(|slot| slot.replace(kind));
    notify_preview_wakeup();
    CURRENT_WAKEUP_KIND.with(|slot| slot.set(prev));
}

fn subscribe_typed_wakeup(
    pending: Arc<AtomicU8>,
    tx: async_channel::Sender<()>,
) -> PreviewWakeupSubscription {
    subscribe_preview_wakeup(Arc::new(move || {
        let kind = CURRENT_WAKEUP_KIND.with(|s| if s.get() == 0 { WAKEUP_ALL } else { s.get() });
        pending.fetch_or(kind, Ordering::Release);
        let _ = tx.try_send(());
    }))
}

pub(crate) fn install_preview_wakeup(
    tasks: &mut Vec<ui::Task<()>>,
    audio_scope_id: u64,
    cx: &mut ui::Context<PlaygroundView>,
) {
    let (audio_tx, audio_rx) = async_channel::bounded::<()>(1);
    let audio_sub = crate::block_flow::subscribe_audio_wakeup(
        audio_scope_id,
        Arc::new(move || {
            let _ = audio_tx.try_send(());
        }),
    );
    tasks.push(cx.spawn(async move |this, cx| {
        let _keep_alive = audio_sub;
        while audio_rx.recv().await.is_ok() {
            if this
                .update(cx, |view, cx| view.on_audio_wakeup(cx))
                .is_err()
            {
                break;
            }
        }
    }));
    #[cfg(not(target_arch = "wasm32"))]
    crate::block_flow::ensure_native_preview_providers_installed();
    #[cfg(target_arch = "wasm32")]
    crate::wasm_preview::install_audio_playback_host();
    #[cfg(target_arch = "wasm32")]
    if !crate::wasm_preview::install_worker_previews() {
        return;
    }
    let (wakeup_tx, wakeup_rx) = async_channel::bounded::<()>(1);
    let pending = Arc::new(AtomicU8::new(0));
    let wakeup_sub = subscribe_typed_wakeup(Arc::clone(&pending), wakeup_tx);
    tasks.push(cx.spawn(async move |this, cx| {
        let _keep_alive = wakeup_sub;
        while wakeup_rx.recv().await.is_ok() {
            let kinds = pending.swap(0, Ordering::AcqRel);
            if kinds == 0 {
                continue;
            }
            if this
                .update(cx, |view, cx| {
                    if kinds & WAKEUP_PDF != 0 {
                        let attachments = view.active_pdf_attachments();
                        view.refresh_pdf_previews(&attachments);
                        view.refresh_pdf_viewer_pages();
                    }
                    cx.notify();
                })
                .is_err()
            {
                break;
            }
        }
    }));
}

#[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
impl crate::PlaygroundOptions {
    /// Parse command-line flags: `--theme light|dark`, `--mode page|edgeless`,
    /// `--edgeless-readonly`, `--room <room>` and `--relay <ws_url>` (a relay without a room is an error).
    pub fn from_args(args: impl IntoIterator<Item = String>) -> anyhow::Result<Self> {
        let mut options = Self::default();
        let mut room = None;
        let mut relay = None;
        let mut args = args.into_iter();
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("{flag} requires a value"))
            };
            match flag.as_str() {
                "--theme" => {
                    let value = value()?;
                    options.theme = crate::PlaygroundTheme::parse(&value)
                        .ok_or_else(|| anyhow::anyhow!("unknown theme {value:?} (light|dark)"))?;
                }
                "--mode" => {
                    let value = value()?;
                    options.mode = crate::PlaygroundMode::parse(&value)
                        .ok_or_else(|| anyhow::anyhow!("unknown mode {value:?} (page|edgeless)"))?;
                }
                "--edgeless-readonly" => options.edgeless_readonly = true,
                "--page-readonly" => options.page_readonly = true,
                "--database-readonly" => options.database_readonly = true,
                "--form-factor" => {
                    let value = value()?;
                    options.form_factor = match value.as_str() {
                        "desktop" => crate::FormFactor::Desktop,
                        "tablet" => crate::FormFactor::Tablet,
                        "phone" => crate::FormFactor::Phone,
                        _ => anyhow::bail!("unknown form factor {value:?} (desktop|tablet|phone)"),
                    };
                }
                "--room" => room = Some(value()?),
                "--relay" => relay = Some(value()?),
                other => anyhow::bail!("unknown flag: {other}"),
            }
        }
        if let Some(room) = room {
            let config = crate::room_client::RoomConfig::new(&room, relay.as_deref());
            #[cfg(not(target_family = "wasm"))]
            config.validate_native()?;
            options.room = Some(config);
        } else if relay.is_some() {
            anyhow::bail!("--relay requires --room <room>");
        }
        Ok(options)
    }
}

impl crate::PageDirectorySyncCache {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.sync_gen = 0;
        self.last_mode = None;
        self.dirty = false;
    }

    pub(crate) fn finish_sync(&mut self, next_gen: u64, mode: crate::PlaygroundMode) {
        self.last_mode = Some(mode);
        self.dirty = false;
        self.entries.retain(|_, e| e.sync_gen == next_gen);
    }

    pub(crate) fn upsert(
        &mut self,
        id: &str,
        page_rev: Option<u64>,
        title: &str,
        updated_at_ms: i64,
        has_snapshot: bool,
        sync_gen: u64,
    ) {
        if let Some(entry) = self.entries.get_mut(id) {
            entry.page_rev = page_rev;
            entry.title.clear();
            entry.title.push_str(title);
            entry.updated_at_ms = updated_at_ms;
            entry.has_snapshot = has_snapshot;
            entry.sync_gen = sync_gen;
        } else {
            self.entries.insert(
                id.to_owned(),
                crate::CachedPageSync {
                    page_rev,
                    title: title.to_owned(),
                    updated_at_ms,
                    has_snapshot,
                    sync_gen,
                },
            );
        }
    }

    pub(crate) fn titles_unchanged(
        &mut self,
        pages: &[blocksuite_playground_doc::session::PageMeta],
        page_titles: &std::collections::BTreeMap<String, String>,
    ) -> bool {
        if pages.len() != page_titles.len() || self.entries.is_empty() {
            return pages.is_empty() && page_titles.is_empty();
        }
        self.sync_gen += 1;
        let check_gen = self.sync_gen;
        let mut unique_same = 0usize;
        for page in pages {
            let Some(entry) = self.entries.get_mut(&page.id) else {
                break;
            };
            if entry.sync_gen == check_gen
                || page_titles.get(&page.id).map(String::as_str) != Some(page.title.as_str())
            {
                break;
            }
            entry.sync_gen = check_gen;
            unique_same += 1;
        }
        unique_same == page_titles.len() && pages.len() == unique_same
    }

    pub(crate) fn prepare_sync(
        &mut self,
        pages: &[blocksuite_playground_doc::session::PageMeta],
        mode: crate::PlaygroundMode,
    ) -> (u64, bool, bool) {
        self.sync_gen += 1;
        let next_gen = self.sync_gen;
        let was_dirty = self.dirty;
        let mut needs_upsert = was_dirty || self.last_mode != Some(mode);
        let mut unique_seen = 0usize;
        for page in pages {
            let updated_ms = page
                .updated_date
                .filter(|&d| d > 0)
                .unwrap_or(page.create_date);
            if let Some(entry) = self.entries.get_mut(&page.id) {
                if entry.sync_gen != next_gen {
                    entry.sync_gen = next_gen;
                    unique_seen += 1;
                } else {
                    needs_upsert = true;
                }
                if entry.title != page.title || entry.updated_at_ms != updated_ms {
                    needs_upsert = true;
                }
            } else {
                needs_upsert = true;
            }
        }
        if unique_seen != self.entries.len() {
            needs_upsert = true;
        }
        (next_gen, was_dirty, needs_upsert)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::AtomicU8, atomic::Ordering};

    #[test]
    fn preview_wakeup_routes_diagram_math_without_pdf_refresh_and_coalesces_bits() {
        let (tx1, rx1) = async_channel::bounded(1);
        let (tx2, rx2) = async_channel::bounded(1);
        let p1 = Arc::new(AtomicU8::new(0));
        let p2 = Arc::new(AtomicU8::new(0));
        let _s1 = subscribe_typed_wakeup(Arc::clone(&p1), tx1);
        let _s2 = subscribe_typed_wakeup(Arc::clone(&p2), tx2);

        notify_preview_wakeup_kind(WAKEUP_DIAGRAM_OR_MATH);
        assert!(rx1.try_recv().is_ok());
        assert!(rx2.try_recv().is_ok());
        assert_eq!(p1.swap(0, Ordering::AcqRel), WAKEUP_DIAGRAM_OR_MATH);
        assert_eq!(p2.swap(0, Ordering::AcqRel), WAKEUP_DIAGRAM_OR_MATH);

        // Coalescing diagram/math followed by PDF preserves PDF bit on all panes.
        notify_preview_wakeup_kind(WAKEUP_DIAGRAM_OR_MATH);
        notify_preview_wakeup_kind(WAKEUP_PDF);
        assert!(rx1.try_recv().is_ok());
        assert!(rx2.try_recv().is_ok());
        assert_eq!(p1.swap(0, Ordering::AcqRel), WAKEUP_ALL);
        assert_eq!(p2.swap(0, Ordering::AcqRel), WAKEUP_ALL);

        // Raw notify_preview_wakeup() (native/legacy callers) wakes with all bits.
        crate::block_flow::notify_preview_wakeup();
        assert!(rx1.try_recv().is_ok());
        assert_eq!(p1.swap(0, Ordering::AcqRel), WAKEUP_ALL);
    }
}
