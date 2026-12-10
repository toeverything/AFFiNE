//! Empty non-template Page `StarterBar` (`Start with: [Template] [Edgeless]`).

use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    App, ElementId, FocusHandle, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::DesktopShellView;
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::ExplorerIconData,
    motion::anchored_overlay::{OverlayPlacement, TriggerBounds},
    sidebar::{
        popover::{measure_trigger, menu_popover},
        template_menu::{create_template, template_row},
    },
    split_view::DocViewMode,
    workbench::page_header::doc_icon::{DocFallbackIcon, doc_icon_or_palette},
};

pub(super) const STARTER_BAR_HEIGHT: f32 = 34.0;
const BADGE_ICON_SIZE: f32 = 20.0;

/// A multicolor badge icon. The layers keep their own colors, so it renders as an image and
/// not as an alpha mask; `fallback` shows when the source does not render.
struct ColoredBadgeIcon {
    svg: &'static str,
    fallback: ui::Svg,
}

impl RenderOnce for ColoredBadgeIcon {
    fn render(self, _: &mut Window, app: &mut App) -> impl IntoElement {
        thread_local! {
            static IMAGES: RefCell<HashMap<&'static str, Option<Arc<ui::RenderImage>>>> =
                RefCell::new(HashMap::new());
        }
        let image = IMAGES.with_borrow_mut(|images| {
            images
                .entry(self.svg)
                .or_insert_with(|| {
                    app.svg_renderer()
                        .render_single_frame(self.svg.as_bytes(), 2.0)
                        .ok()
                })
                .clone()
        });
        match image {
            Some(image) => ui::img(image)
                .size(px(BADGE_ICON_SIZE))
                .flex_shrink(0.0)
                .into_any_element(),
            None => self.fallback.into_any_element(),
        }
    }
}

pub(super) struct StarterTemplateSnapshot {
    id: String,
    label: SharedString,
    custom_icon: Option<ExplorerIconData>,
    fallback_svg: &'static [u8],
}

pub(super) struct StarterBarSnapshot {
    focus: FocusHandle,
    no_templates: &'static str,
    new_template: &'static str,
    theme: ThemeMode,
    templates: Rc<[StarterTemplateSnapshot]>,
}

pub(super) fn snapshot_starter_bar(
    shell: &DesktopShellView,
    locale: Locale,
    template_menu_open: bool,
) -> StarterBarSnapshot {
    let templates: Rc<[StarterTemplateSnapshot]> = if template_menu_open {
        let store = &shell.state.store;
        store
            .template_docs()
            .into_iter()
            .map(|tpl| {
                let label: SharedString = if tpl.title.trim().is_empty() {
                    SharedString::new_static(Key::DocPageHeaderUntitled.t(locale))
                } else {
                    tpl.title.clone().into()
                };
                let fallback_svg =
                    DocFallbackIcon::from_doc(tpl, &shell.state.today_date).icon_svg();
                StarterTemplateSnapshot {
                    id: tpl.id.clone(),
                    label,
                    custom_icon: store.doc_icon(&tpl.id),
                    fallback_svg,
                }
            })
            .collect::<Vec<_>>()
            .into()
    } else {
        Rc::from([])
    };
    StarterBarSnapshot {
        focus: shell.page_header_focus.clone(),
        no_templates: Key::ShellMenuNoTemplates.t(locale),
        new_template: Key::ShellMenuNewTemplate.t(locale),
        theme: shell.state.theme,
        templates,
    }
}

/// Whether `doc_id` should show the empty non-template Page `StarterBar`.
pub(super) fn should_show_starter_bar(shell: &DesktopShellView, doc_id: &str) -> bool {
    if shell.is_workspace_readonly() {
        return false;
    }
    let Some(entry) = shell.state.store.get_doc(doc_id) else {
        return false;
    };
    if entry.meta.trashed || shell.state.store.doc_is_template(doc_id) {
        return false;
    }
    crate::doc_store::DesktopDocStore::is_snapshot_empty(&entry.snapshot)
}

fn starter_id(pane_idx: usize, suffix: &'static str) -> ElementId {
    ElementId::NamedInteger(
        SharedString::new_static(suffix),
        ui::hash(&(pane_idx, suffix)),
    )
}

fn starter_snap(pane_idx: usize, suffix: &str) -> ui::SnapshotId {
    if pane_idx == 0 {
        ui::snap_id!("desktop.page_footer.starter_bar{suffix}")
    } else {
        ui::snap_id!("desktop.pane.{pane_idx}.page_footer.starter_bar{suffix}")
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_starter_bar(
    pane_idx: usize,
    ws_id: &str,
    doc_id: &str,
    template_menu_open: bool,
    locale: Locale,
    palette: DesktopPalette,
    snapshot: &StarterBarSnapshot,
    shell: &WeakEntity<DesktopShellView>,
) -> impl IntoElement {
    let focus = snapshot.focus.clone();
    let menu_focus = focus.clone();
    let bounds = TriggerBounds::default();
    let tpl_shell = shell.clone();
    let tpl_key = (pane_idx, ws_id.to_owned(), doc_id.to_owned());
    let edgeless_shell = shell.clone();
    let edgeless_ws = ws_id.to_owned();
    let edgeless_doc = doc_id.to_owned();

    let badge = |id: ElementId, snap: ui::SnapshotId, label: &'static str, active: bool| {
        div()
            .id(id)
            .snapshot(snap, Some("desktop.workbench"))
            .snapshot_text(label)
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .py(px(2.0))
            .rounded(px(40.0))
            .bg(if active {
                palette.hover_overlay
            } else {
                palette.bg_pill
            })
            .hover(move |s| s.bg(palette.hover_overlay))
            .cursor_pointer()
            .child(
                div()
                    .text_size(px(15.0))
                    .line_height(px(24.0))
                    .text_color(palette.text_primary)
                    .child(label),
            )
    };
    let mono_icon = |icon: &'static [u8]| {
        svg()
            .data(icon)
            .size(px(BADGE_ICON_SIZE))
            .flex_shrink(0.0)
            .text_color(palette.text_primary)
    };

    let template_badge = badge(
        starter_id(pane_idx, "starter-bar-template"),
        starter_snap(pane_idx, ".template"),
        Key::DocPageHeaderTemplate.t(locale),
        template_menu_open,
    )
    .child(ui::ViewElement::new(ColoredBadgeIcon {
        svg: icons::TEMPLATE_COLORED,
        fallback: mono_icon(icons::TEMPLATE.svg.as_bytes()),
    }))
    .relative()
    .child(measure_trigger(bounds.clone()))
    .on_click(move |_, window, app| {
        let key = tpl_key.clone();
        let _ = tpl_shell.update(app, |view, cx| {
            let mut cache = view.page_footer_cache.borrow_mut();
            if !cache.starter_template_menu_open.remove(&key) {
                cache.starter_template_menu_open.insert(key);
                window.focus(&focus, cx);
            }
            cx.notify();
        });
    });

    let edgeless_badge = badge(
        starter_id(pane_idx, "starter-bar-edgeless"),
        starter_snap(pane_idx, ".edgeless"),
        Key::DocPageHeaderEdgeless.t(locale),
        false,
    )
    .child(mono_icon(icons::EDGELESS.svg.as_bytes()))
    .on_click(move |_, _, app| {
        let _ = edgeless_shell.update(app, |view, cx| {
            if view.is_workspace_readonly() || view.state.store.active_workspace().id != edgeless_ws
            {
                return;
            }
            if let Some(pane) = view.state.split.panes.get(pane_idx)
                && pane.active_route().doc_id() == Some(edgeless_doc.as_str())
            {
                view.sync_editors(cx);
                view.state.split.focus_pane(pane_idx);
                view.state
                    .store
                    .set_doc_default_mode(&edgeless_doc, DocMode::Edgeless);
                view.state
                    .split
                    .active_mut()
                    .set_mode(DocViewMode::Edgeless);
                view.flush_persistence();
                cx.notify();
            }
        });
    });

    let mut root = div()
        .id(starter_id(pane_idx, "starter-bar-root"))
        .snapshot(starter_snap(pane_idx, ""), Some("desktop.workbench"))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .pb(px(6.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(palette.text_primary)
                .child(Key::DocPageHeaderStarterBarStart.t(locale))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(template_badge)
                        .child(edgeless_badge),
                ),
        );

    if template_menu_open {
        let mut menu = div()
            .id(starter_id(pane_idx, "starter-bar-template-menu"))
            .snapshot(
                starter_snap(pane_idx, ".template_menu"),
                Some("desktop.workbench"),
            )
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w(px(280.0))
            .p(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(snapshot.theme, "--affine-menu-shadow"));
        menu.style().max_size.height = Some(px(300.0).into());
        menu.style().overflow.y = Some(ui::Overflow::Scroll);
        if snapshot.templates.is_empty() {
            menu = menu.child(
                div()
                    .px(px(8.0))
                    .py(px(6.0))
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .child(snapshot.no_templates),
            );
        } else {
            for tpl in snapshot.templates.iter() {
                let tpl_id = tpl.id.clone();
                let label = tpl.label.clone();
                let click_shell = shell.clone();
                let close_key = (pane_idx, ws_id.to_owned(), doc_id.to_owned());
                let item_snap = starter_snap(pane_idx, &format!(".template_item.{tpl_id}"));
                let icon = doc_icon_or_palette(
                    tpl.custom_icon.as_ref(),
                    tpl.fallback_svg,
                    16.0,
                    16.0,
                    palette,
                );
                menu = menu.child(
                    div()
                        .id(ElementId::NamedInteger(
                            SharedString::new_static("starter-bar-template-item"),
                            ui::hash(&(pane_idx, tpl_id.as_str())),
                        ))
                        .snapshot(item_snap, Some("desktop.workbench"))
                        .snapshot_text(label.clone())
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .h(px(28.0))
                        .flex_shrink(0.0)
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .text_color(palette.text_primary)
                        .hover(move |s| s.bg(palette.hover_overlay))
                        .child(icon)
                        .child(div().min_w_0().truncate().child(label))
                        .on_click(move |_, _, app| {
                            let tpl_id = tpl_id.clone();
                            let close_key = close_key.clone();
                            let _ = click_shell.update(app, |view, cx| {
                                view.page_footer_cache
                                    .borrow_mut()
                                    .starter_template_menu_open
                                    .remove(&close_key);
                                cx.notify();
                                let (target_pane, target_ws, target_doc) = &close_key;
                                if view.is_workspace_readonly()
                                    || view.state.store.active_workspace().id != *target_ws
                                {
                                    return;
                                }
                                if let Some(pane) = view.state.split.panes.get(*target_pane)
                                    && pane.active_route().doc_id() == Some(target_doc.as_str())
                                {
                                    view.state.split.focus_pane(*target_pane);
                                    view.sync_editors(cx);
                                    let now = view.state.next_timestamp_ms();
                                    if view
                                        .state
                                        .store
                                        .apply_template_to_empty_doc(&tpl_id, target_doc, now)
                                    {
                                        view.sync_editors(cx);
                                        view.flush_persistence();
                                        cx.notify();
                                    }
                                }
                            });
                        }),
                );
            }
        }
        let create = shell.clone();
        let workspace = ws_id.to_owned();
        let key = (pane_idx, workspace.clone(), doc_id.to_owned());
        let close = shell.clone();
        menu = menu
            .child(
                div()
                    .h(px(1.0))
                    .flex_shrink(0.0)
                    .my(px(4.0))
                    .bg(palette.border),
            )
            .child(
                template_row(
                    starter_id(pane_idx, "starter-bar-new-template"),
                    starter_snap(pane_idx, ".new_template"),
                    snapshot.new_template.into(),
                    palette,
                    None,
                )
                .on_click(move |_, _, app| {
                    let _ = create.update(app, |view, cx| {
                        if view.state.store.active_workspace().id != workspace
                            || view
                                .state
                                .split
                                .panes
                                .get(pane_idx)
                                .and_then(|pane| pane.active_route().doc_id())
                                != Some(key.2.as_str())
                        {
                            return;
                        }
                        view.page_footer_cache
                            .borrow_mut()
                            .starter_template_menu_open
                            .remove(&key);
                        view.state.split.focus_pane(pane_idx);
                        create_template(view, cx);
                    });
                }),
            );
        let key = (pane_idx, ws_id.to_owned(), doc_id.to_owned());
        root = root.child(menu_popover(
            bounds,
            OverlayPlacement::Start,
            menu,
            menu_focus,
            move |_, app| {
                let _ = close.update(app, |view, cx| {
                    view.page_footer_cache
                        .borrow_mut()
                        .starter_template_menu_open
                        .remove(&key);
                    cx.notify();
                });
            },
        ));
    }

    root
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{auth::AccountAccess, remote::RemoteWorkspace};
    use affine_store::{AccountScope, directory::DocMode};
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
    };
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px,
        size,
    };
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, WorkspaceKind,
        cloud::CloudBinding,
        doc_store::{PendingUpdates, SessionWriter},
        register_desktop_fonts,
        split_view::DocViewMode,
        workbench::{DesktopShellView, StoredWorkspaces},
    };

    #[test]
    fn stale_starter_template_menu_refuses_to_overwrite_non_empty_doc() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let (handle, empty_id) = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
            assert!(state.store.set_doc_is_template("doc-arch", true));
            let empty_id = state.create_new_doc(DocMode::Page);
            state.open_doc_in_active_pane(&empty_id);
            let handle = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .expect("desktop window");
            (handle, empty_id)
        });
        let window = platform.windows().into_iter().next().expect("window");
        window.request_frame();
        platform.run_until_parked();

        // 1. Open the StarterBar template menu on the empty doc.
        let tpl_btn = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements["desktop.page_footer.starter_bar.template"]
                        .bounds
                })
                .expect("template button")
        });
        window.simulate_click(point(
            px(tpl_btn.x + tpl_btn.width / 2.0),
            px(tpl_btn.y + tpl_btn.height / 2.0),
        ));
        window.request_frame();
        let option_bounds = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements
                        ["desktop.page_footer.starter_bar.template_item.doc-arch"]
                        .bounds
                })
                .expect("template option")
        });

        // 2. Simulate another path/collaborator writing a paragraph and setting a tag
        //    into the target doc while the old StarterBar template menu is still on screen.
        let (expected_title, expected_tags) = app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    let note_id = view
                        .state
                        .store
                        .get_doc(&empty_id)
                        .expect("target doc")
                        .note_id
                        .clone();
                    let entry = view
                        .state
                        .store
                        .docs
                        .get_mut(&empty_id)
                        .expect("target mut");
                    entry
                        .session
                        .add_block(
                            "p-concurrent",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Authored after menu opened".into(),
                            },
                            Some(&note_id),
                            None,
                            1,
                        )
                        .expect("insert concurrent paragraph");
                    entry.snapshot = entry.session.read_page_snapshot().expect("snapshot");
                    assert!(view.toggle_doc_tag(&empty_id, "tag-rust"));
                    let entry = view.state.store.get_doc(&empty_id).expect("target");
                    (entry.meta.title.clone(), entry.meta.tags.clone())
                })
                .expect("write concurrent content")
        });

        // 3. Direct store guard and clicking the stale menu option must both refuse overwrite.
        let direct_applied = app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    view.state.store.apply_template_to_empty_doc(
                        "doc-arch",
                        &empty_id,
                        1_765_000_002_000,
                    )
                })
                .expect("direct apply")
        });
        assert!(
            !direct_applied,
            "apply_template_to_empty_doc must return false once target doc has content"
        );

        window.simulate_click(point(
            px(option_bounds.x + option_bounds.width / 2.0),
            px(option_bounds.y + option_bounds.height / 2.0),
        ));
        window.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    let entry = view
                        .state
                        .store
                        .get_doc(&empty_id)
                        .expect("target after click");
                    assert_eq!(entry.meta.title, expected_title, "title must be preserved");
                    assert_eq!(entry.meta.tags, expected_tags, "tags must be preserved");
                    let snapshot = entry.session.read_page_snapshot().expect("snapshot");
                    let has_authored = snapshot.root.as_ref().is_some_and(|root| {
                        root.walk().any(|node| match &node.content {
                            BlockContent::Paragraph { text, .. } => {
                                text.plain == "Authored after menu opened"
                            }
                            _ => false,
                        })
                    });
                    assert!(
                        has_authored,
                        "authored paragraph must remain intact after clicking stale template option"
                    );
                })
                .expect("verify preserved")
        });
    }

    #[test]
    fn stale_starter_edgeless_badge_respects_revoked_cloud_write_permission() {
        const TIME: i64 = 1_765_000_000_000;
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let editor_updates = PendingUpdates::default();
        let (handle, empty_id, session, scope, workspace_id) = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            let (mut state, mut sessions) = DesktopAppState::open_local(
                &StoredWorkspaces::new(),
                ThemeMode::Light,
                "2026-12-08",
                TIME,
            )
            .expect("open workspace");
            let workspace_id = state.store.active_workspace().id.clone();
            let index = sessions
                .iter()
                .position(|(id, _)| id == &workspace_id)
                .expect("active session");
            let (_, mut raw_session) = sessions.swap_remove(index);
            let _ = raw_session.drain_persist_updates();
            let session = Arc::new(Mutex::new(raw_session));
            state.store.bind_writer(SessionWriter::new(
                &workspace_id,
                session.clone(),
                editor_updates.clone(),
                TIME,
            ));
            state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
            let empty_id = state.create_new_doc(DocMode::Page);
            state.open_doc_in_active_pane(&empty_id);
            let scope = AccountScope {
                origin: "https://example.com".parse().expect("origin"),
                user_id: "reader".into(),
            };
            let handle = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .expect("desktop window");
            (handle, empty_id, session, scope, workspace_id)
        });
        let window = platform.windows().into_iter().next().expect("window");
        window.request_frame();
        platform.run_until_parked();

        // Capture [Edgeless] bounds while the cloud workspace is still writable.
        let edgeless_bounds = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements["desktop.page_footer.starter_bar.edgeless"]
                        .bounds
                })
                .expect("edgeless bounds")
        });

        // Revoke cloud write permission WITHOUT requesting a new frame (stale [Edgeless] button).
        let (meta_rev_before, pending_before) = app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    view.cloud.active_scope = Some(scope.clone());
                    view.cloud
                        .access
                        .insert(scope.clone(), AccountAccess::Active);
                    view.cloud
                        .accounts
                        .entry(scope.clone())
                        .or_default()
                        .workspaces
                        .push(RemoteWorkspace {
                            id: "remote-ws".into(),
                            name: "Team Cloud".into(),
                            read_only: true,
                        });
                    view.cloud.binding = Some(CloudBinding {
                        scope,
                        remote_id: "remote-ws".into(),
                        shell_id: workspace_id,
                        session: session.clone(),
                        editor_updates: editor_updates.clone(),
                        doc_id: None,
                        collaborators: Vec::new(),
                        #[cfg(target_arch = "wasm32")]
                        web_root_revision: None,
                        #[cfg(target_arch = "wasm32")]
                        web_doc_revisions: Default::default(),
                    });
                    assert!(view.is_cloud_workspace_readonly());
                    assert!(!view.state.store.is_readonly_sqlite());
                    let _ = session.lock().expect("session").drain_persist_updates();
                    editor_updates.lock().expect("updates").clear();
                    (
                        view.state.store.derived.meta_rev,
                        editor_updates.lock().expect("updates").len(),
                    )
                })
                .expect("revoke write permission")
        });

        // Click the stale [Edgeless] button on the already-rendered frame.
        window.simulate_click(point(
            px(edgeless_bounds.x + edgeless_bounds.width / 2.0),
            px(edgeless_bounds.y + edgeless_bounds.height / 2.0),
        ));
        window.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert_eq!(
                        view.state
                            .store
                            .get_doc(&empty_id)
                            .expect("doc")
                            .meta
                            .default_mode,
                        DocMode::Page,
                        "revoked cloud write permission must block persisting DocMode::Edgeless"
                    );
                    assert_eq!(
                        view.state.split.active().active_mode(),
                        DocViewMode::Page,
                        "stale Edgeless click in read-only cloud workspace must not switch mode"
                    );
                    assert_eq!(
                        view.state.store.derived.meta_rev, meta_rev_before,
                        "store meta_rev must remain unchanged"
                    );
                    assert_eq!(
                        editor_updates.lock().expect("updates").len(),
                        pending_before,
                        "pending write queue must remain untouched"
                    );
                    assert!(
                        session
                            .lock()
                            .expect("session")
                            .drain_persist_updates()
                            .is_empty(),
                        "session persist queue must remain empty"
                    );
                })
                .expect("verify readonly guard")
        });
    }
}
