use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
};

use super::{
    FrameTitleInput, ReorderList, frame_order_updates, frame_preview, frame_settings,
    write_frame_order,
};
use affine_i18n::Key;
use blocksuite_editor::{
    block_flow::FormFactor,
    edgeless::{
        EdgelessCanvasState, EdgelessRenderInput, PreparedEdgelessScene, PresentationFrame,
        parse_xywh, prepare_edgeless_scene, presentation_frames,
    },
    scroll::{ScrollAxis, wheel_delta},
};
use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, PageSnapshot},
    session::PageDocSession,
};
use playground::{PlaygroundMode, PlaygroundView, edgeless::PRESENTATION_ICON};
use ui::{
    App, Context, Direction, ElementId, Entity, EntityId, FontWeight, InteractiveElement,
    IntoElement, ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled,
    Window, canvas, div, px, svg,
};
use ui_kit::VirtualList;
use ui_tokens::ThemeMode;

use crate::{
    DesktopFlexExt, DesktopPalette, DocViewMode, playground_theme_for, split_view::PaneId,
    views_extra::vertical_scroll, workbench::DesktopShellView,
};

const PRESENT_ID: &str = "desktop.inspector.frame.present";
const EMPTY_ID: &str = "desktop.inspector.frame.empty";
const LIST_ID: &str = "desktop.inspector.frame.list";
/// `var(--light-brand-color, #1e96eb)`: no theme sets the variable, so both themes use the fallback.
const SELECTED_BORDER: u32 = 0x1e96eb;
const PREVIEW_HEIGHT: f32 = 170.0;
const ROW_HEIGHT: f32 = 198.0;
const ROW_STRIDE: f32 = ROW_HEIGHT + 16.0;

/// Everything a frame preview depends on besides the document revision.
#[derive(Clone, PartialEq)]
struct PreviewEnv {
    doc: String,
    theme: ThemeMode,
    scale_factor: u32,
    direction: Direction,
    locale: ui_i18n::Locale,
    fonts: (u64, usize),
    /// Store metadata revision (`store.derived.meta_rev`). Linked document cards read titles
    /// from the directory that `DesktopDirectory::refresh` rebuilds on this revision.
    /// Text edits that leave the revision unchanged reuse the canvas.
    directory: u64,
    /// The editor that supplies titles and media, with its `preview_revisions`.
    editor: Option<(EntityId, (u64, u64))>,
}

/// Frame list and thumbnail scene of one document. The canvas state lives across edits, so an
/// edit lays out only the blocks that it changed. A changed environment starts a new canvas.
#[derive(Default)]
struct PanelState {
    env: Option<PreviewEnv>,
    revision: Option<u64>,
    canvas: EdgelessCanvasState,
    frames: Vec<PresentationFrame>,
    preview: Option<Rc<PreparedEdgelessScene>>,
    scroll: f32,
    viewport_height: Option<f32>,
    title: Option<(String, Entity<FrameTitleInput>)>,
}

impl PanelState {
    fn refresh(
        &mut self,
        doc: &str,
        entry: Option<(u64, &PageSnapshot)>,
        theme: ThemeMode,
        locale: ui_i18n::Locale,
        directory: u64,
        editor: Option<(EntityId, &PlaygroundView)>,
        window: &Window,
    ) {
        let env = PreviewEnv {
            doc: doc.to_owned(),
            theme,
            scale_factor: window.scale_factor().to_bits(),
            direction: window.layout_direction(),
            locale,
            fonts: window.text_system().font_cache_key(),
            directory,
            editor: editor.map(|(id, view)| (id, view.preview_revisions())),
        };
        let revision = entry.map(|(revision, _)| revision);
        if self.env.as_ref() == Some(&env) && self.revision == revision {
            return;
        }
        if self.env.as_ref() != Some(&env) {
            self.canvas = EdgelessCanvasState::new();
            self.env = Some(env);
        }
        self.revision = revision;
        self.frames = entry
            .map(|(_, snapshot)| presentation_frames(snapshot))
            .unwrap_or_default();
        self.preview = entry
            .filter(|_| !self.frames.is_empty())
            .map(|(revision, snapshot)| {
                let theme = playground_theme_for(theme);
                Rc::new(match editor {
                    Some((_, view)) => view.prepare_preview_scene(
                        &mut self.canvas,
                        snapshot,
                        revision,
                        theme,
                        window,
                    ),
                    None => prepare_edgeless_scene(
                        &mut self.canvas,
                        &EdgelessRenderInput {
                            snapshot,
                            doc_rev: revision,
                            env_rev: 0,
                            preview_rev: 0,
                            preedit_nonce: 0,
                            theme,
                            palette: &theme.palette(),
                            page_titles: &BTreeMap::new(),
                            images: &HashMap::new(),
                            pdf_previews: None,
                            audio_paints: None,
                            doc_directory: None,
                            viewport_width: 0.0,
                            viewport_height: 0.0,
                            direction: window.layout_direction(),
                            locale,
                            form_factor: FormFactor::Desktop,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                            editing_selection: None,
                            local_collapsed: None,
                            default_code_line_numbers: None,
                        },
                        window,
                    ),
                })
            });
    }
}

pub(super) struct FramePanel {
    pub(super) shell: Entity<DesktopShellView>,
    pub(super) doc: String,
    pub(super) workspace: String,
    pub(super) scroll_key: ElementId,
    pub(super) palette: DesktopPalette,
}

#[derive(Clone)]
struct Target {
    workspace: String,
    doc: String,
    pane: PaneId,
    tab: u64,
}

impl Target {
    fn active_editor(&self, shell: &DesktopShellView, app: &App) -> Option<Entity<PlaygroundView>> {
        let pane = shell.state.split.active();
        if shell.state.store.active_workspace().id != self.workspace
            || pane.id != self.pane
            || pane.active_tab().id != self.tab
            || pane.active_route().doc_id() != Some(self.doc.as_str())
            || !shell.state.is_openable_doc(&self.doc)
        {
            return None;
        }
        let editor = shell.editor_host().pane_entity(self.pane)?;
        (editor.read(app).active_doc_id() == Some(self.doc.as_str())).then_some(editor)
    }

    fn writable_editor(
        &self,
        shell: &DesktopShellView,
        app: &App,
    ) -> Option<Entity<PlaygroundView>> {
        let editor = self.active_editor(shell, app)?;
        let view = editor.read(app);
        (!shell.state.store.is_readonly_sqlite()
            && !view.edgeless_readonly()
            && !view.page_readonly())
        .then_some(editor)
    }

    fn edit<T>(
        &self,
        shell: &Entity<DesktopShellView>,
        app: &mut App,
        prepare: impl FnOnce(&PageSnapshot) -> DocResult<Option<T>>,
        edit: impl FnOnce(T, &mut PageDocSession) -> DocResult,
    ) {
        let Some(editor) = self.writable_editor(shell.read(app), app) else {
            return;
        };
        editor.update(app, |view, cx| {
            let Some(snapshot) = view.page_snapshot() else {
                return;
            };
            let prepared = match prepare(snapshot) {
                Ok(Some(prepared)) => prepared,
                Ok(None) => return,
                Err(error) => {
                    eprintln!("frame edit: {error}");
                    return;
                }
            };
            view.edit_document(cx, |doc| {
                if let Some(page) = doc.workspace.page_mut(&self.doc)
                    && let Err(error) = edit(prepared, page)
                {
                    eprintln!("frame edit: {error}");
                }
            });
        });
    }

    fn switch_mode(
        shell: &mut DesktopShellView,
        editor: &Entity<PlaygroundView>,
        cx: &mut Context<DesktopShellView>,
    ) {
        let pane = shell.state.split.active_mut();
        if pane.active_mode() != DocViewMode::Edgeless {
            pane.set_mode(DocViewMode::Edgeless);
            cx.notify();
        }
        editor.update(cx, |editor, cx| {
            editor.set_mode_immediate(PlaygroundMode::Edgeless, cx);
        });
    }
}

impl RenderOnce for FramePanel {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell = self.shell.read(app);
        let pane = shell.state.split.active();
        let target = Target {
            workspace: self.workspace,
            doc: self.doc,
            pane: pane.id,
            tab: pane.active_tab().id,
        };
        let theme = shell.state.theme;
        let state = window.use_keyed_state(self.scroll_key, app, |_, _| PanelState::default());
        state.update(app, |state, cx| {
            let shell = self.shell.read(cx);
            let editor = target.active_editor(shell, cx);
            state.refresh(
                &target.doc,
                shell
                    .state
                    .store
                    .get_doc(&target.doc)
                    .map(|entry| (entry.revision, entry.snapshot().as_ref())),
                theme,
                shell.state.locale(),
                shell.state.store.derived.meta_rev,
                editor
                    .as_ref()
                    .map(|view| (view.entity_id(), view.read(cx))),
                window,
            );
        });
        let palette = self.palette;
        let tokens = crate::theme_tokens_for(theme);
        let present_bg = crate::theme_color(tokens, "--affine-white", tokens.background_primary);
        let present_target = target.clone();
        let shell = self.shell.clone();
        let active_editor = target.active_editor(self.shell.read(app), app);
        let settings_menu = frame_settings::menu_state(window, app);
        let settings_popover = frame_settings::render_settings_popover(
            &settings_menu,
            active_editor,
            palette,
            theme,
            &self.shell.read(app).state.display_language,
            app,
        );
        let locale = self.shell.read(app).state.locale();
        let header = div()
            .h(px(36.0))
            .px(px(8.0))
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .text_size(px(12.0))
            .text_color(palette.text_secondary)
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .min_w_0()
                            .text_ellipsis()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .child(Key::CollabSurfacesAllFrames.t(locale)),
                    )
                    .child(frame_settings::settings_gear_button(
                        &settings_menu,
                        Key::DocPageHeaderAllFramesSettings.t(locale),
                        palette,
                        app,
                    )),
            )
            .child(
                div()
                    .id(PRESENT_ID)
                    .snapshot(
                        ui::snap_id!("{PRESENT_ID}"),
                        Some(ui::snap_id!("desktop.inspector")),
                    )
                    .tab_stop(true)
                    .cursor_pointer()
                    .flex()
                    .flex_shrink(0.0)
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .w(px(117.0))
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(palette.border)
                    .bg(present_bg)
                    .hover(move |style| style.bg(palette.hover_color))
                    .text_color(palette.text_primary)
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        svg()
                            .data(PRESENTATION_ICON)
                            .size(px(16.0))
                            .text_color(palette.text_secondary),
                    )
                    .child(Key::CollabSurfacesPresentation.t(locale))
                    .on_click(move |_, window, app| {
                        shell.update(app, |shell, cx| {
                            if let Some(editor) = present_target.active_editor(shell, cx) {
                                Target::switch_mode(shell, &editor, cx);
                                frame_settings::sync_to_editor(&editor, cx);
                                shell.editor_host().toggle_pane_presentation(
                                    present_target.pane,
                                    &present_target.doc,
                                    window,
                                    cx,
                                );
                            }
                        });
                    }),
            );
        let body = if state.read(app).frames.is_empty() {
            div()
                .id(EMPTY_ID)
                .snapshot(
                    ui::snap_id!("{EMPTY_ID}"),
                    Some(ui::snap_id!("desktop.inspector")),
                )
                .snapshot_text(Key::CollabSurfacesFramesEmpty.t(locale))
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(vertical_scroll(
                    "frame-empty-scroll",
                    div().flex().flex_col().items_center().pt(px(12.0)).child(
                        div()
                            .mt(px(240.0))
                            .w(px(230.0))
                            .h(px(48.0))
                            .text_align(ui::TextAlign::Center)
                            .text_size(px(15.0))
                            .line_height(px(24.0))
                            .text_color(palette.text_secondary)
                            .child(Key::CollabSurfacesFramesEmpty.t(locale)),
                    ),
                ))
                .into_any_element()
        } else {
            frame_list(&state, &target, &self.shell, palette, window, app).into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(header)
            .children(settings_popover)
            .child(body)
    }
}

fn frame_list(
    state: &Entity<PanelState>,
    target: &Target,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    window: &mut Window,
    app: &mut App,
) -> impl IntoElement {
    let reorder = window.use_keyed_state(
        ElementId::NamedInteger(
            "inspector-frame-reorder".into(),
            ui::hash(&(&target.workspace, &target.doc, target.pane, target.tab)),
        ),
        app,
        |_, cx| ReorderList::new(cx),
    );
    let reorder = reorder.read(app);
    let data = state.read(app);
    let writable = target.writable_editor(shell.read(app), app).is_some();
    let editor = target.active_editor(shell.read(app), app);
    let selection = editor
        .as_ref()
        .map(|editor| editor.read(app).edgeless_selection());
    let measured_height = data.viewport_height;
    let viewport = measured_height.unwrap_or_else(|| f32::from(window.viewport_size().height));
    let list = VirtualList::fixed(data.frames.len(), ROW_STRIDE);
    let offset = ScrollAxis::new(data.scroll, list.total_height() - viewport).offset;
    let slice = list.window(viewport, offset, ROW_STRIDE);
    let mut rows = div()
        .w_full()
        .relative()
        .top(px(slice.leading_spacer - offset))
        .flex_shrink(0.0)
        .px(px(8.0))
        .flex()
        .flex_col();
    for index in slice.visible_range {
        let frame = &data.frames[index];
        let card = frame_card(
            frame,
            index,
            selection.is_some_and(|selection| selection.contains(&frame.id)),
            data.preview.clone(),
            palette,
            target.clone(),
            shell.clone(),
            writable.then_some(state),
            data.title
                .as_ref()
                .filter(|(id, _)| id == &frame.id)
                .map(|(_, input)| input),
        );
        let mut row = div()
            .id(("frame-order", ui::hash(&frame.id)))
            .h(px(ROW_STRIDE))
            .flex_shrink(0.0)
            .child(card);
        if writable && data.title.is_none() {
            let (id, target, shell) = (frame.id.clone(), target.clone(), shell.clone());
            row = reorder.row(
                row,
                &frame.id,
                palette.accent,
                move |source, after, _, app| {
                    target.edit(
                        &shell,
                        app,
                        |snapshot| frame_order_updates(snapshot, source, &id, after),
                        write_frame_order,
                    );
                },
            );
        }
        rows = rows.child(row);
    }
    let measure_state = state.clone();
    let scroll_state = state.clone();
    let total_height = list.total_height();
    let (target, shell) = (target.clone(), shell.clone());
    reorder
        .container(div())
        .id(LIST_ID)
        .snapshot(
            ui::snap_id!("{LIST_ID}"),
            Some(ui::snap_id!("desktop.inspector")),
        )
        .snapshot_scroll_range(
            ui::point(px(0.0), px(offset)),
            ui::point(px(0.0), px((total_height - viewport).max(0.0))),
        )
        .relative()
        .w_full()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        // A click outside the cards clears a frame selection.
        .on_click(move |_, window, app| {
            shell.update(app, |shell, cx| {
                let Some(editor) = target.active_editor(shell, cx) else {
                    return;
                };
                if selected_frames(editor.read(cx)).is_empty() {
                    return;
                }
                editor.update(cx, |editor, cx| {
                    editor.edgeless_commit_inline_edit(window, cx);
                    editor.edgeless_set_selection([], cx);
                });
            });
        })
        .on_scroll(move |event, _, app| {
            scroll_state.update(app, |data, cx| {
                let (_, dy) = wheel_delta(event, 0.0);
                let mut axis = ScrollAxis::new(
                    data.scroll,
                    total_height - data.viewport_height.unwrap_or(viewport),
                );
                if axis.apply(dy) {
                    data.scroll = axis.offset;
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        })
        .child(rows)
        .child(
            canvas(
                move |bounds, window, _| {
                    let height = f32::from(bounds.size.height);
                    if measured_height != Some(height) {
                        window.on_next_frame(move |_, app| {
                            measure_state.update(app, |data, cx| {
                                data.viewport_height = Some(height);
                                data.scroll =
                                    ScrollAxis::new(data.scroll, total_height - height).offset;
                                cx.notify();
                            });
                        });
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
}

#[allow(clippy::too_many_arguments)]
fn frame_card(
    frame: &PresentationFrame,
    index: usize,
    selected: bool,
    preview: Option<Rc<PreparedEdgelessScene>>,
    palette: DesktopPalette,
    target: Target,
    shell: Entity<DesktopShellView>,
    state: Option<&Entity<PanelState>>,
    input: Option<&Entity<FrameTitleInput>>,
) -> impl IntoElement {
    let id = frame.id.clone();
    let key = ui::snap_id!("desktop.inspector.frame.item.{id}");
    let title = if frame.title.is_empty() {
        SharedString::new_static("Frame")
    } else {
        SharedString::new(&frame.title)
    };
    let title_element = if let Some(input) = input {
        input.clone().into_any_element()
    } else {
        let mut label = div()
            .min_w_0()
            .text_ellipsis()
            .id(("frame-title", ui::hash(&id)))
            .snapshot(
                ui::snap_id!("desktop.inspector.frame.title.{id}"),
                Some(ui::snap_id!("{LIST_ID}")),
            )
            .child(title.clone());
        if let Some(state) = state {
            let (target, shell, state) = (target.clone(), shell.clone(), state.clone());
            let (id, original) = (id.clone(), frame.title.clone());
            label = label.on_click(move |event, window, app| {
                if event.click_count() < 2 || target.writable_editor(shell.read(app), app).is_none()
                {
                    return;
                }
                app.stop_propagation();
                let (target, shell, id, original) =
                    (target.clone(), shell.clone(), id.clone(), original.clone());
                let active_id = id.clone();
                let panel = state.downgrade();
                let input = FrameTitleInput::open(
                    original.clone(),
                    palette,
                    window,
                    app,
                    move |value, app| {
                        let _ = panel.update(app, |state, cx| {
                            state.title = None;
                            cx.notify();
                        });
                        if let Some(value) = value.filter(|value| *value != original) {
                            target.edit(
                                &shell,
                                app,
                                |snapshot| {
                                    Ok(matches!(
                                        snapshot.block(&id).map(|node| &node.content),
                                        Some(BlockContent::Frame { .. })
                                    )
                                    .then_some(value))
                                },
                                |value, page| {
                                    page.set_block_title_text(&id, &value, 0)?;
                                    Ok(())
                                },
                            );
                        }
                    },
                );
                state.update(app, |state, cx| {
                    state.title = Some((active_id, input));
                    cx.notify();
                });
            });
        }
        label.into_any_element()
    };
    super::max_width(div(), px(284.0))
        .id(("frame-item", ui::hash(&id)))
        .snapshot(key, Some(ui::snap_id!("{LIST_ID}")))
        .snapshot_text(title.clone())
        .on_click(|_, _, app| app.stop_propagation())
        .w_full()
        .h(px(ROW_HEIGHT))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .h(px(20.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .child(
                    div()
                        .h(px(18.0))
                        .min_w(px(18.0))
                        .px(px(3.0))
                        .flex()
                        .flex_shrink(0.0)
                        .items_center()
                        .justify_center()
                        .rounded(px(2.0))
                        .bg(palette.text_primary)
                        .text_color(palette.bg_canvas)
                        .font_weight(FontWeight::MEDIUM)
                        .child((index + 1).to_string()),
                )
                .child(title_element),
        )
        .child(
            div()
                .id(("desktop.inspector.frame.preview", ui::hash(&id)))
                .tab_stop(true)
                .cursor_pointer()
                .h(px(PREVIEW_HEIGHT))
                .w_full()
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden()
                .rounded(px(8.0))
                .bg(palette.bg_surface)
                .border(px(if selected { 2.0 } else { 1.0 }))
                .border_color(if selected {
                    ui::rgb(SELECTED_BORDER).into()
                } else {
                    palette.border
                })
                .children(
                    frame
                        .bounds
                        .zip(preview)
                        .map(|(frame, scene)| frame_preview::thumbnail(frame, scene, palette)),
                )
                // A double click also opens the canvas on the frame.
                .on_click(move |event, window, app| {
                    app.stop_propagation();
                    let fit = event.click_count() >= 2;
                    shell.update(app, |shell, cx| {
                        let Some(editor) = target.active_editor(shell, cx) else {
                            return;
                        };
                        let view = editor.read(cx);
                        let Some(BlockContent::Frame { xywh, .. }) = view
                            .page_snapshot()
                            .and_then(|snapshot| snapshot.block(&id))
                            .map(|block| &block.content)
                        else {
                            return;
                        };
                        let bounds = parse_xywh(xywh).filter(|_| fit);
                        let selection = if fit {
                            BTreeSet::from([id.clone()])
                        } else {
                            click_selection(selected_frames(view), &id, event.modifiers().shift)
                        };
                        if fit {
                            Target::switch_mode(shell, &editor, cx);
                        }
                        editor.update(cx, |editor, cx| {
                            editor.edgeless_commit_inline_edit(window, cx);
                            editor.edgeless_set_selection(selection, cx);
                            if let Some(camera) = bounds.and_then(|frame| {
                                frame_preview::fit_frame(frame, editor.canvas_rect(window).1)
                            }) {
                                editor.set_edgeless_camera(
                                    camera.pan_x,
                                    camera.pan_y,
                                    camera.zoom,
                                    cx,
                                );
                            }
                        });
                    });
                }),
        )
}

/// The frames in the canvas selection of `editor`. The cards show this selection.
fn selected_frames(editor: &PlaygroundView) -> BTreeSet<String> {
    let Some(snapshot) = editor.page_snapshot() else {
        return BTreeSet::new();
    };
    editor
        .edgeless_selection()
        .iter()
        .filter(|id| {
            matches!(
                snapshot.block(id).map(|block| &block.content),
                Some(BlockContent::Frame { .. })
            )
        })
        .cloned()
        .collect()
}

/// The frame selection after a click on the card of `id`, as in Web `0.27.5`: a click on a
/// selected card removes its frame, a `Shift` click adds the frame, and a plain click selects
/// only the frame.
fn click_selection(
    mut selection: BTreeSet<String>,
    id: &str,
    multiselect: bool,
) -> BTreeSet<String> {
    if !selection.remove(id) {
        if !multiselect {
            selection.clear();
        }
        selection.insert(id.to_owned());
    }
    selection
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        client_id_from_seed,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use playground::{HOME_PAGE_ID, SHOWCASE_IMAGE_ID};
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point,
        size,
    };

    use crate::{DesktopAppState, DocInspectorTab, doc_store::DesktopDocStore};

    use super::*;

    const NOTES: u64 = 4;

    struct Host;

    impl ui::Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn board() -> PageDocSession {
        let mut s = PageDocSession::new("board", client_id_from_seed(7)).unwrap();
        let page = BlockSpec::Page {
            title: "Board".into(),
        };
        s.add_block("root", page, None, None, 1).unwrap();
        s.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        for i in 0..NOTES {
            let note = format!("note-{i}");
            let xywh = Some(format!("[{},0,200,100]", i * 240));
            s.add_block(&note, BlockSpec::Note { xywh }, Some("root"), None, 3)
                .unwrap();
            let text = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: format!("Note {i}"),
            };
            s.add_block(format!("text-{i}"), text, Some(&note), None, 4)
                .unwrap();
        }
        let frame = BlockSpec::Frame {
            title: "All notes".into(),
            xywh: Some("[0,0,1000,120]".into()),
            presentation_index: Some("a0".into()),
        };
        s.add_block("frame", frame, Some("surface"), None, 5)
            .unwrap();
        s
    }

    fn with_window<R>(scale: f32, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let platform = HeadlessPlatform::new(800, 600, scale);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        app.update(|cx| {
            crate::register_desktop_fonts(cx).unwrap();
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| Host))
                .unwrap();
            window.update(cx, |_, window, cx| f(window, cx)).unwrap()
        })
    }

    #[test]
    fn card_clicks_toggle_add_and_replace_the_frame_selection() {
        let set = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<BTreeSet<_>>();
        for (selection, id, multiselect, expected) in [
            (&[][..], "a", false, &["a"][..]),
            (&["b"], "a", false, &["a"]),
            (&["b"], "a", true, &["a", "b"]),
            (&["a", "b"], "a", false, &["b"]),
            (&["a", "b"], "a", true, &["b"]),
            (&["a"], "a", false, &[]),
        ] {
            assert_eq!(
                click_selection(set(selection), id, multiselect),
                set(expected),
                "{selection:?} {id} shift={multiselect}"
            );
        }
    }

    #[test]
    fn thumbnail_canvas_keeps_note_layouts_across_edits_and_restarts_on_environment_changes() {
        // Each Note has one body block. The primary Note also lays out the page title.
        let full_layout = NOTES + 1;
        let mut session = board();
        let first = session.read_page_snapshot().unwrap();
        session
            .insert_text("text-1", "prop:text", 0, "Edited ", 6)
            .unwrap();
        let edited = session.read_page_snapshot().unwrap();
        let mut state = PanelState::default();
        with_window(1.0, |window, cx| {
            let light = ThemeMode::Light;
            state.refresh(
                "board",
                Some((1, &first)),
                light,
                ui_i18n::Locale::En,
                0,
                None,
                window,
            );
            assert_eq!(
                state.canvas.last_frame_relayouts, full_layout,
                "cold layout"
            );
            state.refresh(
                "board",
                Some((2, &edited)),
                light,
                ui_i18n::Locale::En,
                0,
                None,
                window,
            );
            assert_eq!(state.canvas.last_frame_relayouts, 1, "one edited note");
            let scene = state.preview.clone().unwrap();
            state.refresh(
                "board",
                Some((2, &edited)),
                light,
                ui_i18n::Locale::En,
                0,
                None,
                window,
            );
            assert!(Rc::ptr_eq(&scene, state.preview.as_ref().unwrap()));

            let view = cx.new(PlaygroundView::new);
            let mut restart = |label: &str, doc: &str, theme, editor: bool, window: &Window| {
                let editor = editor.then(|| (view.entity_id(), view.read(cx)));
                state.refresh(
                    doc,
                    Some((2, &edited)),
                    theme,
                    ui_i18n::Locale::En,
                    0,
                    editor,
                    window,
                );
                assert_eq!(state.canvas.last_frame_relayouts, full_layout, "{label}");
            };
            restart("other doc, same revision", "other", light, false, window);
            restart("theme", "other", ThemeMode::Dark, false, window);
            window.set_root_layout_direction(Direction::Rtl);
            restart("direction", "other", ThemeMode::Dark, false, window);
            restart(
                "editor titles and media",
                "other",
                ThemeMode::Dark,
                true,
                window,
            );

            crate::register_desktop_fonts(cx).unwrap();
            let editor = Some((view.entity_id(), view.read(cx)));
            let dark = ThemeMode::Dark;
            state.refresh(
                "other",
                Some((2, &edited)),
                dark,
                ui_i18n::Locale::En,
                0,
                editor,
                window,
            );
            assert_eq!(
                state.canvas.last_frame_relayouts, full_layout,
                "added fonts"
            );
            state.refresh(
                "other",
                Some((3, &first)),
                dark,
                ui_i18n::Locale::En,
                0,
                editor,
                window,
            );
            assert_eq!(state.canvas.last_frame_relayouts, 1, "edit with editor");

            view.update(cx, |view, cx| {
                view.edit_document(cx, |doc| {
                    doc.workspace.set_page_title(HOME_PAGE_ID, "Renamed")
                })
                .unwrap();
            });
            let editor = Some((view.entity_id(), view.read(cx)));
            state.refresh(
                "other",
                Some((3, &first)),
                dark,
                ui_i18n::Locale::En,
                0,
                editor,
                window,
            );
            assert_eq!(
                state.canvas.last_frame_relayouts, full_layout,
                "renamed title"
            );

            let mut image = None;
            for label in ["image unloaded", "image loaded"] {
                view.update(cx, |view, cx| {
                    view.edit_document(cx, |doc| match image.take() {
                        None => image = doc.blobs.remove(SHOWCASE_IMAGE_ID),
                        Some(bytes) => {
                            doc.blobs.insert(SHOWCASE_IMAGE_ID.into(), bytes);
                        }
                    });
                });
                let editor = Some((view.entity_id(), view.read(cx)));
                state.refresh(
                    "other",
                    Some((3, &first)),
                    dark,
                    ui_i18n::Locale::En,
                    0,
                    editor,
                    window,
                );
                assert_eq!(state.canvas.last_frame_relayouts, full_layout, "{label}");
            }
            let editor = Some((view.entity_id(), view.read(cx)));
            state.refresh(
                "other",
                Some((3, &first)),
                dark,
                ui_i18n::Locale::En,
                1,
                editor,
                window,
            );
            assert_eq!(
                state.canvas.last_frame_relayouts, full_layout,
                "store metadata"
            );
            state.refresh(
                "other",
                Some((3, &first)),
                dark,
                ui_i18n::Locale::En,
                1,
                None,
                window,
            );
            assert_eq!(
                state.canvas.last_frame_relayouts, full_layout,
                "editor detached"
            );
        });
        with_window(2.0, |window, _| {
            state.refresh(
                "other",
                Some((3, &first)),
                ThemeMode::Dark,
                ui_i18n::Locale::En,
                1,
                None,
                window,
            );
            assert_eq!(
                state.canvas.last_frame_relayouts, full_layout,
                "scale and fonts"
            );
        });
    }

    const BOARD: &str = "doc-board";
    const PROBE: &str = "desktop.inspector.frame.probe";
    const BOARD_NOTES: u64 = 250;
    const BOARD_FRAMES: u64 = 20;

    /// Renders a frame panel of the shell and keeps the panel state that the panel reads.
    struct Probe {
        shell: Entity<DesktopShellView>,
        panel: Option<Entity<PanelState>>,
    }

    impl ui::Render for Probe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let shell = self.shell.read(cx);
            let panel = FramePanel {
                shell: self.shell.clone(),
                doc: BOARD.into(),
                workspace: shell.state.store.active_workspace().id.clone(),
                scroll_key: PROBE.into(),
                palette: crate::palette_for(shell.state.theme),
            };
            // Rendered in place, so the panel and the probe share one element scope.
            let element = RenderOnce::render(panel, window, cx).into_any_element();
            self.panel = Some(window.use_keyed_state(PROBE, cx, |_, _| PanelState::default()));
            div().size_full().child(element)
        }
    }

    /// Adds notes, frames, and a linked document card through the store update path.
    fn grow_board(store: &mut DesktopDocStore) {
        let entry = store.get_doc(BOARD).unwrap();
        let base = entry
            .try_session()
            .unwrap()
            .encode_state_vector_v1()
            .unwrap();
        let mut s = PageDocSession::new(BOARD, client_id_from_seed(77)).unwrap();
        s.apply_remote_update_v1(&entry.try_session().unwrap().encode_update_v1().unwrap())
            .unwrap();
        for i in 0..BOARD_NOTES {
            let note = format!("probe-note-{i}");
            let (x, y) = ((i % 25) * 240, 900 + (i / 25) * 120);
            let xywh = Some(format!("[{x},{y},200,100]"));
            s.add_block(&note, BlockSpec::Note { xywh }, Some("root"), None, 100)
                .unwrap();
            let text = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: format!("Probe note {i}"),
            };
            s.add_block(format!("probe-text-{i}"), text, Some(&note), None, 100)
                .unwrap();
        }
        let frame = BlockSpec::Frame {
            title: "Linked".into(),
            xywh: Some("[0,600,400,200]".into()),
            presentation_index: Some("Zz".into()),
        };
        s.add_block("probe-frame", frame, Some("surface-board"), None, 101)
            .unwrap();
        for i in 1..BOARD_FRAMES {
            let frame = BlockSpec::Frame {
                title: format!("Frame {i}"),
                xywh: Some(format!(
                    "[{},{},1200,480]",
                    (i % 5) * 1200,
                    900 + (i / 5) * 360
                )),
                presentation_index: Some(format!("b{i:02}")),
            };
            s.add_block(
                format!("probe-frame-{i}"),
                frame,
                Some("surface-board"),
                None,
                101,
            )
            .unwrap();
        }
        let card = BlockSpec::EmbedLinkedDoc {
            page_id: "doc-sync".into(),
            style: "horizontal".into(),
            caption: String::new(),
        };
        s.add_block("probe-linked", card, Some("surface-board"), None, 102)
            .unwrap();
        s.set_block_xywh("probe-linked", [20.0, 640.0, 360.0, 114.0], 102)
            .unwrap();
        let diff = s.encode_diff_v1(&base).unwrap();
        assert!(store.apply_remote_doc_update(BOARD, &diff));
    }

    #[test]
    fn mounted_editor_text_edits_keep_the_thumbnail_canvas_and_metadata_restarts_it() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        grow_board(&mut state.store);
        state.open_doc_in_active_pane(BOARD);
        state.inspector_tab = Some(DocInspectorTab::Frame);
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let bounds = |width: f32, height: f32| WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(width), px(height)),
            ))),
            ..WindowOptions::default()
        };
        let (shell, probe) = app.update(|cx| {
            crate::register_desktop_fonts(cx).unwrap();
            let shell = cx
                .open_window(bounds(1280.0, 800.0), |_, cx| {
                    cx.new(|cx| DesktopShellView::new(state, cx))
                })
                .unwrap();
            let entity = shell.root(cx).unwrap();
            let probe = cx
                .open_window(bounds(320.0, 2400.0), |_, cx| {
                    cx.new(|_| Probe {
                        shell: entity,
                        panel: None,
                    })
                })
                .unwrap();
            (shell, probe)
        });
        // The shell syncs the editor into the store when it draws, and the probe draws after.
        let frame = || {
            for _ in 0..2 {
                app.update(|cx| probe.update(cx, |_, _, cx| cx.notify()).unwrap());
                for window in platform.windows() {
                    window.request_frame();
                }
                platform.run_until_parked();
            }
        };
        let read = || {
            app.update(|cx| {
                let panel = probe
                    .update(cx, |p, _, _| p.panel.clone())
                    .unwrap()
                    .unwrap();
                let shell = shell.root(cx).unwrap();
                let (shell, panel) = (shell.read(cx), panel.read(cx));
                let store = &shell.state.store;
                let pane = shell.state.split.active().id;
                let editor = shell.editor_host().pane_entity(pane).unwrap();
                let revisions = editor.read(cx).preview_revisions();
                let env = panel.env.as_ref().unwrap();
                assert_eq!(
                    env.editor,
                    Some((editor.entity_id(), revisions)),
                    "the panel reads the mounted editor"
                );
                assert_eq!(env.directory, store.derived.meta_rev);
                (
                    store
                        .get_doc(BOARD)
                        .unwrap()
                        .try_session()
                        .unwrap()
                        .revision(),
                    store.derived.meta_rev,
                    revisions,
                    panel.canvas.last_frame_relayouts,
                    panel.frames.len(),
                )
            })
        };
        let image = || {
            app.update(|cx| probe.update(cx, |_, window, _| window.render_to_image()))
                .unwrap()
                .unwrap()
        };

        frame();
        let (mut doc_rev, meta, editor, cold, frames) = read();
        assert!(
            frames >= BOARD_FRAMES as usize,
            "the panel lists the board frames"
        );
        assert!(cold > BOARD_NOTES, "cold layout: {cold}");
        for i in 0..4 {
            app.update(|cx| {
                shell
                    .update(cx, |shell, _, cx| {
                        let pane = shell.state.split.active().id;
                        let editor = shell.editor_host().pane_entity(pane).unwrap();
                        editor.update(cx, |view, cx| {
                            view.edit_document(cx, |doc| {
                                let page = doc.workspace.page_mut(BOARD).unwrap();
                                let block = format!("probe-text-{i}");
                                page.insert_text(&block, "prop:text", 0, "Edited ", 200 + i)
                                    .unwrap();
                            });
                        });
                    })
                    .unwrap()
            });
            frame();
            let (next_doc_rev, next_meta, next_editor, relayouts, _) = read();
            assert!(next_doc_rev > doc_rev, "edit {i} reaches the store");
            assert_eq!(next_meta, meta, "edit {i} keeps the store metadata");
            assert_eq!(next_editor, editor, "edit {i} keeps the editor media");
            assert_eq!(relayouts, 1, "edit {i} lays out one note");
            doc_rev = next_doc_rev;
        }

        let before = image();
        app.update(|cx| {
            shell
                .update(cx, |shell, _, cx| {
                    assert!(shell.state.store.rename_doc(
                        "doc-sync",
                        "Renamed sync spec",
                        1_764_400_000
                    ));
                    cx.notify();
                })
                .unwrap()
        });
        frame();
        let (_, next_meta, _, relayouts, _) = read();
        assert!(next_meta > meta, "the rename changes the store metadata");
        assert_eq!(relayouts, cold, "the rename starts a new canvas");
        let after = image();
        let changed = before
            .pixels()
            .zip(after.pixels())
            .filter(|(a, b)| a != b)
            .count();
        assert!(changed > 0, "the renamed title reaches the thumbnail");
    }
}
