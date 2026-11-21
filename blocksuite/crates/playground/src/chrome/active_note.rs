//! Edgeless Active Note interactive Page-layer controls: block-level collapse/todo/toggle,
//! media/embed cards, captions, and inline LaTeX chips mapped through camera pan + zoom.

use blocksuite_editor::{
    block_flow::{
        FlowInput, FlowKind, FlowRect, PAGE_SURFACE_ID, heading_marker_rect_for_direction,
        paint_chevron, paragraph_spec,
    },
    edgeless::NOTE_CARD_PADDING,
    overlays::{
        CONTROL_HIT_SIZE, EquationTarget, OverlayEvent, OverlayScreenTransform, PdfViewerEvent,
    },
    rich_text::DecorationKind,
    theme::{IconPaint, Palette},
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{ListType, ParagraphType},
};
use ui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, SharedString, Window, canvas,
    div, point, prelude::*, px, size,
};

use crate::{PlaygroundView, overlays::TablePaintFrame};

pub(super) fn place_rect(rect: FlowRect) -> ui::Div {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
}

pub(super) fn to_viewport(
    transform: OverlayScreenTransform,
    vp_origin: (f32, f32),
    rect: &FlowRect,
) -> FlowRect {
    let s = transform.rect_to_screen(rect);
    FlowRect::new(s.x - vp_origin.0, s.y - vp_origin.1, s.w, s.h)
}

pub(super) fn intersects_viewport(rect: &FlowRect, vp_w: f32, vp_h: f32) -> bool {
    rect.bottom() > 0.0 && rect.y < vp_h && rect.right() > 0.0 && rect.x < vp_w
}

pub(super) fn fully_visible_in_viewport(rect: &FlowRect, vp_w: f32, vp_h: f32) -> bool {
    rect.y >= 0.0 && rect.bottom() <= vp_h && rect.x >= 0.0 && rect.right() <= vp_w
}

pub(super) fn icon_el(name: &'static str, side: f32, color: ui::Hsla) -> impl IntoElement {
    let icon = IconPaint::named(name);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| icon.paint(bounds, color, window, cx),
    )
    .flex_none()
    .w(px(side))
    .h(px(side))
}

/// Inputs of the last Page-flow pass over the edited Note's blocks, so the pass runs again only
/// when one of them changes.
#[derive(Default)]
pub(crate) struct ActiveNoteFlowCache {
    key: Option<ActiveNoteFlowKey>,
    /// Number of passes run, for tests.
    pub(crate) passes: u64,
}

impl ActiveNoteFlowCache {
    /// Forget the last pass, after a Page pass replaced the shared flow's caches.
    pub(crate) fn invalidate(&mut self) {
        self.key = None;
    }
}

#[derive(PartialEq)]
struct ActiveNoteFlowKey {
    editing_id: String,
    snapshot_rev: u64,
    database_rev: u64,
    env_rev: u64,
    images_rev: u64,
    inner_width_bits: u32,
    theme: crate::PlaygroundTheme,
    direction: ui::Direction,
}

impl PlaygroundView {
    /// Window position of this view's top-left corner: the Active Note camera transform maps
    /// into the window, and overlays and popovers place themselves relative to this view.
    pub(crate) fn view_window_offset(&self) -> (f32, f32) {
        let origin = self.canvas_origin();
        (
            f32::from(origin.x),
            f32::from(origin.y) - self.topbar_height(),
        )
    }

    /// Lay the edited Note's blocks out with the Page `BlockFlow` when the Note holds a
    /// database, so the database hit, anchor, and active-cell caches the `database_authoring`
    /// dispatchers read describe that Note. Runs again only when the Note, the document, the
    /// database view state, the width, the theme, or the direction changed.
    pub(crate) fn sync_active_note_flow(&mut self, editing_id: &str, window: &Window) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let has_database = self
            .edgeless
            .cached_block_layout(editing_id, true)
            .is_some_and(|l| l.blocks.iter().any(|b| b.body.kind == FlowKind::Database));
        let (Some(note_node), Some(info), true) = (
            snapshot.block(editing_id),
            self.edgeless
                .authoring
                .painted_items
                .iter()
                .find(|i| i.id == editing_id),
            has_database,
        ) else {
            self.active_note_flow.key = None;
            return;
        };
        let inner_width = (info.rect.w / info.scale - 2.0 * NOTE_CARD_PADDING).max(60.0);
        let key = ActiveNoteFlowKey {
            editing_id: editing_id.to_string(),
            snapshot_rev: self.page().map_or(0, |p| p.revision()),
            database_rev: self.flow.database_state.revision(),
            env_rev: self.env_rev,
            images_rev: self.images.rev(),
            inner_width_bits: inner_width.to_bits(),
            theme: self.theme,
            direction: window.layout_direction(),
        };
        if self.active_note_flow.key.as_ref() == Some(&key) {
            return;
        }
        let offset_at = self.utc_offset_resolver();
        let doc_dir: &dyn crate::directory::WorkspaceDocDirectory = self
            .custom_doc_directory
            .as_deref()
            .unwrap_or(&self.default_doc_directory);
        let flow_input = FlowInput {
            typography: self.edgeless.note_typography(),
            snapshot: &snapshot,
            width: inner_width,
            theme: self.theme,
            page_titles: &self.page_titles,
            images: &self.images,
            pdf_previews: Some(&self.pdf_previews),
            doc_directory: Some(doc_dir),
            equation_draft: None,
            env_rev: self.env_rev,
            direction: key.direction,
            locale: self.locale,
            form_factor: self.form_factor,
            default_code_line_numbers: self.default_code_line_numbers,
            utc_offset_minutes: 0,
            utc_offset_at: Some(&offset_at),
        };
        if snapshot
            .root
            .as_ref()
            .and_then(Self::page_note_with_header)
            .is_some_and(|note| note.id == editing_id)
        {
            self.flow
                .layout_page_note(&note_node.children, &flow_input, window);
        } else {
            self.flow
                .layout_nodes(&note_node.children, &flow_input, window);
        }
        // The pass replaced the Page bodies and hit caches, so the Page lays out again.
        self.layout = None;
        self.images.discard_dirty_tracking();
        self.active_note_flow.key = Some(key);
        self.active_note_flow.passes += 1;
    }

    /// Build interactive Page-layer controls, Simple Table overlays, and media/caption hitboxes
    /// for an Active Note in Edgeless mode, mapped accurately through camera pan + zoom.
    pub(crate) fn render_active_note_controls(
        &mut self,
        palette: &Palette,
        viewport_width: f32,
        viewport_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some((editing_id, true)) = self
            .edgeless
            .authoring
            .editing_spatial_block()
            .map(|(id, is_note)| (id.to_string(), is_note))
        else {
            return Vec::new();
        };
        self.sync_active_note_flow(&editing_id, window);
        let Some((snapshot, layout, Some(transform))) = self.active_overlay_target() else {
            return Vec::new();
        };
        let now_ms = self.now_ms(cx);
        let origin = self.canvas_origin();
        let vp_origin = (f32::from(origin.x), f32::from(origin.y));
        let direction = window.layout_direction();
        let readonly = self.edgeless_readonly;
        let single_sel = (self.editor.block_selection.len() == 1)
            .then(|| self.editor.block_selection[0].as_str());
        let selected_image = self.selected_image_block_id(&layout).map(str::to_string);
        let selected_bookmark = self.selected_bookmark_block_id(&layout).map(str::to_string);
        let selected_attachment = single_sel
            .and_then(|id| layout.block(id))
            .filter(|b| matches!(b.body.kind, FlowKind::Attachment))
            .map(|b| b.block_id.clone());
        let selected_embed = self.selected_embed_block_id(&layout).map(str::to_string);
        let selected_latex = single_sel
            .and_then(|id| layout.block(id))
            .filter(|b| matches!(b.body.kind, FlowKind::Latex))
            .map(|b| b.block_id.clone());
        let hovered_block = self.overlays.hovered_block().map(str::to_string);
        let mut elements = Vec::new();

        for block in &layout.blocks {
            let rect = block.rect();
            let block_vp = to_viewport(transform, vp_origin, &rect);
            if !intersects_viewport(&block_vp, viewport_width, viewport_height) {
                continue;
            }
            let hovered = hovered_block.as_deref() == Some(block.block_id.as_str());

            if block.has_gutter_chevron {
                let own_marker = block.body.chevron();
                if own_marker.is_some() || hovered {
                    let line_height = match block.body.kind {
                        FlowKind::Paragraph(p) => paragraph_spec(p).line_height,
                        _ => paragraph_spec(ParagraphType::Text).line_height,
                    };
                    let marker = heading_marker_rect_for_direction(line_height, rect.w, direction);
                    let target = FlowRect::new(
                        rect.x + marker.x + (marker.w - CONTROL_HIT_SIZE) * 0.5,
                        rect.y + marker.y + (marker.h - CONTROL_HIT_SIZE) * 0.5,
                        CONTROL_HIT_SIZE,
                        CONTROL_HIT_SIZE,
                    );
                    let target_vp = to_viewport(transform, vp_origin, &target);
                    let bid = block.block_id.clone();
                    let hover_bg = palette.hover;
                    let mut el = place_rect(target_vp)
                        .id(SharedString::from(format!("an-collapse-{bid}")))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                            this.dispatch_overlay(
                                OverlayEvent::ToggleCollapsed(bid.clone()),
                                w,
                                cx,
                            );
                        }));
                    if fully_visible_in_viewport(&target_vp, viewport_width, viewport_height) {
                        el = el.snapshot(
                            ui::snap_id!("{}.collapse", block.snapshot_id()),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        );
                    }
                    if own_marker.is_none() {
                        let color = palette.icon;
                        let inset = (target_vp.w - marker.w * transform.scale).max(0.0) * 0.5;
                        let mw = marker.w * transform.scale;
                        let mh = marker.h * transform.scale;
                        el = el.child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, cx| {
                                    let glyph = ui::Bounds::new(
                                        point(
                                            bounds.origin.x + px(inset),
                                            bounds.origin.y + px(inset),
                                        ),
                                        size(px(mw), px(mh)),
                                    );
                                    paint_chevron(glyph, 1.0, color, window, cx);
                                },
                            )
                            .size_full(),
                        );
                    }
                    elements.push(el.into_any_element());
                }
            }

            match block.body.kind {
                FlowKind::List(kind @ (ListType::Todo | ListType::Toggle)) => {
                    if let Some(prefix) = block.body.prefix {
                        let target_x = match direction {
                            ui::Direction::Ltr => rect.x,
                            ui::Direction::Rtl => rect.right() - CONTROL_HIT_SIZE,
                        };
                        let target = FlowRect::new(
                            target_x,
                            rect.y + prefix.y + (prefix.h - CONTROL_HIT_SIZE) * 0.5,
                            CONTROL_HIT_SIZE,
                            CONTROL_HIT_SIZE,
                        );
                        let target_vp = to_viewport(transform, vp_origin, &target);
                        let bid = block.block_id.clone();
                        let (suffix, is_todo) = match kind {
                            ListType::Todo => ("checkbox", true),
                            _ => ("toggle", false),
                        };
                        let mut el = place_rect(target_vp)
                            .id(SharedString::from(format!("an-{suffix}-{bid}")))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                let ev = if is_todo {
                                    OverlayEvent::ToggleChecked(bid.clone())
                                } else {
                                    OverlayEvent::ToggleCollapsed(bid.clone())
                                };
                                this.dispatch_overlay(ev, w, cx);
                            }));
                        if fully_visible_in_viewport(&target_vp, viewport_width, viewport_height) {
                            el = el.snapshot(
                                ui::snap_id!("{}.{suffix}", block.snapshot_id()),
                                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                            );
                        }
                        elements.push(el.into_any_element());
                    }
                }
                FlowKind::Code => {
                    self.push_active_note_code_toolbar(
                        block,
                        &layout,
                        &snapshot,
                        transform,
                        vp_origin,
                        viewport_width,
                        viewport_height,
                        hovered,
                        readonly,
                        palette,
                        cx,
                        &mut elements,
                    );
                }
                FlowKind::Image => {
                    self.push_active_note_image_controls(
                        block,
                        transform,
                        vp_origin,
                        viewport_width,
                        viewport_height,
                        selected_image.as_deref() == Some(block.block_id.as_str()),
                        readonly,
                        palette,
                        cx,
                        &mut elements,
                    );
                }
                FlowKind::Bookmark => {
                    if let Some(BlockContent::Bookmark { url, .. }) =
                        snapshot.block(&block.block_id).map(|n| &n.content)
                    {
                        let selected =
                            selected_bookmark.as_deref() == Some(block.block_id.as_str());
                        let bid = block.block_id.clone();
                        let url = url.clone();
                        let mut card = place_rect(block_vp)
                            .id(SharedString::from(format!("an-bookmark-{bid}")))
                            .rounded(px(8.0))
                            .cursor_pointer()
                            .when(selected, |el| el.border_1().border_color(palette.brand))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, ev: &ClickEvent, w, cx| {
                                let event = if ev.click_count() >= 2 || readonly {
                                    OverlayEvent::OpenBookmarkUrl(url.clone())
                                } else {
                                    OverlayEvent::SelectBlock(bid.clone())
                                };
                                this.dispatch_overlay(event, w, cx);
                            }));
                        if fully_visible_in_viewport(&block_vp, viewport_width, viewport_height) {
                            card = card
                                .snapshot(
                                    ui::snap_id!("{}.bookmark_card", block.snapshot_id()),
                                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                                )
                                .snapshot_focused(selected);
                        }
                        elements.push(card.into_any_element());
                    }
                }
                FlowKind::Attachment => {
                    let selected = selected_attachment.as_deref() == Some(block.block_id.as_str());
                    let can_open_pdf = block.body.pdf_controls().is_some()
                        || snapshot.block(&block.block_id).is_some_and(|n| {
                            matches!(
                                &n.content,
                                BlockContent::Attachment {
                                    name,
                                    mime_type,
                                    source_id,
                                    ..
                                } if !source_id.is_empty()
                                    && blocksuite_playground_doc::read::is_pdf_attachment(
                                        name, mime_type,
                                    )
                            )
                        });
                    let bid = block.block_id.clone();
                    let mut card = place_rect(block_vp)
                        .id(SharedString::from(format!("an-attachment-{bid}")))
                        .cursor_pointer()
                        .when(selected, |el| {
                            el.rounded(px(8.0)).border_2().border_color(palette.brand)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, w, cx| {
                                cx.stop_propagation();
                                let event = if can_open_pdf && ev.click_count >= 2 {
                                    OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                                        block_id: bid.clone(),
                                    })
                                } else {
                                    OverlayEvent::SelectAttachmentBlock(bid.clone())
                                };
                                this.dispatch_overlay(event, w, cx);
                            }),
                        );
                    if fully_visible_in_viewport(&block_vp, viewport_width, viewport_height) {
                        card = card
                            .snapshot(
                                ui::snap_id!("{}.attachment_card", block.snapshot_id()),
                                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                            )
                            .snapshot_focused(selected);
                    }
                    elements.push(card.into_any_element());
                    if let Some(audio) = block.body.audio_controls() {
                        let states = self.audio.ui_state();
                        let ui_state = states.as_ref().and_then(|map| map.get(&block.block_id));
                        let controls = *audio;
                        let bid = &block.block_id;
                        let push_btn =
                            |r: FlowRect,
                             id: String,
                             ev: OverlayEvent,
                             els: &mut Vec<AnyElement>| {
                                els.push(
                                    place_rect(to_viewport(
                                        transform,
                                        vp_origin,
                                        &r.translated(rect.x, rect.y),
                                    ))
                                    .id(SharedString::from(id))
                                    .cursor_pointer()
                                    .when(matches!(ev, OverlayEvent::ToggleBlockSubmenu(_)), |el| {
                                        el.rounded(px(8.0 * transform.scale))
                                            .hover(move |s| s.bg(controls.rate_hover))
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.dispatch_overlay(ev.clone(), w, cx);
                                    }))
                                    .into_any_element(),
                                );
                            };
                        push_btn(
                            audio.play_btn,
                            format!("an-audio-play-{bid}"),
                            OverlayEvent::Audio {
                                block_id: bid.clone(),
                                action: crate::overlays::AudioOverlayAction::TogglePlay,
                            },
                            &mut elements,
                        );
                        push_btn(
                            audio.rate_btn(ui_state.map_or(1.0, |u| u.rate)),
                            format!("an-audio-rate-{bid}"),
                            OverlayEvent::ToggleBlockSubmenu(
                                crate::overlays::BlockToolbarSubmenu::AudioRate(bid.clone()),
                            ),
                            &mut elements,
                        );
                        if ui_state.is_some_and(|u| u.is_ready) {
                            let wf_vp = to_viewport(
                                transform,
                                vp_origin,
                                &audio.waveform_rect.translated(rect.x, rect.y),
                            );
                            let wf_bid = bid.clone();
                            elements.push(
                                place_rect(wf_vp)
                                    .id(SharedString::from(format!("an-audio-waveform-{bid}")))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, ev: &MouseDownEvent, w, cx| {
                                            cx.stop_propagation();
                                            let lx = f32::from(ev.position.x) - f32::from(this.pane_origin().x);
                                            let ly = f32::from(ev.position.y) - f32::from(this.pane_origin().y);
                                            let wx = transform.screen_to_local(lx, ly).0;
                                            let p = controls.progress_from_local_x(wx - rect.x) as f32;
                                            this.dispatch_overlay(
                                                OverlayEvent::Audio {
                                                    block_id: wf_bid.clone(),
                                                    action: crate::overlays::AudioOverlayAction::SeekStart(p),
                                                },
                                                w,
                                                cx,
                                            );
                                        }),
                                    )
                                    .into_any_element(),
                            );
                        }
                        if let Some(error) = ui_state.and_then(|u| u.reload_error.as_deref()) {
                            push_btn(
                                audio.reload_btn(error, window),
                                format!("an-audio-reload-{bid}"),
                                OverlayEvent::Audio {
                                    block_id: bid.clone(),
                                    action: crate::overlays::AudioOverlayAction::Reload,
                                },
                                &mut elements,
                            );
                        }
                    }
                }
                FlowKind::EmbedLinkedDoc | FlowKind::EmbedSyncedDoc => {
                    // Open the doc like the canvas card does: a linked card with `params`
                    // (`mode`, `blockIds`, `elementIds`) opens its full card URL.
                    let node = snapshot.block(&block.block_id);
                    let params = node
                        .and_then(|n| n.props.get("prop:params"))
                        .filter(|v| v.as_object().is_some_and(|p| !p.is_empty()));
                    let open = match node.map(|n| &n.content) {
                        Some(BlockContent::EmbedLinkedDoc { page_id, .. }) if params.is_some() => {
                            Some(OverlayEvent::OpenBookmarkUrl(
                                crate::edgeless::linked_card_url(
                                    self.state.workspace.room(),
                                    page_id,
                                    params,
                                ),
                            ))
                        }
                        Some(
                            BlockContent::EmbedLinkedDoc { page_id, .. }
                            | BlockContent::EmbedSyncedDoc { page_id, .. },
                        ) => Some(OverlayEvent::OpenEmbedDoc {
                            page_id: page_id.clone(),
                        }),
                        _ => None,
                    };
                    if let Some(open) = open {
                        let selected = selected_embed.as_deref() == Some(block.block_id.as_str());
                        let bid = block.block_id.clone();
                        let mut card = place_rect(block_vp)
                            .id(SharedString::from(format!("an-embed-{bid}")))
                            .rounded(px(8.0))
                            .cursor_pointer()
                            .when(selected, |el| el.border_1().border_color(palette.brand))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, ev: &ClickEvent, w, cx| {
                                let event = if ev.click_count() >= 2 || readonly {
                                    open.clone()
                                } else {
                                    OverlayEvent::SelectBlock(bid.clone())
                                };
                                this.dispatch_overlay(event, w, cx);
                            }));
                        if fully_visible_in_viewport(&block_vp, viewport_width, viewport_height) {
                            card = card
                                .snapshot(
                                    ui::snap_id!("{}.embed_card", block.snapshot_id()),
                                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                                )
                                .snapshot_focused(selected);
                        }
                        elements.push(card.into_any_element());
                    }
                }
                FlowKind::ExternalEmbed => {
                    let bid = block.block_id.clone();
                    let mut shield = place_rect(block_vp)
                        .id(SharedString::from(format!("an-ext-embed-{bid}")))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, ev: &ClickEvent, w, cx| {
                            this.dispatch_overlay(
                                OverlayEvent::ExternalEmbedInteract {
                                    block_id: bid.clone(),
                                    activate: ev.click_count() >= 2,
                                },
                                w,
                                cx,
                            );
                        }));
                    if fully_visible_in_viewport(&block_vp, viewport_width, viewport_height) {
                        shield = shield.snapshot(
                            ui::snap_id!("{}.embed_shield", block.snapshot_id()),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        );
                    }
                    elements.push(shield.into_any_element());
                }
                FlowKind::Latex => {
                    let initial = snapshot
                        .block(&block.block_id)
                        .and_then(|n| match &n.content {
                            BlockContent::Latex { latex } => Some(latex.clone()),
                            _ => None,
                        })
                        .unwrap_or_default();
                    let already_selected =
                        selected_latex.as_deref() == Some(block.block_id.as_str());
                    let bid = block.block_id.clone();
                    let hover_bg = palette.hover;
                    elements.push(
                        place_rect(block_vp)
                            .id(SharedString::from(format!("an-latex-{bid}")))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, ev: &ClickEvent, w, cx| {
                                let event = if already_selected || ev.click_count() >= 2 {
                                    OverlayEvent::OpenEquationEditor {
                                        target: EquationTarget::Block {
                                            block_id: bid.clone(),
                                        },
                                        initial: initial.clone(),
                                    }
                                } else {
                                    OverlayEvent::SelectBlock(bid.clone())
                                };
                                this.dispatch_overlay(event, w, cx);
                            }))
                            .into_any_element(),
                    );
                }
                FlowKind::SurfaceRef => {
                    let card = FlowRect::new(
                        rect.x,
                        rect.y,
                        block.body.width,
                        block.body.content_height(),
                    );
                    let card_vp = to_viewport(transform, vp_origin, &card);
                    let selected = self
                        .editor
                        .block_selection
                        .iter()
                        .any(|id| id == &block.block_id);
                    let border = self
                        .theme
                        .css_var("--affine-v2-edgeless-frame-border-active")
                        .unwrap_or(palette.brand);
                    let bid = block.block_id.clone();
                    let mut el = place_rect(card_vp)
                        .id(SharedString::from(format!("an-surface-ref-{bid}")))
                        .rounded(px(8.0))
                        .cursor_pointer()
                        .when(selected, |d| d.border_1().border_color(border))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                            this.dispatch_overlay(OverlayEvent::SelectBlock(bid.clone()), w, cx);
                        }));
                    if fully_visible_in_viewport(&card_vp, viewport_width, viewport_height) {
                        el = el
                            .snapshot(
                                ui::snap_id!("{}.surface_ref_card", block.snapshot_id()),
                                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                            )
                            .snapshot_focused(selected);
                    }
                    elements.push(el.into_any_element());
                }
                _ => {}
            }

            if !readonly && let Some(slot) = block.body.caption_slot.as_ref() {
                let cap_world = slot.rect.translated(rect.x, rect.y);
                let cap_vp = to_viewport(transform, vp_origin, &cap_world);
                if intersects_viewport(&cap_vp, viewport_width, viewport_height) {
                    let bid = block.block_id.clone();
                    let mut cap = place_rect(cap_vp)
                        .id(SharedString::from(format!("an-caption-{bid}")))
                        .cursor(ui::CursorStyle::IBeam)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, w, cx| {
                                cx.stop_propagation();
                                this.dispatch_overlay(
                                    OverlayEvent::CaptionMouseDown {
                                        block_id: bid.clone(),
                                        screen_pos: (
                                            f32::from(ev.position.x),
                                            f32::from(ev.position.y),
                                        ),
                                        click_count: ev.click_count,
                                        shift: ev.modifiers.shift,
                                    },
                                    w,
                                    cx,
                                );
                            }),
                        );
                    if fully_visible_in_viewport(&cap_vp, viewport_width, viewport_height) {
                        cap = cap.snapshot(
                            ui::snap_id!("{}.caption", block.snapshot_id()),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        );
                    }
                    elements.push(cap.into_any_element());
                }
            }

            if let Some(body_text) = &block.body.text {
                for (deco_idx, deco) in body_text.layout.decorations().iter().enumerate() {
                    if let DecorationKind::LatexChip(latex) = &deco.kind {
                        let chip_world = FlowRect::new(
                            rect.x + body_text.x + f32::from(deco.bounds.origin.x),
                            rect.y + body_text.y + f32::from(deco.bounds.origin.y),
                            f32::from(deco.bounds.size.width),
                            f32::from(deco.bounds.size.height),
                        );
                        let chip_vp = to_viewport(transform, vp_origin, &chip_world);
                        if !intersects_viewport(&chip_vp, viewport_width, viewport_height) {
                            continue;
                        }
                        let bid = block.block_id.clone();
                        let utf16_offset = deco.source_utf16.start;
                        let initial = latex.clone();
                        let hover_bg = palette.hover;
                        elements.push(
                            place_rect(chip_vp)
                                .id(SharedString::from(format!(
                                    "an-inline-latex-{bid}-{utf16_offset}-{deco_idx}"
                                )))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                    this.dispatch_overlay(
                                        OverlayEvent::OpenEquationEditor {
                                            target: EquationTarget::Inline {
                                                block_id: bid.clone(),
                                                utf16_offset,
                                            },
                                            initial: initial.clone(),
                                        },
                                        w,
                                        cx,
                                    );
                                }))
                                .into_any_element(),
                        );
                    }
                }
            }
        }

        self.push_active_note_drag_handle(
            &layout,
            transform,
            vp_origin,
            viewport_width,
            viewport_height,
            direction,
            readonly,
            palette,
            cx,
            &mut elements,
        );
        elements.extend(self.active_note_table_elements(
            &layout,
            TablePaintFrame::Note {
                transform,
                vp_origin,
                width: viewport_width,
                height: viewport_height,
            },
            palette,
            self.caret_blink_alpha(now_ms),
            cx,
        ));
        elements
    }
}
