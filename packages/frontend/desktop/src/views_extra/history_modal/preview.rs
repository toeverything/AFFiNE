use affine_i18n::Key;
use blocksuite_playground_doc::{DocResult, read::PageSnapshot};
use playground::{PlaygroundMode, PlaygroundOptions, PlaygroundView, room_client::DocState};
use ui::prelude::FluentBuilder as _;
use ui::{
    App, AppContext as _, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{HEADER_HEIGHT, MODAL_SNAPSHOT_ID, dates};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView, pane_render::embedded_rect_probe,
    playground_theme_for, split_view::DocViewMode,
};

pub(super) struct Preview {
    pub shell: Entity<DesktopShellView>,
    pub generation: u64,
    pub palette: DesktopPalette,
    pub locale: Locale,
    pub size: (f32, f32),
}

struct PreviewState {
    mode: PlaygroundMode,
    version: Option<(usize, Option<Entity<PlaygroundView>>)>,
}

impl RenderOnce for Preview {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell = self.shell.read(app);
        let pane = shell.state.split.active();
        let initial = match pane.active_mode() {
            DocViewMode::Page => PlaygroundMode::Page,
            DocViewMode::Edgeless => PlaygroundMode::Edgeless,
        };
        let state = window.use_keyed_state(("history-preview", self.generation), app, |_, _| {
            PreviewState {
                mode: initial,
                version: None,
            }
        });
        let shell = self.shell.read(app);
        let Some(history) = shell.collab.history.as_ref().filter(|history| {
            history.generation == self.generation
                && history.shell_workspace_id == shell.state.store.active_workspace().id
        }) else {
            return div();
        };
        let theme = shell.state.theme;
        let palette = self.palette;
        let active = history.selected_idx.zip(history.selected_snapshot.as_ref());
        let mode = state.read(app).mode;
        let cached = state.read(app).version.as_ref();
        let cached_idx = cached.map(|(idx, _)| *idx);
        let title = history.doc_title.clone();
        let time = history.selected_entry().map(|entry| {
            dates::local_time(
                entry.timestamp_ms,
                shell.local_zone.offset_minutes(entry.timestamp_ms),
            )
            .clock(self.locale)
        });
        let loading = history.loading_snapshot;
        if active.map(|(idx, _)| idx) != cached_idx {
            let prepared = active.map(|(idx, snapshot)| {
                let editor_setup = (|| {
                    let mut doc = preview_document(
                        &history.workspace_id,
                        &history.doc_id,
                        &history.doc_title,
                        history.preview_session.current(),
                        &snapshot.update_v1,
                    )?;
                    let configure = shell.editor_host.history_preview_context(
                        &history.shell_workspace_id,
                        &shell.state.store,
                        &mut doc,
                    );
                    Ok::<_, blocksuite_playground_doc::DocError>((doc, configure))
                })();
                (idx, editor_setup.ok())
            });
            let surface_cards =
                std::rc::Rc::clone(self.shell.read(app).contributions.surface_cards());
            let version = prepared.map(|(idx, setup)| {
                let editor = setup.map(|(doc, configure)| {
                    app.new(|cx| {
                        let mut editor = PlaygroundView::with_options(
                            PlaygroundOptions {
                                theme: playground_theme_for(theme),
                                mode,
                                hide_chrome: true,
                                page_readonly: true,
                                edgeless_readonly: true,
                                database_readonly: true,
                                locale: self.locale,
                                ..PlaygroundOptions::default()
                            },
                            cx,
                        );
                        editor.set_embedded_bounds(self.size.0, self.size.1);
                        editor.set_surface_cards(std::rc::Rc::clone(&surface_cards), cx);
                        configure(&mut editor, cx);
                        editor.set_document(doc, cx);
                        editor
                    })
                });
                if let Some(editor) = &editor {
                    let (shell, editor) = (self.shell.downgrade(), editor.downgrade());
                    let generation = self.generation;
                    app.defer(move |app| {
                        let _ = shell.update(app, |shell, cx| {
                            shell.register_inline_mention_history_preview(generation, editor, cx);
                        });
                    });
                }
                (idx, editor)
            });
            state.update(app, |state, _| state.version = version);
        }
        let editor = state
            .read(app)
            .version
            .as_ref()
            .and_then(|(_, editor)| editor.clone());
        let surface_cards = std::rc::Rc::clone(self.shell.read(app).contributions.surface_cards());
        if let Some(editor) = &editor
            && (editor.read(app).theme() != playground_theme_for(theme)
                || editor.read(app).locale() != self.locale
                || editor.read(app).surface_cards().generation() != surface_cards.generation())
        {
            editor.update(app, |editor, cx| {
                editor.set_theme(playground_theme_for(theme), cx);
                editor.set_locale(self.locale, cx);
                editor.set_surface_cards(surface_cards, cx);
            });
        }
        let switch = div()
            .p(px(4.0))
            .gap(px(8.0))
            .rounded(px(8.0))
            .bg(palette.bg_surface)
            .flex()
            .flex_shrink(0.0)
            .children(
                [
                    (
                        PlaygroundMode::Page,
                        "page",
                        Key::ShellWorkbenchPage.t(self.locale),
                        icons::PAGE,
                    ),
                    (
                        PlaygroundMode::Edgeless,
                        "edgeless",
                        Key::ShellWorkbenchEdgeless.t(self.locale),
                        icons::EDGELESS,
                    ),
                ]
                .map(|(choice, id, label, icon)| {
                    let state = state.clone();
                    div()
                        .id(id)
                        .snapshot(
                            ui::snap_id!("desktop.history.mode.{id}"),
                            Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
                        )
                        .snapshot_text(label)
                        .size(px(24.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .tab_index(0)
                        .cursor_pointer()
                        .when(mode == choice, |button| button.bg(palette.bg_canvas))
                        .hover(move |style| style.bg(palette.hover_color))
                        .child(svg().data(icon.svg.as_bytes()).size(px(20.0)).text_color(
                            if mode == choice {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            },
                        ))
                        .on_click(move |_, window, app| {
                            let editor = state.update(app, |state, _| {
                                state.mode = choice;
                                state
                                    .version
                                    .as_ref()
                                    .and_then(|(_, editor)| editor.clone())
                            });
                            if let Some(editor) = editor {
                                editor.update(app, |editor, cx| {
                                    editor.set_mode_immediate(choice, cx)
                                });
                            }
                            window.refresh();
                        })
                }),
            );
        let header = div()
            .h(px(HEADER_HEIGHT))
            .px(px(12.0))
            .gap(px(12.0))
            .flex_shrink(0.0)
            .border_b_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center()
            .child(switch)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .children(time.map(|time| {
                div()
                    .flex_shrink(0.0)
                    .px(px(10.0))
                    .rounded(px(4.0))
                    .bg(palette.bg_surface)
                    .text_color(palette.text_secondary)
                    .text_size(px(12.0))
                    .child(time)
            }));
        let mut content = div()
            .id("history-content")
            .snapshot(
                ui::snap_id!("desktop.history.content"),
                Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
            )
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden();
        if let Some(editor) = editor {
            content = content.child(
                div()
                    .snapshot_overlay(
                        ui::snap_id!("overlay.history"),
                        Some(ui::snap_id!("desktop.shell.root")),
                    )
                    .snapshot(
                        ui::snap_id!("desktop.history.preview_body"),
                        Some(ui::snap_id!("desktop.history.content")),
                    )
                    .relative()
                    .size_full()
                    .child(embedded_rect_probe(editor.clone(), None))
                    .child(editor),
            );
        } else {
            content = content
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(if loading {
                    div()
                        .snapshot(
                            ui::snap_id!("desktop.history.snapshot_loading"),
                            Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
                        )
                        .child(Key::DocHistoryLoadingSnapshot.t(self.locale))
                } else {
                    div().child(Key::ShellWorkbenchDocNotFound.t(self.locale))
                });
        }
        div()
            .w_full()
            .h_full()
            .bg(palette.bg_canvas)
            .flex()
            .flex_col()
            .child(header)
            .child(content)
    }
}

fn preview_document(
    workspace_id: &str,
    doc_id: &str,
    fallback_title: &str,
    snapshot: Option<&PageSnapshot>,
    update: &[u8],
) -> DocResult<DocState> {
    let title = snapshot
        .map(PageSnapshot::title)
        .filter(|title| !title.is_empty())
        .unwrap_or(fallback_title);
    let mut doc = DocState::new(workspace_id, 1)?;
    doc.workspace.initialize_meta()?;
    doc.workspace.create_page(doc_id, title, 0)?;
    doc.workspace
        .ensure_page(doc_id)?
        .apply_remote_update_v1(update)?;
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

    use super::*;

    #[test]
    fn history_preview_registers_a_title_without_changing_the_historical_page() -> DocResult {
        for (historical, registered) in [("Earlier title", "Earlier title"), ("", "Current title")]
        {
            let mut source = PageDocSession::new("doc", 2)?;
            source.add_block(
                "page",
                BlockSpec::Page {
                    title: historical.to_owned(),
                },
                None,
                None,
                0,
            )?;
            let snapshot = source.read_page_snapshot()?;
            let update = source.encode_update_v1()?;
            let preview = preview_document(
                "workspace",
                "doc",
                "Current title",
                Some(&snapshot),
                &update,
            )?;
            let pages = preview.workspace.list_pages()?;
            assert_eq!(pages[0].title, registered);
            let preview_page = preview.workspace.page("doc").expect("historical page");
            assert_eq!(preview_page.read_page_snapshot()?.title(), historical);
            assert_eq!(preview_page.encode_update_v1()?, update);
        }
        Ok(())
    }
}
