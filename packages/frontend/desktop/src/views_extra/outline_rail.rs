//! Heading shortcuts on the right edge of a Page pane.

use std::rc::Rc;

use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, AppContext as _, BoxShadow, Context, ElementId, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString,
    StatefulInteractiveElement, Styled, ViewElement, Window, div, hsla,
    prelude::FluentBuilder as _, px, svg,
};
use ui_kit::VirtualList;
use ui_tokens::ThemeMode;

use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DesktopDocStore, OutlineHeading},
    split_view::{DocViewMode, PaneId},
    workbench::DesktopShellView,
};

const ROW_HEIGHT: f32 = 24.0;
/// Space of one tick while all ticks fit (`flex: 1 1 16px` in Web).
const TICK_HEIGHT: f32 = 16.0;
/// Smallest tick space: ticks shrink to their own height before the rail clips them.
const TICK_MIN_HEIGHT: f32 = 2.0;
const PANEL_PADDING: f32 = 8.0;
/// Height of the panel header: 6 px padding around a 20 px line (`.outline-viewer-header`).
const HEADER_HEIGHT: f32 = 32.0;
/// Side of the `Open in sidebar` button: a 16 px icon in 2 px padding.
const OPEN_BUTTON_SIZE: f32 = 20.0;
const PANEL_WIDTH: f32 = 200.0;
/// Rows mounted above and below the visible part of the heading list.
const OVERSCAN_ROWS: f32 = 2.0;
/// Width of the tick column, equal to the active tick.
const RAIL_WIDTH: f32 = 24.0;
/// Width of a tick that is not active.
const TICK_WIDTH: f32 = 20.0;
/// Distance from the pane edge to the tick column (`right: 22px` in Web).
const RAIL_INSET: f32 = 22.0;
/// Distance from the top of the pane body to the rail (`top: 256px - 52px` in Web).
const RAIL_TOP: f32 = 204.0;
/// Space that the rail keeps free below it (`max-height: calc(100% - 204px - 76px)` in Web).
const RAIL_BOTTOM: f32 = 76.0;
/// Distance that the open panel moves away from the ticks (`translateX(-10px)` in Web).
const PANEL_SHIFT: f32 = 10.0;
/// Panes at or below this width show no outline rail (`width <= 640px` in Web).
pub(super) const HIDDEN_MAX_PANE_WIDTH: f32 = 640.0;

pub(crate) fn render_outline_rail(
    pane: PaneId,
    doc: &str,
    store: &DesktopDocStore,
    width: f32,
    height: f32,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> Option<impl IntoElement + use<>> {
    if width <= HIDDEN_MAX_PANE_WIDTH
        || height - RAIL_TOP - RAIL_BOTTOM < HEADER_HEIGHT + ROW_HEIGHT + 2.0 * PANEL_PADDING + 2.0
        || store.get_doc(doc).is_none()
    {
        return None;
    }
    Some(ViewElement::new(OutlineRail {
        shell: cx.entity(),
        workspace: store.active_workspace().id.clone(),
        pane,
        doc: doc.to_owned(),
        height: height - RAIL_TOP - RAIL_BOTTOM,
        palette,
    }))
}

#[derive(Default)]
struct OutlineCache {
    workspace: String,
    doc: String,
    rev: Option<u64>,
    headings: Rc<[OutlineHeading]>,
}

struct OutlineRail {
    shell: Entity<DesktopShellView>,
    workspace: String,
    pane: PaneId,
    doc: String,
    /// Maximum height of the rail and of its open panel.
    height: f32,
    palette: DesktopPalette,
}

impl RenderOnce for OutlineRail {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let cache = window.use_keyed_state(
            ElementId::NamedInteger(
                SharedString::new_static("outline-rail-cache"),
                ui::hash(&(&self.workspace, self.pane, &self.doc)),
            ),
            app,
            |_, _| OutlineCache::default(),
        );
        let doc_rev = self
            .shell
            .read(app)
            .state
            .store
            .get_doc(&self.doc)
            .map(|entry| entry.revision);
        let headings = {
            let cached = cache.read(app);
            if doc_rev.is_some()
                && cached.workspace == self.workspace
                && cached.doc == self.doc
                && cached.rev == doc_rev
            {
                Rc::clone(&cached.headings)
            } else {
                let shell = &self.shell;
                let doc = &self.doc;
                cache.update(app, |cache, cx| {
                    let store = &shell.read(cx).state.store;
                    store.sync_outline_headings(
                        doc,
                        &mut cache.workspace,
                        &mut cache.doc,
                        &mut cache.rev,
                        &mut cache.headings,
                    );
                    Rc::clone(&cache.headings)
                })
            }
        };
        // Like BlockSuite's outline viewer, a page without headings shows no rail, even with
        // a title.
        if headings.is_empty() {
            return ui::Empty.into_any_element();
        }
        let shell = self.shell.read(app);
        // A titled page lists its title first, as the root entry.
        let title = shell.state.store.get_doc(&self.doc).and_then(|entry| {
            let text = entry.meta.title.trim();
            let root = entry.snapshot.root.as_ref()?;
            (!text.is_empty()).then(|| (root.id.clone(), SharedString::from(text.to_owned())))
        });
        let first_heading = usize::from(title.is_some());
        let count = first_heading + headings.len();
        let active = match shell
            .editor_host()
            .active_outline_heading(self.pane, &self.doc, app)
        {
            None => title.is_some().then_some(0),
            Some(id) => headings
                .iter()
                .position(|heading| heading.block_id == id)
                .map(|index| first_heading + index),
        };
        let colors = RailColors::new(shell.state.theme);
        let toc_title = Key::ShellMenuOutline.t(shell.state.locale());
        let open_tooltip = Key::CollabSurfacesOpenInSidebar.t(shell.state.locale());

        let list = VirtualList::fixed(count, ROW_HEIGHT);
        let list_height = list
            .total_height()
            .min(self.height - HEADER_HEIGHT - 2.0 * PANEL_PADDING - 2.0);
        let max_scroll = list.total_height() - list_height;
        let scroll = window.use_keyed_state(
            ElementId::NamedInteger(
                SharedString::new_static("outline-rail-scroll"),
                ui::hash(&(&self.workspace, self.pane, &self.doc)),
            ),
            app,
            |_, _| 0.0_f32,
        );
        let key = ElementId::NamedInteger(
            SharedString::new_static("outline-rail"),
            ui::hash(&(&self.workspace, self.pane, &self.doc)),
        );
        let hovered = window.use_keyed_state(key.clone(), app, |_, _| false);
        let expanded = *hovered.read(app);
        let palette = self.palette;
        let mut rail = div()
            .id(key)
            .occlude()
            .snapshot(ui::snap_id!("desktop.outline.rail.{}", self.pane), None)
            .flex()
            .items_start();
        // Opening the panel centers the active entry in the list, as `scrollIntoView` does in
        // Web. While the panel stays open, only the wheel moves the list.
        let reveal = active.map(|index| (index as f32 + 0.5) * ROW_HEIGHT - list_height / 2.0);
        let reveal_scroll = scroll.clone();
        let collapse = hovered.clone();
        rail.interactivity().on_hover(move |inside, _, app| {
            if *inside
                && !*hovered.read(app)
                && let Some(reveal) = reveal
            {
                reveal_scroll.update(app, |offset, _| {
                    *offset = ScrollAxis::new(reveal, max_scroll).offset;
                });
            }
            hovered.update(app, |hovered, cx| {
                *hovered = *inside;
                cx.notify();
            });
        });
        rail.interactivity()
            .hover_listener_mode(ui::HoverListenerMode::InputModalityIndependent);

        let content = if expanded {
            let panel = div()
                .id(ElementId::NamedInteger(
                    SharedString::new_static("outline-rail-panel"),
                    self.pane,
                ))
                .snapshot(
                    ui::snap_id!("desktop.outline.rail.panel.{}", self.pane),
                    None,
                )
                .w(px(PANEL_WIDTH))
                .p(px(PANEL_PADDING))
                .pr(px(PANEL_PADDING / 2.0))
                .flex()
                .flex_col()
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_elevated)
                .shadow(
                    [BoxShadow::new(px(0.0), px(6.0), hsla(0.0, 0.0, 0.0, 0.14))
                        .blur_radius(px(16.0))]
                    .into_iter()
                    .collect(),
                );

            let stored_offset = *scroll.read(app);
            let offset = ScrollAxis::new(stored_offset, max_scroll).offset;
            if offset != stored_offset {
                scroll.update(app, |stored_offset, _| *stored_offset = offset);
            }
            let slice = list.window(list_height, offset, OVERSCAN_ROWS * ROW_HEIGHT);
            let mut rows = div()
                .relative()
                .top(px(slice.leading_spacer - offset))
                .flex()
                .flex_col()
                .w_full();
            for index in slice.visible_range {
                let (block, target, text, indent) = match (index.checked_sub(first_heading), &title)
                {
                    (None, Some((root, text))) => (root.clone(), None, text.clone(), 0),
                    (None, None) => continue,
                    (Some(heading), _) => {
                        let heading = &headings[heading];
                        (
                            heading.block_id.clone(),
                            Some(heading.block_id.clone()),
                            SharedString::from(heading.text.clone()),
                            heading.level.saturating_sub(1),
                        )
                    }
                };
                let is_active = active == Some(index);
                let shell = self.shell.clone();
                let workspace = self.workspace.clone();
                let doc = self.doc.clone();
                let pane = self.pane;
                let mut row = super::button(
                    ElementId::NamedInteger(
                        SharedString::new_static("outline-rail-heading"),
                        ui::hash(&(pane, block.as_str())),
                    ),
                    "",
                    palette,
                    true,
                )
                .snapshot(
                    ui::snap_id!("desktop.outline.rail.heading.{pane}.{block}"),
                    None,
                )
                .snapshot_focused(is_active)
                .h(px(ROW_HEIGHT))
                .min_h(px(ROW_HEIGHT))
                .w_full()
                .pl(px(6.0 + 10.0 * f32::from(indent)))
                .font_weight(FontWeight::SEMIBOLD)
                .when(is_active, |row| row.text_color(colors.active_text))
                .child(div().min_w_0().truncate().child(text))
                .on_click(move |_, _, app| {
                    shell.update(app, |shell, cx| {
                        if shell.state.store.active_workspace().id != workspace {
                            return;
                        }
                        let Some(index) = shell.state.split.panes.iter().position(|p| {
                            p.id == pane
                                && p.active_mode() == DocViewMode::Page
                                && p.active_route().doc_id() == Some(doc.as_str())
                        }) else {
                            return;
                        };
                        if let Some(editor) = shell.editor_host().pane_entity(pane) {
                            shell.state.split.focus_pane(index);
                            editor.update(cx, |view, cx| {
                                view.reveal_outline_heading(target.clone(), cx);
                            });
                            cx.notify();
                        }
                    });
                });
                row.style().justify_content = Some(ui::JustifyContent::FlexStart);
                rows = rows.child(row);
            }
            let panel = panel
                .child(self.header(collapse, colors, toc_title, open_tooltip))
                .child(
                    div()
                        .id(ElementId::NamedInteger(
                            SharedString::new_static("outline-rail-list"),
                            self.pane,
                        ))
                        .h(px(list_height))
                        .w_full()
                        .overflow_hidden()
                        .on_scroll(move |event, _, app| {
                            scroll.update(app, |offset, cx| {
                                let (_, dy) = wheel_delta(event, 0.0);
                                let mut axis = ScrollAxis::new(*offset, max_scroll);
                                if axis.apply(dy) {
                                    *offset = axis.offset;
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            });
                        })
                        .child(rows),
                );
            div()
                .flex()
                .items_start()
                .child(panel)
                .child(div().w(px(PANEL_SHIFT)))
        } else {
            let mut ticks = div().w(px(RAIL_WIDTH)).flex().flex_col();
            ticks.style().align_items = Some(ui::AlignItems::FlexEnd);
            let (pitch, shown) = tick_layout(count, self.height);
            let pane = self.pane;
            ticks.children((0..shown).map(|index| {
                let is_active = active == Some(index);
                let tick = div()
                    .w(px(if is_active { RAIL_WIDTH } else { TICK_WIDTH }))
                    .h(px(2.0))
                    .rounded(px(1.0))
                    .bg(if is_active {
                        colors.active_tick
                    } else {
                        colors.tick
                    })
                    .when(is_active, |tick| {
                        tick.snapshot(ui::snap_id!("desktop.outline.rail.tick.{pane}"), None)
                    });
                div().h(px(pitch)).flex().items_center().child(tick)
            }))
        };

        div()
            .absolute()
            .top(px(RAIL_TOP))
            .right(px(RAIL_INSET))
            .child(rail.child(content))
            .into_any_element()
    }
}

impl OutlineRail {
    /// `Table of Contents` and the `Open in sidebar` button above the heading list. The
    /// button collapses the panel and opens the Outline tab of the right sidebar for this
    /// pane, which hides the rail.
    fn header(
        &self,
        hovered: Entity<bool>,
        colors: RailColors,
        toc_title: &'static str,
        open_tooltip: &'static str,
    ) -> impl IntoElement + use<> {
        let palette = self.palette;
        let shell = self.shell.clone();
        let workspace = self.workspace.clone();
        let pane = self.pane;
        let mut open = div()
            .id(ElementId::NamedInteger(
                SharedString::new_static("outline-rail-open"),
                ui::hash(&pane),
            ))
            .snapshot(ui::snap_id!("desktop.outline.rail.open.{pane}"), None)
            .size(px(OPEN_BUTTON_SIZE))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_color))
            .on_click(move |_, _, app| {
                hovered.update(app, |hovered, _| *hovered = false);
                shell.update(app, |shell, cx| {
                    if shell.state.store.active_workspace().id != workspace {
                        return;
                    }
                    let Some(index) = shell.state.split.panes.iter().position(|p| p.id == pane)
                    else {
                        return;
                    };
                    shell.state.split.focus_pane(index);
                    shell.state.inspector_tab = Some(crate::DocInspectorTab::Outline);
                    cx.notify();
                });
            })
            .child(
                svg()
                    .data(ui_tokens::icons::TOC.svg.as_bytes())
                    .size(px(OPEN_BUTTON_SIZE - 4.0))
                    .text_color(colors.icon),
            );
        open.interactivity()
            .tooltip(move |_, app| app.new(|_| OpenTooltip(palette, open_tooltip)).into());
        div()
            .h(px(HEADER_HEIGHT))
            .w_full()
            .flex_shrink(0.0)
            .p(px(6.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .line_height(px(20.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .child(toc_title),
            )
            .child(open)
    }
}

struct OpenTooltip(DesktopPalette, &'static str);

impl ui::Render for OpenTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .bg(self.0.bg_elevated)
            .text_color(self.0.text_primary)
            .text_size(px(12.0))
            .child(self.1)
    }
}

/// Space of each tick and the number of ticks that fit in `height`. Ticks keep 16 px each
/// while they fit, then shrink alike down to their own 2 px height, and the rail clips the
/// rest, as the `flex: 1 1 16px` ticks do in Web. The count compares against the 2 px floor,
/// so the rounding of `height / count` never drops a tick that fits.
fn tick_layout(count: usize, height: f32) -> (f32, usize) {
    if count == 0 {
        return (TICK_HEIGHT, 0);
    }
    let pitch = (height / count as f32).clamp(TICK_MIN_HEIGHT, TICK_HEIGHT);
    let shown = ((height / TICK_MIN_HEIGHT).floor() as usize).min(count);
    (pitch, shown)
}

const TICK_TOKEN: &str = "--affine-black-10";
const ACTIVE_TEXT_TOKEN: &str = "--affine-v2-text-emphasis";
const ICON_TOKEN: &str = "--affine-icon-color";

/// Theme colors of the rail that the desktop palette does not carry.
#[derive(Clone, Copy)]
struct RailColors {
    /// `--affine-black-10`
    tick: Hsla,
    /// `--affine-text-primary-color`
    active_tick: Hsla,
    /// `text/emphasis`, the color of the active entry in the panel.
    active_text: Hsla,
    /// `--affine-icon-color`, the `Open in sidebar` icon.
    icon: Hsla,
}

impl RailColors {
    fn new(mode: ThemeMode) -> Self {
        let tokens = crate::theme_tokens_for(mode);
        let color = |name, fallback| crate::rgba_to_hsla(tokens.color(name).unwrap_or(fallback));
        Self {
            tick: color(TICK_TOKEN, tokens.border),
            active_tick: crate::rgba_to_hsla(tokens.text_primary),
            active_text: color(ACTIVE_TEXT_TOKEN, tokens.text_emphasis),
            icon: color(ICON_TOKEN, tokens.text_secondary),
        }
    }
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]
    use affine_store::directory::DocMode;
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{
        AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
        HeadlessWindow, PlatformInput, Window, WindowBounds, WindowHandle, WindowOptions, point,
        px, size,
    };
    use ui_tokens::ThemeMode;

    use super::{ACTIVE_TEXT_TOKEN, ICON_TOKEN, RAIL_BOTTOM, TICK_HEIGHT, TICK_TOKEN, tick_layout};
    use crate::{
        DesktopAppState, DesktopShellView, DocInspectorTab, register_desktop_fonts,
        split_view::PaneId,
    };

    const HEIGHT: f32 = 800.0;

    struct Shell {
        app: ApplicationHandle,
        handle: WindowHandle<DesktopShellView>,
        window: HeadlessWindow,
    }

    impl Shell {
        fn new(width: u32, state: DesktopAppState) -> Self {
            let platform = HeadlessPlatform::new(width, HEIGHT as u32, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).unwrap();
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(HEIGHT)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .unwrap()
            });
            let window = platform.windows().into_iter().next().unwrap();
            window.request_frame();
            Self {
                app,
                handle,
                window,
            }
        }

        fn update<T>(
            &self,
            f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
        ) -> T {
            self.app.update(|cx| self.handle.update(cx, f).unwrap())
        }

        fn element(&self, id: &str) -> Option<ui::DebugElementSnapshot> {
            self.update(|_, window, _| window.frame_snapshot().elements.get(id).cloned())
        }

        fn center(&self, id: &str) -> (f32, f32) {
            let b = self.element(id).unwrap_or_else(|| panic!("{id}")).bounds;
            (b.x + b.width / 2.0, b.y + b.height / 2.0)
        }

        fn click(&self, id: &str) {
            let (x, y) = self.center(id);
            self.window.simulate_click(point(px(x), px(y)));
            self.window.request_frame();
        }

        fn hover(&self, x: f32, y: f32) {
            self.window
                .dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: point(px(x), px(y)),
                    ..Default::default()
                }));
            self.window.request_frame();
        }

        fn scroll(&self, x: f32, y: f32, delta: f32) {
            self.window
                .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                    position: point(px(x), px(y)),
                    delta: ui::ScrollDelta::Pixels(point(px(0.0), px(delta))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            self.window.request_frame();
        }

        /// Scrolls the page of the pane at `index`, left of its outline rail.
        fn scroll_page(&self, index: usize, delta: f32) {
            let pane = self
                .element(&format!("desktop.pane.{index}"))
                .unwrap()
                .bounds;
            self.scroll(pane.x + pane.width / 3.0, pane.y + 400.0, delta);
        }

        fn active_heading(&self, pane: PaneId, doc: &str) -> Option<String> {
            self.update(|shell, _, cx| {
                shell
                    .editor_host()
                    .active_outline_heading(pane, doc, cx)
                    .map(str::to_owned)
            })
        }

        /// Index of the 24 x 2 px active tick in the collapsed rail of `pane`.
        fn active_tick(&self, pane: PaneId, count: usize) -> Option<usize> {
            let tick = self.element(&format!("desktop.outline.rail.tick.{pane}"))?;
            assert_eq!((tick.bounds.width, tick.bounds.height), (24.0, 2.0));
            let rail = self
                .element(&format!("desktop.outline.rail.{pane}"))
                .unwrap()
                .bounds;
            let (pitch, _) = tick_layout(count, rail.height.max(TICK_HEIGHT));
            Some(((tick.bounds.y - rail.y) / pitch) as usize)
        }

        fn focused_rows(&self, pane: PaneId) -> Vec<String> {
            let prefix = format!("desktop.outline.rail.heading.{pane}.");
            self.update(|_, window, _| {
                let mut rows: Vec<String> = window
                    .frame_snapshot()
                    .elements
                    .iter()
                    .filter_map(|(_, row)| {
                        let rest = row.local_id().strip_prefix(prefix.as_str())?;
                        row.focused.then(|| rest.to_owned())
                    })
                    .collect();
                rows.sort();
                rows
            })
        }
    }

    /// Creates a page with `lines` intro paragraphs, then `sections` H2 headings
    /// `<doc>-h<i>`, each followed by `lines` paragraphs.
    fn add_sections(
        state: &mut DesktopAppState,
        title: &str,
        sections: usize,
        lines: usize,
    ) -> (String, Vec<String>) {
        let doc = state.store.create_doc(title, DocMode::Page, None, 10);
        let entry = state.store.docs.get_mut(&doc).unwrap();
        let ids: Vec<String> = (0..sections).map(|i| format!("{doc}-h{i}")).collect();
        let paragraphs = |owner: &str| -> Vec<_> {
            (0..lines)
                .map(|line| {
                    (
                        format!("{owner}-p{line}"),
                        ParagraphType::Text,
                        format!("Line {line} of {owner}."),
                    )
                })
                .collect()
        };
        let mut blocks = paragraphs(&format!("{doc}-intro"));
        for (i, id) in ids.iter().enumerate() {
            blocks.push((id.clone(), ParagraphType::H2, format!("Section {i}")));
            blocks.extend(paragraphs(id));
        }
        entry
            .session
            .structural_edit(100, |page| {
                for (now, (id, paragraph_type, text)) in (101..).zip(blocks) {
                    page.add_block(
                        id,
                        BlockSpec::Paragraph {
                            paragraph_type,
                            text,
                        },
                        Some(&entry.note_id),
                        None,
                        now,
                    )?;
                }
                Ok(())
            })
            .unwrap();
        entry.snapshot = entry.session.read_page_snapshot().unwrap();
        entry.revision = entry.session.revision();
        (doc, ids)
    }

    fn root_id(state: &DesktopAppState, doc: &str) -> String {
        state.store.docs[doc]
            .snapshot
            .root
            .as_ref()
            .unwrap()
            .id
            .clone()
    }

    #[test]
    fn rail_color_tokens_exist_in_both_themes() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let tokens = crate::theme_tokens_for(mode);
            for name in [TICK_TOKEN, ACTIVE_TEXT_TOKEN, ICON_TOKEN] {
                assert!(tokens.color(name).is_some(), "{name} in {mode:?}");
            }
        }
    }

    #[test]
    fn tick_layout_keeps_16_pixel_ticks_then_shrinks_them_to_2_pixels_and_clips() {
        for (count, height, expected) in [
            (4, 400.0, (16.0, 4)),
            (25, 400.0, (16.0, 25)),
            (50, 400.0, (8.0, 50)),
            (512, 400.0, (2.0, 200)),
            (45, 400.0, (400.0_f32 / 45.0_f32, 45)),
            (50, 428.0, (428.0_f32 / 50.0_f32, 50)),
            (0, 400.0, (TICK_HEIGHT, 0)),
        ] {
            assert_eq!(tick_layout(count, height), expected, "{count} ticks");
        }
    }

    #[test]
    fn the_last_of_50_entries_keeps_its_tick_after_its_row_reveals_it() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let (doc, ids) = add_sections(&mut state, "Outline", 49, 2);
        state.open_doc_in_active_pane(&doc);
        let pane = state.split.active().id;
        let app = Shell::new(1280, state);
        let rail = format!("desktop.outline.rail.{pane}");
        // The rail reaches down to 76 px above the pane bottom: 428 px, where `428 / 50`
        // rounds up.
        let top = app.element(&rail).unwrap().bounds.y;
        let body = app.element("desktop.pane.0").unwrap().bounds;
        assert_eq!(body.y + body.height - RAIL_BOTTOM - top, 428.0);
        let (x, y) = app.center(&rail);
        app.hover(x, y);
        let panel = app
            .element(&format!("desktop.outline.rail.panel.{pane}"))
            .unwrap()
            .bounds;
        app.scroll(
            panel.x + panel.width / 2.0,
            panel.y + panel.height / 2.0,
            -1.0e6,
        );
        app.click(&format!("desktop.outline.rail.heading.{pane}.{}", ids[48]));
        assert_eq!(
            app.active_heading(pane, &doc).as_deref(),
            Some(ids[48].as_str())
        );
        app.hover(1.0, 1.0);
        assert!(
            app.element(&format!("desktop.outline.rail.panel.{pane}"))
                .is_none()
        );
        assert_eq!(app.active_tick(pane, 50), Some(49));
    }

    #[test]
    fn open_in_sidebar_focuses_its_pane_and_hands_the_outline_to_the_sidebar() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let (doc, _) = add_sections(&mut state, "Outline", 60, 2);
        state.open_doc_in_active_pane(&doc);
        state.open_doc_in_split(&doc);
        let panes: Vec<PaneId> = state.split.panes.iter().map(|pane| pane.id).collect();
        assert_eq!(panes.len(), 2);
        let active = state.split.active_pane;
        let target = 1 - active;
        let pane = panes[target];
        let app = Shell::new(2200, state);
        let (x, y) = app.center(&format!("desktop.outline.rail.{pane}"));
        app.hover(x, y);
        let panel = app
            .element(&format!("desktop.outline.rail.panel.{pane}"))
            .unwrap()
            .bounds;
        let body = app
            .element(&format!("desktop.pane.{target}"))
            .unwrap()
            .bounds;
        assert!(
            panel.y + panel.height <= body.y + body.height - RAIL_BOTTOM + 0.01,
            "panel {panel:?} in pane {body:?}"
        );
        let open = app
            .element(&format!("desktop.outline.rail.open.{pane}"))
            .unwrap()
            .bounds;
        assert_eq!((open.width, open.height), (20.0, 20.0));
        // 1 px border, 8 px panel padding, 6 px header padding.
        assert_eq!(open.y - panel.y, 15.0);

        app.click(&format!("desktop.outline.rail.open.{pane}"));
        app.update(|shell, _, _| {
            assert_eq!(shell.state.split.active_pane, target);
            assert_eq!(shell.state.inspector_tab, Some(DocInspectorTab::Outline));
        });
        for pane in &panes {
            assert!(
                app.element(&format!("desktop.outline.rail.{pane}"))
                    .is_none()
            );
        }

        app.update(|shell, _, cx| {
            shell.state.inspector_tab = None;
            cx.notify();
        });
        app.window.request_frame();
        assert!(
            app.element(&format!("desktop.outline.rail.{pane}"))
                .is_some()
        );
        assert!(
            app.element(&format!("desktop.outline.rail.panel.{pane}"))
                .is_none()
        );
        assert!(
            app.element(&format!("desktop.outline.rail.tick.{pane}"))
                .is_some()
        );
    }

    #[test]
    fn split_panes_of_one_page_track_their_own_active_heading() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let (doc, ids) = add_sections(&mut state, "Outline", 8, 30);
        state.open_doc_in_active_pane(&doc);
        state.open_doc_in_split(&doc);
        let panes: Vec<PaneId> = state.split.panes.iter().map(|pane| pane.id).collect();
        assert_eq!(panes.len(), 2);
        let app = Shell::new(2200, state);
        let count = ids.len() + 1;
        for pane in &panes {
            assert_eq!(
                app.active_heading(*pane, &doc),
                None,
                "pane {pane} at the top"
            );
            assert_eq!(
                app.active_tick(*pane, count),
                Some(0),
                "title tick of {pane}"
            );
        }

        app.scroll_page(0, -3000.0);
        let left = app.active_heading(panes[0], &doc).expect("left heading");
        let left_index = ids.iter().position(|id| *id == left).unwrap();
        assert!(left_index > 0, "{left}");
        assert_eq!(app.active_tick(panes[0], count), Some(left_index + 1));
        assert_eq!(app.active_heading(panes[1], &doc), None);
        assert_eq!(app.active_tick(panes[1], count), Some(0));

        app.scroll_page(1, -1200.0);
        let right = app.active_heading(panes[1], &doc).expect("right heading");
        assert_ne!(right, left);
        let right_index = ids.iter().position(|id| *id == right).unwrap();
        assert_eq!(app.active_tick(panes[1], count), Some(right_index + 1));
        assert_eq!(app.active_heading(panes[0], &doc), Some(left));
    }

    #[test]
    fn outline_rows_reveal_their_heading_or_the_page_top_and_mark_it_active() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let (doc, ids) = add_sections(&mut state, "Outline", 6, 30);
        state.open_doc_in_active_pane(&doc);
        let root = root_id(&state, &doc);
        let pane = state.split.active().id;
        let app = Shell::new(1280, state);
        let row = |id: &str| format!("desktop.outline.rail.heading.{pane}.{id}");
        let (x, y) = app.center(&format!("desktop.outline.rail.{pane}"));
        app.hover(x, y);
        assert_eq!(app.focused_rows(pane), vec![root.clone()]);

        app.click(&row(&ids[4]));
        assert_eq!(
            app.active_heading(pane, &doc).as_deref(),
            Some(ids[4].as_str())
        );
        assert_eq!(app.focused_rows(pane), vec![ids[4].clone()]);
        assert!(app.element(&format!("page.block.{}", ids[4])).is_some());

        app.click(&row(&root));
        assert_eq!(app.active_heading(pane, &doc), None);
        assert_eq!(app.focused_rows(pane), vec![root]);
        assert!(app.element("page.title_block").is_some());
    }

    #[test]
    fn opening_the_panel_centers_the_active_row_and_the_wheel_moves_it_freely() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let (doc, ids) = add_sections(&mut state, "Outline", 60, 2);
        state.open_doc_in_active_pane(&doc);
        let pane = state.split.active().id;
        let app = Shell::new(1280, state);
        app.scroll_page(0, -1.0e6);
        let active = app.active_heading(pane, &doc).expect("heading at the end");
        let row = format!("desktop.outline.rail.heading.{pane}.{active}");
        assert!(app.element(&row).is_none());

        let (x, y) = app.center(&format!("desktop.outline.rail.{pane}"));
        app.hover(x, y);
        let panel = app
            .element(&format!("desktop.outline.rail.panel.{pane}"))
            .unwrap()
            .bounds;
        let shown = app
            .element(&row)
            .expect("active row in the open panel")
            .bounds;
        assert!(shown.y >= panel.y && shown.y + shown.height <= panel.y + panel.height);
        assert_eq!(app.focused_rows(pane), vec![active.clone()]);

        // The wheel scrolls the open list away from the active row and the list stays there.
        let (px_, py_) = (panel.x + panel.width / 2.0, panel.y + panel.height / 2.0);
        app.scroll(px_, py_, 1.0e6);
        let first = format!("desktop.outline.rail.heading.{pane}.{}", ids[0]);
        assert!(app.element(&first).is_some());
        assert!(app.element(&row).is_none());
        app.hover(px_, py_ + 1.0);
        assert!(
            app.element(&row).is_none(),
            "an open panel keeps its scroll"
        );
    }

    #[test]
    fn outline_rail_needs_a_heading_and_lists_a_nonempty_title_first() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let (titled, titled_ids) = add_sections(&mut state, "Outline", 3, 30);
        let (untitled, untitled_ids) = add_sections(&mut state, "", 3, 30);
        let (bare, _) = add_sections(&mut state, "Only a title", 0, 4);
        assert_eq!(state.store.docs[&untitled].meta.title, "");
        let titled_rows = [vec![root_id(&state, &titled)], titled_ids].concat();
        let pane = state.split.active().id;
        let app = Shell::new(1280, state);
        let rail = format!("desktop.outline.rail.{pane}");
        // Rows, ticks, and the tick of the page top for each page.
        for (doc, rows, top_tick) in [
            (&titled, titled_rows, Some(0)),
            (&untitled, untitled_ids, None),
            (&bare, Vec::new(), None),
        ] {
            app.update(|shell, _, cx| {
                shell.state.open_doc_in_active_pane(doc);
                cx.notify();
            });
            app.hover(1.0, 1.0);
            assert_eq!(
                app.element(&rail).is_some(),
                !rows.is_empty(),
                "rail of {doc}"
            );
            if rows.is_empty() {
                continue;
            }
            assert_eq!(
                app.active_tick(pane, rows.len()),
                top_tick,
                "ticks of {doc}"
            );
            let (x, y) = app.center(&rail);
            app.hover(x, y);
            let prefix = format!("desktop.outline.rail.heading.{pane}.");
            let shown: Vec<String> = app.update(|_, window, _| {
                let snapshot = window.frame_snapshot();
                let mut shown: Vec<_> = snapshot
                    .elements
                    .iter()
                    .filter_map(|(_, row)| {
                        let rest = row.local_id().strip_prefix(prefix.as_str())?;
                        Some((row.bounds.y, rest.to_owned()))
                    })
                    .collect();
                shown.sort_by(|a, b| a.0.total_cmp(&b.0));
                shown.into_iter().map(|(_, id)| id).collect()
            });
            assert_eq!(shown, rows, "rows of {doc}");
        }
    }
}
