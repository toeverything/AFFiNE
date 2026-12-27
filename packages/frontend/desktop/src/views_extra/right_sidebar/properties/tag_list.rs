//! The attached tags of the `Tags` row. The `Info` tab and the `Page information` dialog show
//! them as the page header does, in one `TagsInlineEditor` style: 22 px pills that wrap.

use affine_i18n::Key;
use ui::{
    App, Div, Entity, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::icons;

use crate::DesktopFlexExt;

use super::{Properties, PropertiesScrollState, TagEdit, Tags, apply_tag_edit, keyed_id};

const TAG_HEIGHT: f32 = 22.0;
const TAG_MAX_WIDTH: f32 = 128.0;
const TAG_REMOVE_SIZE: f32 = 20.0;
const TAG_GAP: f32 = 6.0;

impl Properties {
    pub(super) fn tag_list(
        &self,
        picker: &Entity<Tags>,
        scroll: &Entity<PropertiesScrollState>,
        writable: bool,
        window: &Window,
        app: &App,
    ) -> Div {
        let palette = self.palette;
        let prefix = self.location.snapshot_prefix();
        let parent_snapshot = Some(ui::snap_id!("{}", self.location.parent_snapshot()));
        let shell = self.shell.read(app);
        let (store, theme) = (&shell.state.store, shell.state.theme);
        let tokens = crate::theme_tokens_for(theme);
        let icon_primary =
            crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_primary);
        let mut tags = div().flex().flex_wrap().items_center().gap(px(TAG_GAP));
        let Some(entry) = store.get_doc(&self.doc) else {
            return tags;
        };
        let focused_tag = picker
            .read(app)
            .input
            .as_ref()
            .and_then(|input| input.read(app).focused_tag(window));
        let views = store.views();
        let defined_tags = views.defined_doc_tags(&entry.meta.tags);
        for (index, tag) in defined_tags.iter().enumerate() {
            let focused = focused_tag == Some(index);
            let id = &tag.definition.id;
            let color = tag.color(tokens) & 0x00ff_ffff;
            let mut pill = div()
                .snapshot(
                    ui::snap_id!("{prefix}.tag.attached.{id}"),
                    parent_snapshot.clone(),
                )
                .snapshot_focused(focused)
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .gap(px(4.0))
                .h(px(TAG_HEIGHT))
                .pl(px(8.0))
                .pr(px(if writable { 0.0 } else { 8.0 }))
                .rounded(px(10.0))
                .border_1()
                .border_color(palette.border)
                .bg(if focused {
                    palette.accent_soft
                } else {
                    palette.bg_canvas
                })
                .text_color(palette.text_primary)
                .child(
                    div()
                        .size(px(8.0))
                        .flex_shrink(0.0)
                        .rounded(px(4.0))
                        .bg(ui::rgb(color)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(tag.definition.name.clone()),
                );
            let remove_width = if writable { TAG_REMOVE_SIZE } else { 0.0 };
            pill.style().max_size.width = Some(px(TAG_MAX_WIDTH + remove_width).into());
            let pill = pill.when(writable, |pill| {
                let (sh, pk) = (self.shell.clone(), picker.downgrade());
                let (doc, ws, t) = (self.doc.clone(), self.workspace.clone(), id.clone());
                pill.child(
                    div()
                        .id(keyed_id("inspector-tag-remove", &t))
                        .size(px(TAG_REMOVE_SIZE))
                        .flex_shrink(0.0)
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(TAG_REMOVE_SIZE / 2.0))
                        .cursor_pointer()
                        .hover(move |style| style.bg(palette.hover_color))
                        .child(
                            svg()
                                .data(icons::CLOSE.svg.as_bytes())
                                .size(px(12.0))
                                .text_color(icon_primary),
                        )
                        .on_click(move |_, _, app| {
                            let e = TagEdit::Remove(t.clone());
                            sh.update(app, |s, cx| apply_tag_edit(s, &pk, &doc, &ws, e, cx));
                        }),
                )
            });
            tags = tags.child(pill);
        }
        if writable {
            tags.child(self.add_tag_button(picker, scroll, window, app))
        } else if defined_tags.is_empty() {
            let empty = Key::DocPageHeaderEmpty.t(shell.state.locale());
            tags.child(
                div()
                    .snapshot(ui::snap_id!("{prefix}.tag.empty"), parent_snapshot)
                    .snapshot_text(empty)
                    .text_color(palette.text_muted)
                    .child(empty),
            )
        } else {
            tags
        }
    }
}

#[cfg(test)]
mod tests {
    use ui::{point, px};
    use ui_tokens::ThemeMode;

    use super::{TAG_GAP, TAG_HEIGHT, TAG_REMOVE_SIZE};
    use crate::{DesktopAppState, DocInspectorTab, editor_host::tests::open_test_shell};

    #[test]
    fn info_tab_and_page_information_show_header_dates_and_wrapped_tag_pills() {
        const DOC: &str = "doc-sync";
        // Noon UTC stays on the same calendar day in every zone from UTC-11 to UTC+11.
        const UPDATED_MS: i64 = 1_764_331_200_000;
        for prefix in ["desktop.inspector", "desktop.header.info"] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.display_language = "en".into();
            state.open_doc_in_active_pane(DOC);
            state.inspector_tab = Some(DocInspectorTab::Info);
            for id in ["x", "y", "architecture-notes", "design-system-tokens"] {
                state
                    .store
                    .directory
                    .db_mut()
                    .edit_navigation(
                        &affine_store::workspace_db::NavigationEdit::CreateTag(
                            affine_store::workspace_db::WorkspaceTag {
                                id: id.into(),
                                name: id.into(),
                                color: "var(--affine-tag-blue)".into(),
                            },
                        ),
                        1_764_331_100,
                    )
                    .unwrap();
            }
            state.store.load_navigation();
            let meta = &mut state.store.docs.get_mut(DOC).unwrap().meta;
            meta.tags = vec![
                "x".into(),
                "y".into(),
                "architecture-notes".into(),
                "design-system-tokens".into(),
            ];
            meta.updated_date_ms = Some(UPDATED_MS);
            meta.updated_at_ms = UPDATED_MS;
            let (_, app, handle, window) = open_test_shell(state, 1280, 800);
            window.request_frame();
            let element = |id: &str| {
                app.update(|app| {
                    handle
                        .update(app, |_, window, _| {
                            let element = &window.frame_snapshot().elements[id];
                            (element.bounds, element.text.clone())
                        })
                        .unwrap()
                })
            };
            if prefix == "desktop.header.info" {
                for id in ["desktop.topbar.more", "desktop.header.menu.doc_info"] {
                    let (b, _) = element(id);
                    window.simulate_click(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
                    window.request_frame();
                }
            }
            let (_, updated) = element(&format!("{prefix}.value.updatedAt"));
            assert_eq!(updated.as_deref(), Some("Nov 28, 2025"), "{prefix}");
            let (_, created) = element(&format!("{prefix}.value.createdAt"));
            let created = created.unwrap_or_default();
            assert!(
                !created.contains('/') && !created.contains(':'),
                "{prefix}: {created}"
            );
            let (x, _) = element(&format!("{prefix}.tag.attached.x"));
            let (y, _) = element(&format!("{prefix}.tag.attached.y"));
            let (last, _) = element(&format!("{prefix}.tag.attached.design-system-tokens"));
            assert_eq!((x.height, y.height), (TAG_HEIGHT, TAG_HEIGHT), "{prefix}");
            assert!(
                TAG_REMOVE_SIZE <= TAG_HEIGHT,
                "{prefix}: remove button size {TAG_REMOVE_SIZE} must not overflow {TAG_HEIGHT}"
            );
            assert_eq!(x.y, y.y, "{prefix}: short tags share one line");
            assert!(y.x >= x.x + x.width + TAG_GAP, "{prefix}");
            assert!(
                last.y >= x.y + TAG_HEIGHT + TAG_GAP - 0.5,
                "{prefix}: narrow column must wrap overflowing tags onto a second line (x.y={}, last.y={})",
                x.y,
                last.y
            );
        }
    }

    #[test]
    fn right_sidebar_hides_undefined_tag_ids_and_orders_defined_pills() {
        const DOC: &str = "doc-sync";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        state.open_doc_in_active_pane(DOC);
        state.inspector_tab = Some(DocInspectorTab::Info);
        state.store.docs.get_mut(DOC).unwrap().meta.tags =
            vec!["architecture".into(), "ZMUt3P1UEZ".into(), "rust".into()];
        state.store.touch_meta();
        let (_, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    let rust = elements["desktop.inspector.tag.attached.rust"].bounds;
                    let arch = elements["desktop.inspector.tag.attached.architecture"].bounds;
                    assert!(rust.y < arch.y || (rust.y == arch.y && rust.x < arch.x));
                    assert!(!elements.contains_key("desktop.inspector.tag.attached.ZMUt3P1UEZ"));
                    assert!(
                        !elements
                            .values()
                            .any(|el| el.text.as_deref() == Some("ZMUt3P1UEZ"))
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn cloud_workspace_hides_tag_pills_until_root_definitions_arrive() {
        use affine_store::workspace_db::{NavigationEdit, WorkspaceDb, WorkspaceTag};
        use ui::{
            AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions,
            size,
        };

        const DOC_ID: &str = "doc-sync";
        const TAG_ID: &str = "cloud-tag-1";
        const NOW: i64 = 1_764_302_000;
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            crate::register_desktop_fonts(cx).expect("fonts");
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
            let ws_id = state.store.active_workspace().id.clone();
            state.store.workspaces[state.store.active_workspace_idx].kind =
                crate::WorkspaceKind::Cloud;
            let bare_db = WorkspaceDb::new(&ws_id, affine_store::LOCAL_USER_ID, 7);
            assert_eq!(bare_db.root().navigation_tags().unwrap(), None);
            state.store.directory = affine_store::directory::WorkspaceDirectory::new(bare_db);
            state.store.tag_colors.insert(TAG_ID.into(), 0x1e96eb);
            state.store.docs.get_mut(DOC_ID).unwrap().meta.tags = vec![TAG_ID.into()];
            state.store.load_navigation();
            state.store.touch_meta();
            assert!(state.store.views().tags.is_empty());
            state.open_doc_in_active_pane(DOC_ID);
            state.inspector_tab = Some(DocInspectorTab::Info);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| crate::DesktopShellView::new(state, cx)),
            )
            .expect("window")
        });
        let window = platform.windows().into_iter().next().unwrap();
        window.request_frame();
        platform.run_until_parked();

        // Frame 1: cloud workspace with missing `options` hides the raw tag ID pill.
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let elements = &window.frame_snapshot().elements;
                    assert!(
                        !elements.contains_key(&format!("desktop.inspector.tag.attached.{TAG_ID}"))
                    );
                    assert!(
                        !elements
                            .values()
                            .any(|el| el.text.as_deref() == Some(TAG_ID))
                    );
                    let db = shell.state.store.directory.db_mut();
                    db.initialize_meta().expect("init meta");
                    db.edit_navigation(
                        &NavigationEdit::CreateTag(WorkspaceTag {
                            id: TAG_ID.into(),
                            name: "Cloud Tag".into(),
                            color: "var(--affine-tag-purple)".into(),
                        }),
                        NOW,
                    )
                    .expect("create tag");
                    shell.state.store.load_navigation();
                    cx.notify();
                })
                .expect("frame 1");
        });
        window.request_frame();
        platform.run_until_parked();

        // Frame 2: once definitions arrive, the pill renders with its real name and palette-line color.
        app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    assert!(
                        elements.contains_key(&format!("desktop.inspector.tag.attached.{TAG_ID}"))
                    );
                    assert_eq!(shell.state.store.tag_label(TAG_ID), "Cloud Tag");
                    let inspector = elements["desktop.inspector"].bounds;
                    let frame = window.render_to_image().expect("render inspector");
                    assert!(frame.enumerate_pixels().any(|(x, y, pixel)| {
                        x >= inspector.x as u32
                            && x < (inspector.x + inspector.width) as u32
                            && y < 300
                            && pixel.0[..3] == [0x6e, 0x52, 0xdf]
                    }));
                })
                .expect("frame 2");
        });
    }
}
