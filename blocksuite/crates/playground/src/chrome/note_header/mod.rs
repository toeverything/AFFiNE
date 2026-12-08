//! Edgeless `EdgelessNoteHeader`, Active Note `20px` halo shadow, bottom `MoreIndicator`
//! fold/unfold control, and canvas `EmbedSyncedDoc` card top header bar.

mod paint;

use ui::{
    AnyElement, Bounds, ClipboardItem, Context, FontWeight, MouseButton, SharedString, div, point,
    prelude::*, px, size,
};

use crate::{
    DocPanelTab, PlaygroundTheme, PlaygroundView,
    edgeless::{self, EDGELESS_VIEWPORT_ID, NOTE_CARD_PADDING, SpatialItemKind, WorldRect},
    theme::{Palette, icons},
};

use paint::{
    ActiveNoteFrameStyle, HeaderBarSpec, NoteScreenGeometry, chevron_canvas, docked_header_bar,
    header_element_id, header_icon_button, header_title, icon_canvas, inline_header_row,
    note_resolved_fill, paint_active_note_frame, paint_note_collapse_fade,
};

const HEADER_HEIGHT: f32 = 26.0;
const HEADER_GAP: f32 = 4.0;
const HEADER_BTN_SIZE: f32 = 24.0;
const MORE_BTN_SIZE: f32 = 28.0;

impl PlaygroundView {
    /// BlockSuite `0.27.5` Active Note expanded outer frame padding (`20px` unscaled world units).
    pub(crate) const ACTIVE_NOTE_EXTRA_PADDING: f32 = 20.0;

    #[allow(clippy::too_many_arguments)]
    fn build_more_indicator(
        &self,
        note_id: &str,
        id_hash: u64,
        geom: NoteScreenGeometry,
        collapsed: bool,
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bx = (geom.sx + (geom.sw - MORE_BTN_SIZE) * 0.5).round();
        let by = (geom.sy + geom.sh - MORE_BTN_SIZE - 4.0).round();
        let fully_visible =
            bx >= 0.0 && by >= 0.0 && bx + MORE_BTN_SIZE <= vp.0 && by + MORE_BTN_SIZE <= vp.1;
        let hover_bg = palette.hover;
        let note_id_owned = note_id.to_string();
        let shadows = palette.theme.shadows("--affine-toolbar-shadow");
        let listener = cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.toggle_note_more_collapse(&note_id_owned, Some(window), cx);
        });
        let mut pill = div()
            .id(header_element_id("note-more", id_hash))
            .absolute()
            .left(px(bx))
            .top(px(by))
            .w(px(MORE_BTN_SIZE))
            .h(px(MORE_BTN_SIZE));
        pill = pill
            .rounded(px(MORE_BTN_SIZE * 0.5))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer();
        pill = pill
            .hover(move |s| s.bg(hover_bg))
            .child(chevron_canvas(collapsed, 16.0, palette.icon))
            .on_mouse_down(MouseButton::Left, listener);
        if !shadows.is_empty() {
            pill = pill.shadow(shadows.into());
        }
        if fully_visible {
            pill = pill.snapshot(
                format_args!("edgeless.note.{note_id}.more_indicator"),
                Some(EDGELESS_VIEWPORT_ID),
            );
        }
        pill.into_any_element()
    }

    pub fn set_edgeless_inside_peek(&mut self, inside_peek: bool) {
        self.edgeless_runtime.inside_peek = inside_peek;
    }

    #[allow(clippy::too_many_arguments)]
    fn build_page_note_header(
        &self,
        note_id: &str,
        id_hash: u64,
        geom: NoteScreenGeometry,
        folded: bool,
        can_fold: bool,
        doc_title: &str,
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (x, y, width, height) = Self::compute_page_note_header_bounds(
            (geom.sx, geom.sy, geom.sw, geom.sh),
            geom.scale,
            geom.zoom,
        )?;
        let visible = x >= 0.0 && y >= 0.0 && x + width <= vp.0 && y + height <= vp.1;
        let unit = height / Self::PAGE_NOTE_HEADER_HEIGHT;
        let color = palette
            .theme
            .css_var("--affine-v2-icon-transparentBlack")
            .unwrap_or(palette.icon);
        let mut buttons = Vec::new();
        let mut button =
            |name: &'static str,
             icon: &'static str,
             action: fn(&mut Self, &str, &mut ui::Window, &mut Context<Self>)| {
                let target = note_id.to_owned();
                let mut element = header_icon_button(
                    header_element_id(name, id_hash),
                    (icon, color),
                    palette,
                    unit,
                    move |view, window, cx| action(view, &target, window, cx),
                    cx,
                );
                if visible {
                    element = element.snapshot(
                        format_args!("edgeless.note.{note_id}.header.{name}"),
                        Some(EDGELESS_VIEWPORT_ID),
                    );
                }
                element.into_any_element()
            };
        let toggle = can_fold.then(|| {
            button(
                "toggle",
                if folded {
                    icons::TOGGLE_RIGHT.name
                } else {
                    icons::TOGGLE_DOWN.name
                },
                |view, note, window, cx| {
                    view.toggle_note_header_collapse(note, Some(window), cx);
                },
            )
        });
        if width >= 176.0 * unit {
            buttons.push(button(
                "view_in_page",
                icons::EXPAND_FULL.name,
                |view, note, window, cx| {
                    view.open_note_in_page(note, window, cx);
                },
            ));
            if !self.edgeless_runtime.inside_peek {
                buttons.push(button("info", icons::INFORMATION.name, |view, _, _, cx| {
                    view.set_doc_panel_tab(Some(DocPanelTab::Info), cx);
                }));
            }
            buttons.push(button("link", icons::LINK.name, |view, note, _, cx| {
                if let Some(doc) = view.active_doc_id() {
                    let url =
                        view.workspace_link_url(doc, Some("edgeless"), &[note], &[] as &[&str]);
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                }
            }));
        }

        let title = folded.then(|| header_title(doc_title));
        let label = div()
            .flex_1()
            .min_w(px(0.0))
            .px(px(4.0 * unit))
            .mr(px(8.0 * unit))
            .text_size(px(16.0 * unit))
            .line_height(px(30.0 * unit))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette.text_primary)
            .truncate()
            .children(title.map(SharedString::from));
        let mut bar = inline_header_row(
            header_element_id("note-hdr-bar", id_hash),
            (x, y, width, height),
            unit,
        )
        .children(toggle)
        .child(label)
        .children(buttons);
        if visible {
            bar = bar.snapshot(
                format_args!("edgeless.note.{note_id}.header"),
                Some(EDGELESS_VIEWPORT_ID),
            );
            if let Some(title) = title {
                bar = bar.snapshot_text(title);
            }
        }
        Some(bar.into_any_element())
    }

    #[allow(clippy::too_many_arguments)]
    fn build_embed_synced_header(
        &self,
        block_id: &str,
        id_hash: u64,
        page_id: &str,
        geom: NoteScreenGeometry,
        readonly: bool,
        palette: &Palette,
        vp: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if geom.sw < 96.0 {
            return None;
        }
        let hx = geom.sx.round();
        let hw = geom.sw.round();
        let hh = HEADER_HEIGHT;
        let hy = if geom.sy >= hh + HEADER_GAP {
            (geom.sy - hh - HEADER_GAP).round()
        } else {
            (geom.sy + 4.0).round()
        };
        let vis = hx >= 0.0 && hy >= 0.0 && hx + hw <= vp.0 && hy + hh <= vp.1;
        let title = self.resolve_embed_doc_title(page_id);
        let compact = hw < 170.0;
        let open_w = if compact { HEADER_BTN_SIZE } else { 56.0 };
        let target_id = page_id.to_string();
        let hover_bg = palette.hover;
        let listener = cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.open_embed_header_doc(&target_id, Some(window), cx);
        });
        let mut open_btn = div()
            .id(header_element_id("embed-hdr-open", id_hash))
            .w(px(open_w))
            .h(px(HEADER_BTN_SIZE))
            .flex_none();
        open_btn = open_btn
            .rounded(px(4.0))
            .px(px(if compact { 0.0 } else { 6.0 }))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .cursor_pointer();
        open_btn = open_btn
            .hover(move |s| s.bg(hover_bg))
            .child(icon_canvas("LinkIcon", 12.0, palette.brand))
            .on_mouse_down(MouseButton::Left, listener);
        if !compact {
            open_btn = open_btn.child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.brand)
                    .child("Open"),
            );
        }
        if vis {
            open_btn = open_btn.snapshot(
                format_args!("edgeless.block.{block_id}.header.open"),
                Some(EDGELESS_VIEWPORT_ID),
            );
        }

        let mut bar = docked_header_bar(
            HeaderBarSpec {
                id: header_element_id("embed-hdr-bar", id_hash),
                block_id,
                readonly,
                bounds: (hx, hy, hw, hh),
                scale: 1.0,
                px_pad: 6.0,
                title_size: 12.0,
                icon_size: 14.0,
                border_col: palette.border,
                icon_name: "LinkedPageIcon",
                title: &title,
                title_color: palette.text_secondary,
                bold: false,
                leading: None,
                trailing: vec![open_btn.into_any_element()],
            },
            palette,
            cx,
        );
        if vis {
            bar = bar
                .snapshot(
                    format_args!("edgeless.block.{block_id}.header"),
                    Some(EDGELESS_VIEWPORT_ID),
                )
                .snapshot_text(header_title(&title));
        }
        Some(bar.into_any_element())
    }

    pub(super) fn render_edgeless_note_headers(
        &mut self,
        palette: &Palette,
        viewport_width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(snap) = self.snapshot.as_ref() else {
            return Vec::new();
        };
        let page_id = self.page_id.as_deref().unwrap_or_default();
        self.edgeless
            .note_headers
            .sync(self.doc_epoch, page_id, self.doc_rev, snap);
        let this = &*self;
        let index = &this.edgeless.note_headers;
        let Some(root) = snap.root.as_ref().filter(|_| !index.is_empty()) else {
            return Vec::new();
        };
        let page_note = index.first_page_note().and_then(|i| root.children.get(i));
        let doc_title = snap.title();
        let active_edit_id = this
            .edgeless
            .authoring
            .editing_spatial_block()
            .and_then(|(id, is_note)| is_note.then_some(id));
        let zoom = this.edgeless.camera.zoom.max(0.05);
        let vis = this
            .edgeless
            .camera
            .visible_world_bounds(size(px(viewport_width), px(viewport_height)));
        let margin = 80.0 / zoom;
        let cull = WorldRect::new(
            vis.x - margin,
            vis.y - margin,
            vis.w + margin * 2.0,
            vis.h + margin * 2.0,
        );
        let readonly = this.is_edgeless_write_readonly();
        let dark = this.theme == PlaygroundTheme::Dark;

        let mut elements = Vec::new();
        for item in this.edgeless.authoring.painted_items.iter() {
            if !item.rect.intersects(cull) {
                continue;
            }
            match item.kind {
                SpatialItemKind::Note => {
                    let Some(entry) = index.note(&item.id) else {
                        continue;
                    };
                    let Some(node) = root.children.get(entry.child_index) else {
                        continue;
                    };
                    let geom = this.note_screen_geometry(item, edgeless::note_border_radius(node));
                    let note_bg = note_resolved_fill(node, this.theme, palette);
                    let is_active = active_edit_id == Some(item.id.as_str());
                    let collapse = edgeless::note_collapse(node);
                    let collapsed_h = edgeless::note_collapsed_height(node);
                    let can_fold = !readonly && !item.locked;
                    let has_header = page_note.is_some_and(|note| note.id == item.id);
                    let folded_only = has_header && Self::note_is_title_only(collapse, collapsed_h);
                    let layout_content_h = this
                        .edgeless
                        .cached_note_layout(&item.id)
                        .map(|l| l.height + 2.0 * NOTE_CARD_PADDING)
                        .unwrap_or(0.0);

                    if is_active {
                        let extra = Self::ACTIVE_NOTE_EXTRA_PADDING * geom.scale * geom.zoom;
                        elements.push(paint_active_note_frame(ActiveNoteFrameStyle {
                            bounds: Bounds::new(
                                point(px(geom.sx), px(geom.sy)),
                                size(px(geom.sw.max(1.0)), px(geom.sh.max(1.0))),
                            ),
                            card_r: geom.radius * geom.scale * geom.zoom,
                            extra,
                            dark,
                        }));
                    }
                    let show_fade =
                        !folded_only && collapse && layout_content_h > geom.world_h + 2.0;
                    if show_fade && geom.sh >= 48.0 && geom.sw >= 60.0 {
                        elements.push(paint_note_collapse_fade(geom, note_bg));
                    }
                    if can_fold
                        && !has_header
                        && collapsed_h.is_some_and(|h| h != f64::from(layout_content_h))
                        && geom.sh >= 36.0
                        && geom.sw >= 64.0
                    {
                        elements.push(this.build_more_indicator(
                            &item.id,
                            entry.id_hash,
                            geom,
                            if collapse {
                                layout_content_h >= geom.world_h
                            } else {
                                collapsed_h.is_some_and(|h| h >= f64::from(geom.world_h))
                            },
                            palette,
                            (viewport_width, viewport_height),
                            cx,
                        ));
                    }
                    if !has_header {
                        continue;
                    }
                    if !folded_only
                        && let Some(layout) = this.edgeless.cached_note_layout(&item.id)
                        && let Some(title) =
                            layout.blocks.first().filter(|block| block.is_title_block)
                    {
                        let unit = geom.scale * geom.zoom;
                        let bounds = title.rect();
                        let x = geom.sx + (NOTE_CARD_PADDING + bounds.x) * unit;
                        let y = geom.sy + (NOTE_CARD_PADDING + bounds.y) * unit;
                        let w = bounds.w * unit;
                        let h = bounds.h * unit;
                        if x >= 0.0
                            && y >= 0.0
                            && x + w <= viewport_width
                            && y + h <= viewport_height
                            && y + h <= geom.sy + geom.sh - NOTE_CARD_PADDING * unit
                        {
                            elements.push(
                                div()
                                    .absolute()
                                    .left(px(x))
                                    .top(px(y))
                                    .w(px(w))
                                    .h(px(h))
                                    .snapshot(
                                        format_args!("edgeless.note.{}.document_title", item.id),
                                        Some(EDGELESS_VIEWPORT_ID),
                                    )
                                    .snapshot_text(title.body.plain.as_str())
                                    .into_any_element(),
                            );
                        }
                    }
                    if let Some(hdr) = this.build_page_note_header(
                        &item.id,
                        entry.id_hash,
                        geom,
                        folded_only,
                        can_fold,
                        doc_title,
                        palette,
                        (viewport_width, viewport_height),
                        cx,
                    ) {
                        elements.push(hdr);
                    }
                }
                SpatialItemKind::SurfaceBlock => {
                    let Some(embed) = index.surface_embed(&item.id) else {
                        continue;
                    };
                    let geom = this.note_screen_geometry(item, 8.0);
                    if let Some(hdr) = this.build_embed_synced_header(
                        &item.id,
                        embed.id_hash,
                        &embed.target_page_id,
                        geom,
                        readonly,
                        palette,
                        (viewport_width, viewport_height),
                        cx,
                    ) {
                        elements.push(hdr);
                    }
                }
                _ => {}
            }
        }
        elements
    }
}
