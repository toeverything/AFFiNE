//! Empty non-template Page `StarterBar` (`Start with: [Template] [Edgeless]`).

use std::rc::Rc;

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
    contributions::{pane_visit_and_mode, run_editor_action},
    doc_store::{DesktopDocStore, ExplorerIconData},
    motion::anchored_overlay::{OverlayPlacement, TriggerBounds},
    sidebar::{
        popover::{measure_trigger, menu_popover},
        template_menu::{
            HOW_TO_USE_TEMPLATE_URL, TemplateEmptyLinkFocus, create_template, template_empty_row,
            template_row, trap_template_empty_tab,
        },
    },
    split_view::{DocViewMode, PaneId},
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
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let image = ui_kit::polychrome_svg::svg_render_image(self.svg, window, app);
        match image {
            Some(image) => ui::img(image)
                .size(px(BADGE_ICON_SIZE))
                .flex_shrink(0.0)
                .into_any_element(),
            None => self.fallback.into_any_element(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct StarterBarContribBadge {
    id: &'static str,
    editor_action_id: &'static str,
    label: &'static str,
    icon_svg: &'static str,
    accent_icon: bool,
}

pub(super) struct StarterTemplateSnapshot {
    id: String,
    label: SharedString,
    custom_icon: Option<ExplorerIconData>,
    fallback_svg: &'static [u8],
}

pub(super) struct StarterBarSnapshot {
    pane_id: PaneId,
    visit: (u64, u64),
    focus: FocusHandle,
    no_templates: &'static str,
    new_template: &'static str,
    theme: ThemeMode,
    contrib_badges: Rc<[StarterBarContribBadge]>,
    templates: Rc<[StarterTemplateSnapshot]>,
}

impl StarterBarSnapshot {
    pub(super) fn visit_key(&self) -> (PaneId, (u64, u64)) {
        (self.pane_id, self.visit)
    }

    pub(super) fn contrib_badges(&self) -> &[StarterBarContribBadge] {
        &self.contrib_badges
    }
}

pub(super) fn snapshot_starter_bar(
    shell: &DesktopShellView,
    pane_idx: usize,
    doc_id: &str,
    locale: Locale,
    template_menu_open: bool,
    cx: &App,
) -> StarterBarSnapshot {
    let (pane_id, visit) = shell
        .state
        .split
        .panes
        .get(pane_idx)
        .map(|pane| {
            let visit = (
                pane.active_tab().id,
                pane.history.current().map_or(0, |entry| entry.seq),
            );
            (pane.id, visit)
        })
        .unwrap_or((0, (0, 0)));
    let contrib_badges: Rc<[StarterBarContribBadge]> =
        if shell.contributions.starter_bar_actions.is_empty() {
            Rc::from([])
        } else {
            let scope = shell.doc_scope(doc_id);
            shell
                .contributions
                .starter_bar_actions
                .iter()
                .filter_map(|badge| {
                    let editor_action = shell
                        .contributions
                        .actions
                        .iter()
                        .find(|action| action.action.id == badge.editor_action_id)?;
                    editor_action
                        .shows(&scope, cx)
                        .then(|| StarterBarContribBadge {
                            id: badge.id,
                            editor_action_id: badge.editor_action_id,
                            label: badge.label(locale),
                            icon_svg: badge.icon.svg,
                            accent_icon: badge.accent_icon,
                        })
                })
                .collect::<Vec<_>>()
                .into()
        };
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
        pane_id,
        visit,
        focus: shell.page_header_focus.clone(),
        no_templates: Key::ShellMenuNoTemplates.t(locale),
        new_template: Key::ShellMenuNewTemplate.t(locale),
        theme: shell.state.theme,
        contrib_badges,
        templates,
    }
}

/// Whether `doc_id` in `pane_idx` should show the empty non-template Page `StarterBar`.
pub(super) fn should_show_starter_bar(
    shell: &DesktopShellView,
    pane_idx: usize,
    doc_id: &str,
) -> bool {
    let Some(pane) = shell.state.split.panes.get(pane_idx) else {
        return false;
    };
    if pane.active_mode() != DocViewMode::Page
        || shell.is_pane_readonly(pane.id, pane.active_tab().id, doc_id)
    {
        return false;
    }
    let Some(entry) = shell.state.store.get_doc(doc_id) else {
        return false;
    };
    if entry.meta.trashed || shell.state.store.doc_is_template(doc_id) {
        return false;
    }
    let ws_id = shell.state.store.active_workspace().id.as_str();
    DesktopDocStore::is_snapshot_empty(entry.snapshot())
        && !shell.editor_host.pane_has_content(pane.id, ws_id, doc_id)
}

#[allow(clippy::too_many_arguments)]
fn trigger_starter_bar_action(
    shell: &WeakEntity<DesktopShellView>,
    pane_id: PaneId,
    visit: (u64, u64),
    ws_id: &str,
    doc_id: &str,
    badge_id: &'static str,
    editor_action_id: &'static str,
    window: &mut Window,
    app: &mut App,
) {
    let Some(entity) = shell.upgrade() else {
        return;
    };
    let (editor, scope, visible) = {
        let view = entity.read(app);
        if view.workbench_input_blocked(window, app)
            || view.state.store.active_workspace().id != ws_id
        {
            return;
        }
        let Some(pane) = view.state.split.panes.iter().find(|p| p.id == pane_id) else {
            return;
        };
        if pane.active_route().doc_id() != Some(doc_id)
            || pane_visit_and_mode(view, pane_id) != Some((visit, DocViewMode::Page))
            || view.is_pane_readonly(pane_id, visit.0, doc_id)
        {
            return;
        }
        let Some(entry) = view.state.store.get_doc(doc_id) else {
            return;
        };
        if entry.meta.trashed
            || view.state.store.doc_is_template(doc_id)
            || !view.state.store.is_doc_empty(doc_id)
        {
            return;
        }
        let Some(live) = view.live_pane(pane_id) else {
            return;
        };
        if live.readonly || live.scope.doc_id != doc_id {
            return;
        }
        let Some(editor) = live.editor.upgrade() else {
            return;
        };
        if editor
            .read(app)
            .shared_page_snapshot()
            .is_some_and(|snap| !DesktopDocStore::is_snapshot_empty(&snap))
        {
            return;
        }
        let registered = view
            .contributions
            .starter_bar_actions
            .iter()
            .any(|badge| badge.id == badge_id && badge.editor_action_id == editor_action_id);
        if !registered {
            return;
        }
        let Some(action) = view
            .contributions
            .actions
            .iter()
            .find(|action| action.action.id == editor_action_id)
        else {
            return;
        };
        (editor, live.scope, action.visible.clone())
    };
    if !visible.as_ref().is_none_or(|f| f(&scope, app)) {
        return;
    }
    let event = editor.update(app, |view, cx| {
        view.focus_first_paragraph_and_build_host_action_event(editor_action_id, window, cx)
    });
    if let Some(event) = event {
        let shell = shell.clone();
        app.defer(move |cx| run_editor_action(&shell, pane_id, event, cx));
    }
}

fn contrib_badge_icon_color(
    theme: ThemeMode,
    palette: &DesktopPalette,
    accent_icon: bool,
) -> ui::Hsla {
    if accent_icon {
        let tokens = crate::theme_tokens_for(theme);
        crate::theme_color(tokens, "--affine-v2-icon-activated", tokens.primary)
    } else {
        palette.text_primary
    }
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
            .snapshot(snap, Some(ui::snap_id!("desktop.workbench")))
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
    let mono_icon = |icon: &'static [u8], color: ui::Hsla| {
        svg()
            .data(icon)
            .size(px(BADGE_ICON_SIZE))
            .flex_shrink(0.0)
            .text_color(color)
    };

    let template_badge = badge(
        starter_id(pane_idx, "starter-bar-template"),
        starter_snap(pane_idx, ".template"),
        Key::DocPageHeaderTemplate.t(locale),
        template_menu_open,
    )
    .child(ui::ViewElement::new(ColoredBadgeIcon {
        svg: icons::TEMPLATE_COLORED,
        fallback: mono_icon(icons::TEMPLATE.svg.as_bytes(), palette.text_primary),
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
    .child(mono_icon(
        icons::EDGELESS.svg.as_bytes(),
        palette.text_primary,
    ))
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

    let mut badges_row = div().flex().items_center().gap(px(12.0));
    for item in snapshot.contrib_badges.iter() {
        let contrib_shell = shell.clone();
        let contrib_ws = ws_id.to_owned();
        let contrib_doc = doc_id.to_owned();
        let pane_id = snapshot.pane_id;
        let visit = snapshot.visit;
        let badge_id = item.id;
        let editor_action_id = item.editor_action_id;
        badges_row = badges_row.child(
            badge(
                starter_id(pane_idx, item.id),
                starter_snap(pane_idx, &format!(".{}", item.id)),
                item.label,
                false,
            )
            .child(mono_icon(
                item.icon_svg.as_bytes(),
                contrib_badge_icon_color(snapshot.theme, &palette, item.accent_icon),
            ))
            .on_click(move |_, window, app| {
                trigger_starter_bar_action(
                    &contrib_shell,
                    pane_id,
                    visit,
                    &contrib_ws,
                    &contrib_doc,
                    badge_id,
                    editor_action_id,
                    window,
                    app,
                );
            }),
        );
    }
    badges_row = badges_row.child(template_badge).child(edgeless_badge);

    let mut root = div()
        .id(starter_id(pane_idx, "starter-bar-root"))
        .snapshot(
            starter_snap(pane_idx, ""),
            Some(ui::snap_id!("desktop.workbench")),
        )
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
                .child(badges_row),
        );

    if template_menu_open {
        let mut menu = div()
            .id(starter_id(pane_idx, "starter-bar-template-menu"))
            .snapshot(
                starter_snap(pane_idx, ".template_menu"),
                Some(ui::snap_id!("desktop.workbench")),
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
            let link_shell = shell.clone();
            let link_key = (pane_idx, ws_id.to_owned(), doc_id.to_owned());
            let link_focus = TemplateEmptyLinkFocus::default();
            menu = menu.child(template_empty_row(
                starter_id(pane_idx, "starter-bar-template-empty"),
                starter_snap(pane_idx, ".template_empty"),
                starter_id(pane_idx, "starter-bar-template-empty-link"),
                starter_snap(pane_idx, ".template_empty.link"),
                Some(starter_snap(pane_idx, ".template_menu")),
                snapshot.no_templates.into(),
                (snapshot.theme, palette),
                link_focus.clone(),
                move |_, app| {
                    let _ = link_shell.update(app, |view, cx| {
                        view.page_footer_cache
                            .borrow_mut()
                            .starter_template_menu_open
                            .remove(&link_key);
                        cx.notify();
                    });
                    app.open_url(HOW_TO_USE_TEMPLATE_URL);
                },
            ));
            menu = trap_template_empty_tab(menu, menu_focus.clone(), link_focus);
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
                        .snapshot(item_snap, Some(ui::snap_id!("desktop.workbench")))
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
                        .try_session_mut()
                        .unwrap()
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
                    {
                        let snap = entry
                            .try_session()
                            .unwrap()
                            .read_page_snapshot_arc()
                            .expect("snapshot");
                        entry.set_snapshot(snap);
                    }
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
                    let snapshot = entry
                        .try_session()
                        .unwrap()
                        .read_page_snapshot()
                        .expect("snapshot");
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

    #[test]
    fn starter_bar_contrib_badges_independent_of_backlinks_and_pane_scoped() {
        use std::{
            cell::{Cell, RefCell},
            rc::Rc,
        };

        use playground::HostAction;
        use ui::{Context, InteractiveElement, IntoElement, Render, Styled, Window, div};
        use ui_tokens::icons;

        use crate::{EditorAction, EditorActionEvent, StarterBarAction, WindowContributions};

        struct StubStarterPanel;
        impl Render for StubStarterPanel {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("contrib.sample_starter_panel")
                    .snapshot(
                        ui::snap_id!("contrib.sample_starter_panel"),
                        Some(ui::snap_id!("desktop.workbench")),
                    )
                    .w(px(240.0))
                    .h(px(80.0))
            }
        }

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let visible_flag = Rc::new(Cell::new(true));
        let started_events: Rc<RefCell<Vec<(String, Option<String>, Bounds<ui::Pixels>)>>> =
            Rc::default();

        let (handle, empty_doc_id, no_para_doc_id) = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
            // Disable bi-directional links: StarterBar must remain independent!
            state.editor_settings.display_bi_directional_link = false;

            let empty_doc_id = state.create_new_doc(DocMode::Page);
            let no_para_doc_id = state.create_new_doc(DocMode::Page);
            // Strip the initial paragraph from `no_para_doc_id` so its Note has 0 children.
            if let Some(entry) = state.store.docs.get_mut(&no_para_doc_id) {
                let first_para = entry.snapshot().root.as_ref().and_then(|r| {
                    r.children.iter().find_map(|c| {
                        if let BlockContent::Note { .. } = c.content {
                            c.children.first().map(|p| (c.id.clone(), p.id.clone()))
                        } else {
                            None
                        }
                    })
                });
                if let Some((note_id, pid)) = first_para {
                    entry
                        .try_session_mut()
                        .unwrap()
                        .delete_block_subtree(&note_id, &pid, 1)
                        .expect("delete para");
                    {
                        let snap = entry
                            .try_session()
                            .unwrap()
                            .read_page_snapshot_arc()
                            .expect("snapshot");
                        entry.set_snapshot(snap);
                    }
                }
            }
            state.open_doc_in_active_pane(&empty_doc_id);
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
            (handle, empty_doc_id, no_para_doc_id)
        });
        let window = platform.windows().into_iter().next().expect("window");
        window.request_frame();
        platform.run_until_parked();

        // 1. With backlinks disabled and zero contributions: StarterBar shows [Template] & [Edgeless]
        //    with zero backlink toggle, zero contributed badges, and exact 54pt height (no jump).
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let els = &window.frame_snapshot().elements;
                    assert!(
                        els.contains_key("desktop.page_footer.starter_bar.template"),
                        "StarterBar must show even when display_bi_directional_link is false"
                    );
                    assert!(
                        !els.contains_key("desktop.page_footer.toggle"),
                        "bi-directional links toggle must stay hidden when setting is off"
                    );
                    assert!(
                        !els.contains_key("desktop.page_footer.starter_bar.contrib.sample_starter")
                    );
                    let footer_h = els["desktop.page_footer"].bounds.height;
                    assert!(
                        (footer_h - 54.0).abs() <= 1.0,
                        "starter-only footer height must match 54pt estimate (got {footer_h})"
                    );
                })
                .expect("check zero contrib");
        });

        // 2. Register neutral EditorAction + StarterBarAction; verify badge renders before [Template].
        {
            let visible_flag = visible_flag.clone();
            let started_events = started_events.clone();
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        shell.configure_for_test(|contrib: &mut WindowContributions<'_>| {
                            contrib.add_editor_action(EditorAction {
                                action: HostAction {
                                    id: "contrib.sample_editor",
                                    label: "Sample Editor",
                                    description: "Sample",
                                    group: "Sample",
                                    icon: "edit",
                                    keywords: &[],
                                    show_label: true,
                                    accent: false,
                                    icon_svg: None,
                                },
                                format_toolbar: false,
                                slash_menu: false,
                                empty_paragraph: false,
                                edgeless_selection: false,
                                code_block_toolbar: false,
                                image_block_toolbar: false,
                                visible: Some(Rc::new(move |_, _| visible_flag.get())),
                                run: Rc::new(move |event: &EditorActionEvent, cx| {
                                    started_events.borrow_mut().push((
                                        event.editor.scope().doc_id.clone(),
                                        event.block_id.clone(),
                                        event.anchor,
                                    ));
                                    Some(cx.new(|_| StubStarterPanel).into())
                                }),
                            });
                            contrib.add_starter_bar_action(StarterBarAction {
                                id: "contrib.sample_starter",
                                editor_action_id: "contrib.sample_editor",
                                label: "Sample Starter",
                                label_in: None,
                                icon: icons::EDIT,
                                accent_icon: false,
                            });
                        });
                        cx.notify();
                    })
                    .expect("register starter action");
            });
        }
        window.request_frame();
        platform.run_until_parked();

        let (starter_b, tpl_b) = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let els = &window.frame_snapshot().elements;
                    (
                        els["desktop.page_footer.starter_bar.contrib.sample_starter"].bounds,
                        els["desktop.page_footer.starter_bar.template"].bounds,
                    )
                })
                .expect("starter bounds")
        });
        assert!(
            starter_b.x < tpl_b.x,
            "contributed starter badge must appear before [Template]"
        );

        // 3. Split view (same-doc dual pane first, then no-para doc in pane 1):
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell
                        .state
                        .open_doc_in_split_with_mode(empty_doc_id.clone(), DocViewMode::Page);
                    shell.state.split.focus_pane(1);
                    cx.notify();
                })
                .expect("open same-doc split");
        });
        window.request_frame();
        platform.run_until_parked();

        // Locking pane 0 hides StarterBar on pane 0 while pane 1 (same doc) still shows it!
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let pane0_id = shell.state.split.panes[0].id;
                    let tab0_id = shell.state.split.panes[0].active_tab().id;
                    assert!(shell.toggle_pane_lock(pane0_id, tab0_id, &empty_doc_id));
                    cx.notify();
                })
                .expect("lock pane 0");
        });
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let els = &window.frame_snapshot().elements;
                    assert!(
                        !els.contains_key("desktop.page_footer.starter_bar"),
                        "single-document lock must hide StarterBar on locked pane 0"
                    );
                    assert!(
                        !els.contains_key("desktop.page_footer"),
                        "when both StarterBar and backlinks are hidden, footer slot must be absent"
                    );
                    assert!(
                        els.contains_key(
                            "desktop.pane.1.page_footer.starter_bar.contrib.sample_starter"
                        ),
                        "unlocked pane 1 showing the same doc must still show StarterBar"
                    );
                })
                .expect("verify same-doc dual pane lock");
        });

        // Unlock pane 0 and switch pane 1 to `no_para_doc_id` (pane 1 stays focused).
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let pane0_id = shell.state.split.panes[0].id;
                    let tab0_id = shell.state.split.panes[0].active_tab().id;
                    assert!(!shell.toggle_pane_lock(pane0_id, tab0_id, &empty_doc_id));
                    shell.state.open_doc_in_active_pane(&no_para_doc_id);
                    cx.notify();
                })
                .expect("unlock pane 0 and open no_para in pane 1");
        });
        window.request_frame();
        platform.run_until_parked();

        // Click pane 0's (non-focused pane!) starter badge on `empty_doc_id` (existing empty paragraph):
        // must perform 0 CRDT writes and open the anchored panel for `empty_doc_id`.
        let (pane0_badge, commits_before) = app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let pane0_id = shell.state.split.panes[0].id;
                    let commits = shell
                        .editor_host
                        .pane_entity(pane0_id)
                        .expect("pane 0 editor")
                        .read(cx)
                        .local_commits();
                    let bounds = window.frame_snapshot().elements
                        ["desktop.page_footer.starter_bar.contrib.sample_starter"]
                        .bounds;
                    (bounds, commits)
                })
                .expect("pane 0 state")
        });
        window.simulate_click(point(
            px(pane0_badge.x + pane0_badge.width / 2.0),
            px(pane0_badge.y + pane0_badge.height / 2.0),
        ));
        window.request_frame();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let pane0_id = shell.state.split.panes[0].id;
                    let commits_after = shell
                        .editor_host
                        .pane_entity(pane0_id)
                        .expect("pane 0 editor")
                        .read(cx)
                        .local_commits();
                    assert_eq!(
                        commits_after, commits_before,
                        "clicking StarterBar on a doc with an existing empty paragraph must do 0 CRDT writes"
                    );
                    assert!(
                        window
                            .frame_snapshot()
                            .elements
                            .contains_key("contrib.sample_starter_panel"),
                        "clicking non-focused pane StarterBar badge must open anchored panel"
                    );
                })
                .expect("verify pane 0 click");
        });
        assert_eq!(started_events.borrow().len(), 1);
        assert_eq!(started_events.borrow()[0].0, empty_doc_id);
        assert!(started_events.borrow()[0].1.is_some());

        // 4. Click pane 1's starter badge on `no_para_doc_id` (no paragraph yet): creates 1 paragraph,
        //    lays it out immediately so the event anchor matches the new paragraph's caret window
        //    coordinates (not a zero-size canvas-origin fallback), and opens the anchored panel.
        let pane1_badge = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements
                        ["desktop.pane.1.page_footer.starter_bar.contrib.sample_starter"]
                        .bounds
                })
                .expect("pane 1 badge")
        });
        window.simulate_click(point(
            px(pane1_badge.x + pane1_badge.width / 2.0),
            px(pane1_badge.y + pane1_badge.height / 2.0),
        ));
        window.request_frame();
        platform.run_until_parked();
        assert_eq!(started_events.borrow().len(), 2);
        assert_eq!(started_events.borrow()[1].0, no_para_doc_id);
        assert!(started_events.borrow()[1].1.is_some());
        let no_para_anchor = started_events.borrow()[1].2;
        assert!(
            no_para_anchor.size.height > px(0.0),
            "newly created paragraph anchor must have real caret height, got {no_para_anchor:?}"
        );
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let caret = window
                        .frame_snapshot()
                        .elements
                        .get("page.local_caret")
                        .expect("caret rendered for newly created paragraph")
                        .bounds;
                    assert!(
                        (f32::from(no_para_anchor.origin.x) - caret.x).abs() <= 2.0
                            && (f32::from(no_para_anchor.origin.y) - caret.y).abs() <= 2.0
                            && (f32::from(no_para_anchor.size.height) - caret.height).abs() <= 2.0,
                        "no-paragraph StarterBar anchor ({no_para_anchor:?}) must match new paragraph caret window bounds ({caret:?})"
                    );
                })
                .expect("verify new paragraph caret anchor");
        });

        // 4b. Open a second tab of the SAME `empty_doc_id` in pane 0 (different tab visit, same
        //     visual footer fields): footer_content_key must invalidate the stale click closure so
        //     clicking the starter badge on the second tab succeeds.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let ws_scope = shell.state.current_scope();
                    shell.state.split.panes[0].push_tab(
                        ws_scope,
                        crate::DesktopRoute::Doc(empty_doc_id.clone()),
                        crate::split_view::DocViewMode::Page,
                    );
                    cx.notify();
                })
                .expect("open second same-doc tab in pane 0");
        });
        window.request_frame();
        platform.run_until_parked();
        let pane0_tab2_badge = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements
                        ["desktop.page_footer.starter_bar.contrib.sample_starter"]
                        .bounds
                })
                .expect("pane 0 second-tab badge")
        });
        window.simulate_click(point(
            px(pane0_tab2_badge.x + pane0_tab2_badge.width / 2.0),
            px(pane0_tab2_badge.y + pane0_tab2_badge.height / 2.0),
        ));
        window.request_frame();
        platform.run_until_parked();
        assert_eq!(
            started_events.borrow().len(),
            3,
            "clicking StarterBar on a second tab of the same doc in the same pane must dispatch"
        );
        assert_eq!(started_events.borrow()[2].0, empty_doc_id);

        // 5. Remote write arrives before clicking an already-rendered StarterBar badge: must reject!
        let pane0_stale_badge = app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    let bounds = window.frame_snapshot().elements
                        ["desktop.page_footer.starter_bar.contrib.sample_starter"]
                        .bounds;
                    let note_id = shell
                        .state
                        .store
                        .get_doc(&empty_doc_id)
                        .expect("doc")
                        .note_id
                        .clone();
                    let entry = shell
                        .state
                        .store
                        .docs
                        .get_mut(&empty_doc_id)
                        .expect("doc mut");
                    entry
                        .try_session_mut()
                        .unwrap()
                        .add_block(
                            "p-remote-written",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Written remotely before click".into(),
                            },
                            Some(&note_id),
                            None,
                            99,
                        )
                        .expect("remote add block");
                    {
                        let snap = entry
                            .try_session()
                            .unwrap()
                            .read_page_snapshot_arc()
                            .expect("snapshot");
                        entry.set_snapshot(snap);
                    }
                    bounds
                })
                .expect("simulate remote write")
        });
        window.simulate_click(point(
            px(pane0_stale_badge.x + pane0_stale_badge.width / 2.0),
            px(pane0_stale_badge.y + pane0_stale_badge.height / 2.0),
        ));
        window.request_frame();
        platform.run_until_parked();
        assert_eq!(
            started_events.borrow().len(),
            3,
            "clicking StarterBar after a remote write made the doc non-empty must be rejected"
        );
    }

    #[test]
    fn starter_bar_action_accent_icon_uses_activated_icon_token() {
        use ui_tokens::{ThemeMode, icons};

        use crate::StarterBarAction;

        let base = StarterBarAction {
            id: "contrib.accent_test",
            editor_action_id: "contrib.editor",
            label: "Accent",
            label_in: None,
            icon: icons::EDIT,
            accent_icon: false,
        };
        assert!(!base.accent_icon);
        let accented = base.clone().with_accent_icon(true);
        assert!(accented.accent_icon);

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = crate::palette_for(mode);
            let tokens = crate::theme_tokens_for(mode);
            let expected_activated =
                crate::theme_color(tokens, "--affine-v2-icon-activated", tokens.primary);
            assert_eq!(
                super::contrib_badge_icon_color(mode, &palette, base.accent_icon),
                palette.text_primary
            );
            assert_eq!(
                super::contrib_badge_icon_color(mode, &palette, accented.accent_icon),
                expected_activated
            );
        }
    }
}
