//! Code block `⋮` More menu popover (`overlay.code_more_menu`).

use blocksuite_playground_doc::read::BlockContent;
use ui::{
    AnyElement, App, ClickEvent, Context, ElementId, MouseButton, MouseDownEvent, SharedString,
    Window, div, prelude::*, px,
};

use crate::{
    block_flow::{FormFactor, resolve_code_line_number_default},
    overlays::TOOLBAR_CHROME_RADIUS,
    theme::Palette,
};

use super::{
    CODE_MORE_MENU_WIDTH, CodeMoreActionKind, OverlayEvent, OverlayHost, OverlayScene, Overlays,
    POPOVER_EDGE_MARGIN, POPOVER_GAP, Placement, icon, place, place_popover,
};

/// Document identity from the frame that created the listener.
#[derive(Clone)]
pub(super) struct CodeToolbarTarget {
    block_id: SharedString,
    doc_id: SharedString,
    generation: u64,
    menu_open_seq: Option<u64>,
}

impl CodeToolbarTarget {
    pub(super) fn new(overlays: &Overlays, scene: &OverlayScene<'_>, block_id: &str) -> Self {
        Self {
            block_id: block_id.to_owned().into(),
            doc_id: scene.snapshot.doc_id.clone().into(),
            generation: overlays.reset_generation,
            menu_open_seq: None,
        }
    }

    pub(super) fn element_id(&self, name: &'static str) -> ElementId {
        (
            ElementId::from((name, self.generation)),
            self.block_id.clone(),
        )
            .into()
    }

    pub(super) fn on_click<V: OverlayHost>(
        &self,
        cx: &Context<V>,
        event: OverlayEvent,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let target = self.clone();
        cx.listener(move |view, _: &ClickEvent, window, cx| {
            let current = match target.menu_open_seq {
                Some(open_seq) => view.code_menu_target_is_current(
                    target.generation,
                    &target.doc_id,
                    &target.block_id,
                    open_seq,
                ),
                None => view.code_toolbar_target_is_current(
                    target.generation,
                    &target.doc_id,
                    &target.block_id,
                ),
            };
            if current {
                view.dispatch_overlay(event.clone(), window, cx);
            }
        })
    }
}

fn toggle_switch(on: bool, palette: &Palette) -> AnyElement {
    let track_bg = if on { palette.brand } else { palette.border };
    let knob_x = if on { 14.0 } else { 2.0 };
    div()
        .relative()
        .flex_none()
        .w(px(28.0))
        .h(px(16.0))
        .rounded(px(8.0))
        .bg(track_bg)
        .child(
            div()
                .absolute()
                .left(px(knob_x))
                .top(px(2.0))
                .w(px(12.0))
                .h(px(12.0))
                .rounded(px(6.0))
                .bg(palette.on_accent),
        )
        .into_any_element()
}

impl Overlays {
    pub(crate) fn render_code_more_menu<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        _window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let menu = self.code_more_menu.as_mut()?;
        menu.rect = None;
        let progress = menu.presence.progress(now_ms);
        if menu.presence.closing && progress <= 0.0 {
            return None;
        }
        let interactive = !menu.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };

        let block_id = menu.block_id.clone();
        let open_seq = menu.open_seq;
        let node = scene.snapshot.block(&block_id)?;
        let (code_wrap, code_line_number) = match &node.content {
            BlockContent::Code { wrap, .. } => (
                *wrap,
                node.props
                    .get("prop:lineNumber")
                    .and_then(|v| v.as_bool())
                    .unwrap_or_else(|| {
                        resolve_code_line_number_default(
                            scene.default_code_line_numbers,
                            scene.form_factor,
                        )
                    }),
            ),
            _ => return None,
        };

        let touch = scene.is_touch || scene.form_factor != FormFactor::Desktop;
        let desktop_edits = !touch && !scene.page_readonly;
        let row_h = if touch { 44.0 } else { 30.0 };
        let pad = 4.0;
        let mut content_h = 2.0 * row_h;
        if !scene.page_readonly {
            content_h += row_h;
        }
        if desktop_edits {
            content_h += 3.0 * row_h + 18.0;
        }
        let height = content_h + 2.0 * pad + 2.0;

        // Align the menu's right edge with the trigger.
        let trigger = menu.anchor_screen;
        let mut anchor = trigger;
        anchor.x = trigger.right() - CODE_MORE_MENU_WIDTH;
        let placed = place_popover(
            anchor,
            (CODE_MORE_MENU_WIDTH, height),
            scene.popover_viewport(),
            if touch {
                Placement::AboveStart
            } else {
                Placement::BelowStart
            },
            POPOVER_GAP,
            POPOVER_EDGE_MARGIN,
        );
        menu.rect = Some(placed.rect);

        let mut target = CodeToolbarTarget::new(self, scene, &block_id);
        target.menu_open_seq = Some(open_seq);
        let hover_bg = palette.hover;
        let err_bg = palette.error_background;
        let err_fg = palette.error;
        let make_row = |suffix: &'static str,
                        glyph: &'static str,
                        label: &'static str,
                        toggle: Option<bool>,
                        action: CodeMoreActionKind,
                        cx: &mut Context<V>| {
            let event = OverlayEvent::CodeMoreAction {
                block_id: block_id.clone(),
                action,
            };
            let mut row = div()
                .id((suffix, open_seq))
                .h(px(row_h))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(13.0))
                .whitespace_nowrap()
                .text_color(palette.text_primary)
                .child(icon(glyph, 16.0, palette.icon))
                .child(label)
                .snapshot(
                    format_args!("overlay.code_more_menu.{suffix}"),
                    Some("overlay.code_more_menu"),
                )
                .snapshot_text(label);
            if let Some(on) = toggle {
                row = row
                    .child(div().flex_1())
                    .child(toggle_switch(on, palette))
                    .snapshot_focused(on);
            }
            if interactive {
                row = row
                    .cursor_pointer()
                    .hover(move |style| {
                        if suffix == "delete" {
                            style.bg(err_bg).text_color(err_fg)
                        } else {
                            style.bg(hover_bg)
                        }
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(target.on_click(cx, event));
            }
            row
        };

        let mut root = place(placed.rect)
            .id(("code-more-menu", target.generation))
            .flex()
            .flex_col()
            .p(px(pad))
            .rounded(px(TOOLBAR_CHROME_RADIUS))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
            .opacity(progress)
            .snapshot("overlay.code_more_menu", Some("root.canvas"))
            .snapshot_focused(interactive);
        let divider = || div().h(px(1.0)).my(px(4.0)).bg(palette.divider);
        if desktop_edits {
            let wrap_icon = if code_wrap {
                "CancelWrapIcon"
            } else {
                "WrapIcon"
            };
            root = root
                .child(make_row(
                    "wrap",
                    wrap_icon,
                    if code_wrap { "Cancel wrap" } else { "Wrap" },
                    Some(code_wrap),
                    CodeMoreActionKind::Wrap,
                    cx,
                ))
                .child(make_row(
                    "line_number",
                    "NumberedListIcon",
                    if code_line_number {
                        "Cancel line number"
                    } else {
                        "Line number"
                    },
                    Some(code_line_number),
                    CodeMoreActionKind::LineNumber,
                    cx,
                ))
                .child(divider());
        }

        let generation = target.generation;
        let doc_id = &scene.snapshot.doc_id;
        root = root
            .child(make_row(
                "copy_markdown",
                ui_tokens::icons::EXPORT_TO_MARKDOWN.name,
                "Copy as Markdown",
                None,
                CodeMoreActionKind::CopyMarkdown {
                    generation,
                    doc_id: doc_id.clone(),
                },
                cx,
            ))
            .child(make_row(
                "copy_block_link",
                "LinkIcon",
                "Copy link to block",
                None,
                CodeMoreActionKind::CopyLink {
                    generation,
                    doc_id: doc_id.clone(),
                },
                cx,
            ));

        if !scene.page_readonly {
            root = root.child(make_row(
                "duplicate",
                "DuplicateIcon",
                "Duplicate",
                None,
                CodeMoreActionKind::Duplicate,
                cx,
            ));
        }
        if desktop_edits {
            root = root.child(divider()).child(make_row(
                "delete",
                "DeleteIcon",
                "Delete",
                None,
                CodeMoreActionKind::Delete,
                cx,
            ));
        }

        if interactive {
            let trigger_in_window = OverlayScene::rect_to_window(trigger, scene.pane_origin);
            root = root.occlude().on_mouse_down_out(cx.listener(
                move |view, event: &MouseDownEvent, window, cx| {
                    let x = event.position.x.into();
                    let y = event.position.y.into();
                    if !trigger_in_window.contains(x, y) {
                        view.dispatch_overlay(OverlayEvent::CloseCodeMoreMenu, window, cx);
                    }
                },
            ));
        }
        Some(root.into_any_element())
    }
}
