mod list;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use super::{
    FrameTitleInput, ReorderList, frame_order_updates, frame_preview, frame_settings, max_width,
    write_frame_order,
};
use affine_i18n::Key;
use blocksuite_editor::{
    block_flow::FormFactor,
    edgeless::{
        EdgelessCanvasState, EdgelessRenderInput, PreparedEdgelessScene, PresentationFrame,
        SurfaceCardRegistry, prepare_edgeless_scene, presentation_frames,
    },
};
use blocksuite_playground_doc::{DocResult, read::PageSnapshot, session::PageDocSession};
use playground::{PlaygroundMode, PlaygroundView, edgeless::PRESENTATION_ICON};
use ui::{
    App, Context, Direction, ElementId, Entity, EntityId, FontWeight, InteractiveElement,
    IntoElement, ParentElement, RenderOnce, StatefulInteractiveElement, Styled, Window, div, px,
    svg,
};
use ui_tokens::ThemeMode;

use crate::{
    DesktopFlexExt, DesktopPalette, DocViewMode, playground_theme_for, split_view::PaneId,
    views_extra::vertical_scroll, workbench::DesktopShellView,
};

#[cfg(test)]
use list::click_selection;
use list::frame_list;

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
    surface_cards_rev: u64,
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
    #[allow(clippy::too_many_arguments)]
    fn refresh(
        &mut self,
        doc: &str,
        entry: Option<(u64, &PageSnapshot)>,
        theme: ThemeMode,
        locale: ui_i18n::Locale,
        directory: u64,
        editor: Option<(EntityId, &PlaygroundView)>,
        surface_cards: &Rc<SurfaceCardRegistry>,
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
            surface_cards_rev: surface_cards.combined_revision(),
        };
        let revision = entry.map(|(revision, _)| revision);
        if self.env.as_ref() == Some(&env) && self.revision == revision {
            return;
        }
        if self.env.as_ref() != Some(&env) {
            self.canvas = EdgelessCanvasState::new();
            self.env = Some(env);
        }
        self.canvas.set_surface_cards(Rc::clone(surface_cards));
        self.canvas.set_surface_cards_readonly(true);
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
        (!shell.is_pane_readonly(self.pane, self.tab, &self.doc)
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
                shell.contributions.surface_cards(),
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
                        theme,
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
            .p(px(8.0))
            .child(header)
            .children(settings_popover)
            .child(body)
    }
}
