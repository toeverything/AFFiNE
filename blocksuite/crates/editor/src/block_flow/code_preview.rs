//! Code-block live preview provider (`mermaid`, `typst`, `html`) and zero-writeback
//! source/preview mode switching for `affine:code` blocks.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, OnceLock, RwLock, Weak},
};

use ui::RenderImage;

use crate::{
    highlight::{LanguageId, resolve_language},
    i18n::{self, Key, Locale},
    theme::PlaygroundTheme,
};

use super::{
    BlockBody, CARD_BLOCK_MARGIN, CODE_RADIUS, FlowKind, FlowPass, FlowRect, InlineAlign,
    InlineStyle, Prim, preview::bump_preview_revision,
};

/// Code-block languages that support live visual preview switching when backed by a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CodePreviewKind {
    Mermaid,
    Typst,
    Html,
}

impl CodePreviewKind {
    pub fn from_language(language: &str) -> Option<Self> {
        match resolve_language(language) {
            LanguageId::Mermaid => Some(Self::Mermaid),
            LanguageId::Typst => Some(Self::Typst),
            LanguageId::Html => Some(Self::Html),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mermaid => "Mermaid",
            Self::Typst => "Typst",
            Self::Html => "HTML",
        }
    }
}

/// Rasterized bitmap output for a `mermaid` or `typst` code block preview.
#[derive(Clone)]
pub struct CodePreviewSlot {
    pub image: Arc<RenderImage>,
    pub width_pt: f32,
    pub height_pt: f32,
}

/// Three-state outcome of rendering a code block preview.
#[derive(Clone)]
pub enum CodePreviewResult {
    Ready(CodePreviewSlot),
    Pending,
    Error(String),
}

/// Narrow host port supplying rasterized `mermaid` / `typst` code block previews
/// (backed by Dedicated Web Workers on `wasm32`, or `blocksuite-preview` on native hosts).
pub trait CodePreviewProvider: Send + Sync {
    /// Returns `true` when this provider genuinely renders `kind`.
    fn supports(&self, kind: CodePreviewKind) -> bool;

    fn render_code_preview(
        &self,
        kind: CodePreviewKind,
        source: &str,
        theme: PlaygroundTheme,
        dpr: f32,
    ) -> CodePreviewResult;
}

fn code_preview_provider_slot() -> &'static RwLock<Option<Arc<dyn CodePreviewProvider>>> {
    static SLOT: OnceLock<RwLock<Option<Arc<dyn CodePreviewProvider>>>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(None))
}

/// Whether a [`CodePreviewProvider`] is currently registered.
pub fn has_code_preview_provider() -> bool {
    code_preview_provider_slot()
        .read()
        .ok()
        .is_some_and(|g| g.is_some())
}

/// Whether a custom or default [`super::PdfPageProvider`] is currently registered.
pub fn has_pdf_page_provider() -> bool {
    super::pdf_preview::pdf_provider_slot()
        .read()
        .ok()
        .is_some_and(|g| g.is_some())
}

/// Whether a custom or default [`super::MathPreviewProvider`] is currently registered.
pub fn has_math_preview_provider() -> bool {
    super::preview::math_provider_slot()
        .read()
        .ok()
        .is_some_and(|g| g.is_some())
}

/// Guard keeping a preview-wakeup listener alive until the owning view drops.
#[must_use]
pub struct PreviewWakeupSubscription(#[allow(dead_code)] Arc<dyn Fn() + Send + Sync>);

fn preview_wakeup_listeners() -> &'static Mutex<Vec<Weak<dyn Fn() + Send + Sync>>> {
    static SLOT: OnceLock<Mutex<Vec<Weak<dyn Fn() + Send + Sync>>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(Vec::new()))
}

/// Subscribe a wakeup callback invoked whenever an async background preview transitions
/// from `Pending` to `Ready`/`Error`, so every live view requests a fresh frame automatically.
pub fn subscribe_preview_wakeup(cb: Arc<dyn Fn() + Send + Sync>) -> PreviewWakeupSubscription {
    let mut list = preview_wakeup_listeners()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    list.retain(|w| w.strong_count() > 0);
    list.push(Arc::downgrade(&cb));
    PreviewWakeupSubscription(cb)
}

/// Notify all live wakeup subscribers outside the lock after bumping the preview revision.
pub fn notify_preview_wakeup() {
    let active: Vec<Arc<dyn Fn() + Send + Sync>> = {
        let mut list = preview_wakeup_listeners()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut out = Vec::with_capacity(list.len());
        list.retain(|w| match w.upgrade() {
            Some(cb) => {
                out.push(cb);
                true
            }
            None => false,
        });
        out
    };
    for cb in active {
        cb();
    }
}

/// Register a host/worker [`CodePreviewProvider`] for `mermaid` and `typst` code blocks.
pub fn register_code_preview_provider(provider: Option<Arc<dyn CodePreviewProvider>>) {
    if let Ok(mut guard) = code_preview_provider_slot().write() {
        *guard = provider;
    }
    bump_preview_revision();
}

/// Returns `true` only when `kind` has a real renderer available in the current runtime.
pub fn code_preview_supported(kind: CodePreviewKind) -> bool {
    match kind {
        CodePreviewKind::Html => cfg!(target_arch = "wasm32"),
        CodePreviewKind::Mermaid | CodePreviewKind::Typst => code_preview_provider_slot()
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|p| p.supports(kind)))
            .unwrap_or(false),
    }
}

/// Most `(kind, source)` revision stamps kept at once, across all kinds.
const CODE_PREVIEW_REVISION_CAPACITY: usize = 1024;

/// Revision stamps per `(kind, source)`: one table per kind, so a lookup borrows the source
/// text, and one first-in first-out order across the kinds that bounds them together. A
/// table and the order share the text of a source.
#[derive(Default)]
struct CodePreviewRevisions {
    by_kind: [HashMap<Arc<str>, u64>; 3],
    order: VecDeque<(CodePreviewKind, Arc<str>)>,
}

impl CodePreviewRevisions {
    /// Index of the table of `kind`. A new kind does not compile until it has a table here.
    fn slot(kind: CodePreviewKind) -> usize {
        match kind {
            CodePreviewKind::Mermaid => 0,
            CodePreviewKind::Typst => 1,
            CodePreviewKind::Html => 2,
        }
    }

    fn get(&self, kind: CodePreviewKind, source: &str) -> u64 {
        self.by_kind[Self::slot(kind)]
            .get(source)
            .copied()
            .unwrap_or(0)
    }

    /// Advance the stamp of `(kind, source)`. A new source evicts the oldest stamps down to
    /// the capacity. A source that is already tracked keeps its place in the order.
    fn bump(&mut self, kind: CodePreviewKind, source: &str) {
        if let Some(revision) = self.by_kind[Self::slot(kind)].get_mut(source) {
            *revision = revision.wrapping_add(1);
            return;
        }
        while self.order.len() >= CODE_PREVIEW_REVISION_CAPACITY {
            let Some((oldest_kind, oldest)) = self.order.pop_front() else {
                break;
            };
            self.by_kind[Self::slot(oldest_kind)].remove(&oldest);
        }
        let key: Arc<str> = Arc::from(source);
        self.order.push_back((kind, key.clone()));
        self.by_kind[Self::slot(kind)].insert(key, 1);
    }
}

fn code_preview_revisions() -> &'static RwLock<CodePreviewRevisions> {
    static REVS: OnceLock<RwLock<CodePreviewRevisions>> = OnceLock::new();
    REVS.get_or_init(RwLock::default)
}

/// Per-source revision stamp (`0` before any async worker delivery) so resolving one background
/// `mermaid` or `typst` diagram invalidates only blocks displaying that `(kind, source)`.
pub fn code_preview_revision(kind: CodePreviewKind, source: &str) -> u64 {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return 0;
    }
    code_preview_revisions()
        .read()
        .map_or(0, |revisions| revisions.get(kind, trimmed))
}

/// Bumps the per-source revision stamp for `(kind, source)` and increments [`bump_preview_revision`].
pub fn bump_code_preview_revision(kind: CodePreviewKind, source: &str) -> u64 {
    let trimmed = source.trim();
    if !trimmed.is_empty()
        && let Ok(mut revisions) = code_preview_revisions().write()
    {
        revisions.bump(kind, trimmed);
    }
    bump_preview_revision()
}

/// Query the registered [`CodePreviewProvider`] for a `mermaid` or `typst` preview.
pub fn query_code_preview_provider(
    kind: CodePreviewKind,
    source: &str,
    theme: PlaygroundTheme,
    dpr: f32,
    locale: Locale,
) -> Option<CodePreviewResult> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        let message = Key::EditorCodePreviewEmptyDiagram.t(locale).to_string();
        return Some(CodePreviewResult::Error(message));
    }
    let norm_dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr.clamp(1.0, 4.0)
    } else {
        2.0
    };
    let guard = code_preview_provider_slot().read().ok()?;
    let provider = guard.as_ref()?;
    if !provider.supports(kind) {
        return None;
    }
    Some(provider.render_code_preview(kind, trimmed, theme, norm_dpr))
}

impl<'a> FlowPass<'a> {
    /// Build a live visual preview body for a `mermaid`, `typst`, or `html` code block
    /// without mutating CRDT state (`0 writeback`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn code_preview_body(
        &mut self,
        block_id: &str,
        kind: CodePreviewKind,
        _language: &str,
        text: &str,
        caption: &str,
        width: f32,
    ) -> BlockBody {
        use crate::theme::{FONT_SANS, TYPOGRAPHY};

        let (pad_y, raw_pad_x) = super::code_padding_for_form_factor(self.input.form_factor);
        let pad_x = if kind == CodePreviewKind::Mermaid && width < 440.0 {
            8.0
        } else {
            raw_pad_x
        };
        let header_h = if self.input.form_factor == super::FormFactor::Desktop {
            34.0
        } else {
            pad_y
        };
        let inner_w = (width - pad_x * 2.0).max(40.0);

        let mut prims = vec![Prim::Quad {
            rect: FlowRect::new(0.0, 0.0, width, 120.0),
            fill: Some(self.palette.code_background),
            border: Some(self.palette.border),
            radius: CODE_RADIUS,
            dashed: false,
        }];

        let content_h = if kind == CodePreviewKind::Html {
            // Only `wasm32` enables HTML code preview (backed by a real `#embed-layer`
            // sandboxed iframe with `sandbox="allow-scripts"` and no `allow-same-origin`).
            let box_h = 160.0;
            prims.push(Prim::Quad {
                rect: FlowRect::new(pad_x, header_h, inner_w, box_h),
                fill: Some(self.palette.background),
                border: Some(self.palette.border),
                radius: 6.0,
                dashed: false,
            });
            box_h
        } else {
            let dpr = self.window.scale_factor();
            let locale = self.input.locale;
            match query_code_preview_provider(kind, text, self.input.theme, dpr, locale) {
                Some(CodePreviewResult::Ready(slot)) => {
                    let scale = if slot.width_pt > inner_w {
                        inner_w / slot.width_pt.max(1.0)
                    } else {
                        1.0
                    };
                    let img_w = (slot.width_pt * scale).round().max(1.0);
                    let img_h = (slot.height_pt * scale).round().max(1.0);
                    let img_x = ((width - img_w) * 0.5).floor().max(pad_x);
                    prims.push(Prim::Image {
                        rect: FlowRect::new(img_x, header_h, img_w, img_h),
                        image: slot.image,
                        clip: None,
                    });
                    img_h
                }
                Some(CodePreviewResult::Pending) => {
                    let style = InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_xs_px,
                        400.0,
                        self.palette.text_secondary,
                    );
                    prims.push(Prim::Text {
                        x: pad_x,
                        y: header_h + 12.0,
                        layout: self.plain_inline(
                            &i18n::editor_code_preview_rendering(locale, &kind.label()),
                            style,
                            inner_w,
                            20.0,
                            InlineAlign::Center,
                        ),
                        clip: None,
                    });
                    48.0
                }
                Some(CodePreviewResult::Error(msg)) => {
                    let style = InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_xs_px,
                        500.0,
                        ui::rgb(0xeb4335).into(),
                    );
                    let err_text = i18n::editor_code_preview_error(locale, &kind.label(), &msg);
                    let layout =
                        self.plain_inline(&err_text, style, inner_w, 18.0, InlineAlign::Left);
                    let err_h = layout.height().clamp(20.0, 120.0);
                    prims.push(Prim::Text {
                        x: pad_x,
                        y: header_h + 10.0,
                        layout,
                        clip: Some(FlowRect::new(pad_x, header_h + 8.0, inner_w, err_h + 4.0)),
                    });
                    (err_h + 22.0).max(48.0)
                }
                None => {
                    let style = InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_xs_px,
                        400.0,
                        self.palette.text_secondary,
                    );
                    prims.push(Prim::Text {
                        x: pad_x,
                        y: header_h + 12.0,
                        layout: self.plain_inline(
                            &i18n::editor_code_preview_unavailable(locale, &kind.label()),
                            style,
                            inner_w,
                            20.0,
                            InlineAlign::Center,
                        ),
                        clip: None,
                    });
                    48.0
                }
            }
        };

        let height = header_h + content_h + pad_y;
        if let Some(Prim::Quad { rect, .. }) = prims.first_mut() {
            rect.h = height;
        }
        let mut body = BlockBody {
            kind: FlowKind::Code,
            deleted_embed_card: false,
            width,
            height,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: ui::SharedString::from(text),
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        };
        self.push_caption(block_id, &mut body, caption);
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The previous single-table store: `String` keys and one order of `(kind, source)`.
    #[derive(Default)]
    struct ReferenceRevisions {
        map: HashMap<(CodePreviewKind, String), u64>,
        order: VecDeque<(CodePreviewKind, String)>,
    }

    impl ReferenceRevisions {
        fn get(&self, kind: CodePreviewKind, source: &str) -> u64 {
            self.map
                .get(&(kind, source.to_string()))
                .copied()
                .unwrap_or(0)
        }

        fn bump(&mut self, kind: CodePreviewKind, source: &str) {
            let key = (kind, source.to_string());
            let next = self.map.get(&key).copied().unwrap_or(0).wrapping_add(1);
            if !self.map.contains_key(&key) {
                while self.map.len() >= CODE_PREVIEW_REVISION_CAPACITY {
                    let Some(oldest) = self.order.pop_front() else {
                        break;
                    };
                    self.map.remove(&oldest);
                }
                self.order.push_back(key.clone());
            }
            self.map.insert(key, next);
        }
    }

    #[test]
    fn code_preview_revisions_match_the_single_table_store_and_share_source_text() {
        const KINDS: [CodePreviewKind; 3] = [
            CodePreviewKind::Mermaid,
            CodePreviewKind::Typst,
            CodePreviewKind::Html,
        ];
        let mut revisions = CodePreviewRevisions::default();
        let mut reference = ReferenceRevisions::default();
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        // Three passes over more sources than the capacity holds, with repeats of tracked
        // sources in between, so eviction, re-insertion and in-place updates all occur.
        for step in 0..3 * (CODE_PREVIEW_REVISION_CAPACITY + 300) {
            let kind = KINDS[next() % 3];
            let source = if next() % 4 == 0 {
                format!("source {}", next() % 64)
            } else {
                format!("source {}", step % (CODE_PREVIEW_REVISION_CAPACITY + 300))
            };
            revisions.bump(kind, &source);
            reference.bump(kind, &source);
            let tracked: usize = revisions.by_kind.iter().map(HashMap::len).sum();
            assert_eq!(
                tracked,
                reference.map.len(),
                "tracked stamps at step {step}"
            );
            assert_eq!(revisions.order.len(), reference.order.len());
            assert!(tracked <= CODE_PREVIEW_REVISION_CAPACITY);
            for probe in 0..8 {
                let probe_kind = KINDS[(step + probe) % 3];
                let probe_source = format!("source {}", (step + probe * 97) % 1400);
                assert_eq!(
                    revisions.get(probe_kind, &probe_source),
                    reference.get(probe_kind, &probe_source),
                    "stamp of {probe_kind:?} `{probe_source}` at step {step}"
                );
            }
        }
        let order: Vec<(CodePreviewKind, &str)> = revisions
            .order
            .iter()
            .map(|(kind, source)| (*kind, &**source))
            .collect();
        let reference_order: Vec<(CodePreviewKind, &str)> = reference
            .order
            .iter()
            .map(|(kind, source)| (*kind, source.as_str()))
            .collect();
        assert_eq!(order, reference_order);

        // One allocation for a tracked source: its table and its order entry point at it.
        let (kind, source) = revisions.order.back().expect("tracked source");
        let (key, _) = revisions.by_kind[CodePreviewRevisions::slot(*kind)]
            .get_key_value(&**source)
            .expect("stamp of the newest source");
        assert!(Arc::ptr_eq(key, source));
        assert_eq!(Arc::strong_count(key), 2);
    }
}
