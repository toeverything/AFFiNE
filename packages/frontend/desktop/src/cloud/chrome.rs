//! Desktop sync status and live presence.

use std::rc::Rc;

use affine_client::auth::AccountAccess;
use affine_i18n::Key;
use blocksuite_playground_doc::awareness::AwarenessPayload;
use playground::{PlaygroundTheme, PlaygroundView};
use ui::prelude::FluentBuilder as _;
use ui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, Render, RenderOnce, SharedString, SnapshotId,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, div, px,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled as _;

use super::view::{action_button, note};
use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds},
    sidebar::popover::measure_trigger,
    split_view::PaneId,
};

pub(crate) fn recovery_banner(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> Option<AnyElement> {
    #[cfg(target_arch = "wasm32")]
    if shell.cloud.web_storage_failed {
        let message = Key::CollabSurfacesWebStorageSaveFailed.t(shell.state.locale());
        return Some(
            div()
                .id("desktop.shell.workspace_save_failed")
                .snapshot(
                    "desktop.shell.workspace_save_failed",
                    Some("desktop.workbench"),
                )
                .snapshot_text(message)
                .flex()
                .items_center()
                .h(px(40.0))
                .flex_shrink(0.0)
                .px(px(12.0))
                .bg(warning_color(shell, palette))
                .border_b_1()
                .border_color(palette.border)
                .child(note(message, palette))
                .into_any_element(),
        );
    }
    if let Some(message) = shell.cloud.workspace_error.as_deref() {
        return Some(
            div()
                .id("desktop.shell.workspace_open_failed")
                .snapshot(
                    "desktop.shell.workspace_open_failed",
                    Some("desktop.workbench"),
                )
                .snapshot_text(message)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .h(px(40.0))
                .flex_shrink(0.0)
                .px(px(12.0))
                .bg(warning_color(shell, palette))
                .border_b_1()
                .border_color(palette.border)
                .child(note(message, palette))
                .child(
                    action_button(
                        "desktop.shell.workspace_open_failed_dismiss",
                        Key::CollabSurfacesDismiss.t(shell.state.locale()),
                        palette,
                        false,
                        false,
                    )
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.cloud.workspace_error = None;
                        cx.notify();
                    })),
                )
                .into_any_element(),
        );
    }
    let active_shell_id = &shell.state.store.active_workspace().id;
    let binding = shell.cloud.active_cloud_binding(active_shell_id)?;
    if shell.cloud.access(&binding.scope) != AccountAccess::ReauthRequired
        || shell.cloud.active_access(active_shell_id)? != AccountAccess::ReauthRequired
    {
        return None;
    }
    let scope = binding.scope.clone();
    let lang = &shell.state.display_language;
    Some(
        div()
            .id("desktop.shell.session_expired")
            .snapshot("desktop.shell.session_expired", Some("desktop.workbench"))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .h(px(40.0))
            .flex_shrink(0.0)
            .px(px(12.0))
            .bg(warning_color(shell, palette))
            .border_b_1()
            .border_color(palette.border)
            .child(note(
                Key::CollabSurfacesSessionExpiredNotice.t(Locale::parse(lang)),
                palette,
            ))
            .child(
                action_button(
                    "desktop.shell.session_sign_in",
                    Key::ShellWorkbenchSignIn.t(Locale::parse(lang)),
                    palette,
                    false,
                    shell.cloud.busy,
                )
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.open_cloud_sign_in(None, Some(scope.clone()), String::new(), cx);
                })),
            )
            .into_any_element(),
    )
}

fn warning_color(shell: &DesktopShellView, palette: DesktopPalette) -> ui::Hsla {
    crate::theme_tokens_for(shell.state.theme)
        .color("--affine-v2-layer-background-warning")
        .map_or(palette.bg_pill, crate::rgba_to_hsla)
}

pub(crate) struct Collaborators {
    pub shell: Entity<DesktopShellView>,
    pub pane: PaneId,
    pub index: usize,
    pub limit: usize,
    pub palette: DesktopPalette,
}

struct PresenceScope {
    shell: WeakEntity<DesktopShellView>,
    pane: PaneId,
    workspace: SharedString,
    doc: SharedString,
}

impl PresenceScope {
    fn read<R>(
        &self,
        app: &App,
        render: impl FnOnce(&DesktopShellView, &App) -> Option<R>,
    ) -> Option<R> {
        let shell = self.shell.upgrade()?;
        let shell = shell.read(app);
        if shell.state.store.active_workspace().id.as_str() != self.workspace.as_ref()
            || !shell.state.split.panes.iter().any(|pane| {
                pane.id == self.pane && pane.active_route().doc_id() == Some(self.doc.as_ref())
            })
        {
            return None;
        }
        render(shell, app)
    }
}

fn pane_presence<'a>(
    shell: &'a DesktopShellView,
    app: &'a App,
    pane: PaneId,
    workspace: &str,
    doc: &str,
) -> (
    PlaygroundTheme,
    usize,
    impl Iterator<Item = (u64, &'a AwarenessPayload)>,
) {
    let editor = shell
        .editor_host()
        .pane_entity_for(pane, workspace, doc)
        .map(|entity| entity.read(app));
    let live = editor.and_then(PlaygroundView::embedded_presence);
    let legacy = shell.cloud.binding.as_ref().filter(|binding| {
        live.is_none() && binding.shell_id == workspace && binding.doc_id.as_deref() == Some(doc)
    });
    let theme = editor.map_or_else(
        || crate::playground_theme_for(shell.state.theme),
        PlaygroundView::theme,
    );
    let live = live.unwrap_or_default();
    let legacy = legacy.map_or(&[][..], |binding| binding.collaborators.as_slice());
    let count = live.len() + legacy.len();
    let peers = live
        .iter()
        .map(|(id, payload)| (*id, payload))
        .chain(legacy.iter().map(|peer| (peer.client_id, &peer.payload)));
    (theme, count, peers)
}

/// Estimated outer width of the collaborator avatar group for topbar layout budgeting.
pub(crate) fn collaborators_width(
    shell: &DesktopShellView,
    app: &App,
    pane: PaneId,
    doc: &str,
    limit: usize,
) -> f32 {
    let workspace = &shell.state.store.active_workspace().id;
    let (_, count, _) = pane_presence(shell, app, pane, workspace, doc);
    if count == 0 {
        return 0.0;
    }
    let shown = count.min(limit);
    let avatars = 24.0 + shown.saturating_sub(1) as f32 * 19.0;
    let extra = count.saturating_sub(limit);
    avatars
        + if extra == 0 {
            0.0
        } else {
            4.0 + (6.0 + format!("+{extra}").len() as f32 * 7.0).max(24.0)
        }
}

fn display_name(payload: &AwarenessPayload) -> &str {
    let name = payload.user.name.trim();
    if name.is_empty() { "?" } else { name }
}

struct RosterMenu {
    open: bool,
    focus: FocusHandle,
    _blur: Subscription,
}

impl RosterMenu {
    fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }
}

impl RenderOnce for Collaborators {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell = self.shell.read(app);
        let Some(doc) = shell
            .state
            .split
            .panes
            .get(self.index)
            .filter(|pane| pane.id == self.pane)
            .and_then(|pane| pane.active_route().doc_id())
        else {
            return div().absolute();
        };
        let workspace = &shell.state.store.active_workspace().id;
        let (theme, count, peers) = pane_presence(shell, app, self.pane, workspace, doc);
        if count == 0 {
            return div().absolute();
        }
        let palette = self.palette;
        let scope = Rc::new(PresenceScope {
            shell: self.shell.downgrade(),
            pane: self.pane,
            workspace: workspace.as_str().into(),
            doc: doc.into(),
        });
        let group_id = if self.index == 0 {
            ui::snap_id!("desktop.shell.collaborators")
        } else {
            ui::snap_id!("desktop.pane.{}.collaborators", self.index)
        };
        let mut group = div()
            .flex()
            .items_center()
            .flex_shrink(0.0)
            .snapshot(group_id.clone(), None);
        let group_id = SharedString::from(group_id);
        let name_snapshot = ui::snap_id!("{group_id}.name");
        for (index, (id, payload)) in peers.take(self.limit).enumerate() {
            let mut element = avatar(theme, id, payload, palette.accent, palette.bg_canvas)
                .id(("collaborator", id))
                .snapshot(ui::snap_id!("{group_id}.avatar.{id}"), None)
                .snapshot_text(SharedString::from(display_name(payload)));
            let scope = scope.clone();
            let snapshot = name_snapshot.clone();
            element.interactivity().tooltip(move |_, app| {
                app.new(|_| NameTooltip {
                    scope: scope.clone(),
                    id,
                    snapshot: snapshot.clone(),
                })
                .into()
            });
            group = group.child(element.when(index > 0, |element| {
                element.ms(px(-5.0), ui::Direction::Ltr)
            }));
        }
        let extra = count.saturating_sub(self.limit);
        if extra == 0 {
            return group;
        }

        let menu_id = ui::snap_id!("{group_id}.list");
        let key = SharedString::from(format!("presence:{}:{}", scope.workspace, scope.doc));
        let menu = window.use_keyed_state::<RosterMenu>(key, app, |window, cx| {
            let focus = cx.focus_handle().tab_stop(true);
            let menu = cx.weak_entity();
            let blur = window.on_focus_out(&focus, cx, move |_, _, app| {
                let _ = menu.update(app, RosterMenu::close);
            });
            RosterMenu {
                open: false,
                focus,
                _blur: blur,
            }
        });
        let (is_open, focus) = {
            let state = menu.read(app);
            (state.open, state.focus.clone())
        };
        let bounds = TriggerBounds::default();
        let label = format!("+{extra}");
        let toggle = menu.clone();
        let mut trigger = div()
            .id("collaborator-overflow")
            .snapshot(ui::snap_id!("{group_id}.overflow"), None)
            .snapshot_focused(focus.is_focused(window))
            .snapshot_text(label.clone())
            .relative()
            .ms(px(4.0), ui::Direction::Ltr)
            .flex()
            .items_center()
            .justify_center()
            .min_w(px(24.0))
            .h(px(24.0))
            .px(px(3.0))
            .rounded(px(12.0))
            .bg(palette.bg_pill)
            .text_size(px(11.0))
            .text_color(palette.text_primary)
            .cursor_pointer()
            .track_focus(&focus)
            .block_mouse_except_scroll()
            .child(label)
            .child(measure_trigger(bounds.clone()))
            .on_click(move |_, window, app| {
                toggle.update(app, |state, cx| {
                    state.open = !state.open;
                    if state.open {
                        window.focus(&state.focus, cx);
                    }
                    cx.notify();
                });
            })
            .on_key_down({
                let menu = menu.clone();
                move |event, window, app| {
                    let key = &event.keystroke;
                    match key.key.as_str() {
                        "enter" | "space" if !key.modifiers.modified() && !event.is_held => {
                            menu.update(app, |state, cx| {
                                state.open = !state.open;
                                cx.notify();
                            });
                        }
                        "escape" if menu.read(app).open => menu.update(app, RosterMenu::close),
                        "tab"
                            if key.modifiers.number_of_modifiers()
                                == u8::from(key.modifiers.shift) =>
                        {
                            if key.modifiers.shift {
                                window.focus_prev(app);
                            } else {
                                window.focus_next(app);
                            }
                        }
                        _ => return,
                    }
                    window.prevent_default();
                    app.stop_propagation();
                }
            });

        let roster = Roster {
            scope,
            limit: self.limit,
            snapshot: menu_id,
        };
        if is_open {
            if let Some(panel) = roster.panel(window, app) {
                group = group.child(
                    AnchoredOverlay::for_trigger(bounds.clone(), OverlayPlacement::End, panel)
                        .ignore_bounds(bounds)
                        .on_dismiss(move |_, app| menu.update(app, RosterMenu::close)),
                );
            }
        } else {
            trigger
                .interactivity()
                .hoverable_tooltip(move |_, app| app.new(|_| roster.clone()).into());
        }
        group.child(trigger)
    }
}

fn avatar(
    theme: PlaygroundTheme,
    id: u64,
    payload: &AwarenessPayload,
    accent: Hsla,
    background: Hsla,
) -> ui::Div {
    let letter = display_name(payload).chars().next().unwrap_or('?');
    let letter = letter.to_uppercase().collect::<String>();
    let color = PlaygroundView::resolve_presence_color(theme, id, &payload.color).unwrap_or(accent);
    div()
        .size(px(24.0))
        .flex_shrink(0.0)
        .rounded(px(12.0))
        .border_2()
        .border_color(background)
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(PlaygroundView::presence_initial_color(color, background))
        .child(letter)
}

struct NameTooltip {
    scope: Rc<PresenceScope>,
    id: u64,
    snapshot: SnapshotId,
}

impl Render for NameTooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.scope
            .read(cx, |shell, app| {
                let (_, _, mut peers) = pane_presence(
                    shell,
                    app,
                    self.scope.pane,
                    &self.scope.workspace,
                    &self.scope.doc,
                );
                let (_, payload) = peers.find(|(id, _)| *id == self.id)?;
                let name = SharedString::from(display_name(payload));
                let tokens = crate::theme_tokens_for(shell.state.theme);
                let mut tooltip = div()
                    .id("collaborator-name")
                    .snapshot(self.snapshot.clone(), None)
                    .snapshot_text(name.clone())
                    .px(px(12.0))
                    .py(px(5.0))
                    .rounded(px(4.0))
                    .bg(crate::theme_color(
                        tokens,
                        "--affine-v2-tooltips-background",
                        tokens.background_primary,
                    ))
                    .text_color(crate::theme_color(
                        tokens,
                        "--affine-v2-tooltips-foreground",
                        tokens.text_primary,
                    ))
                    .text_size(px(14.0))
                    .truncate()
                    .child(name);
                tooltip.style().max_size.width = Some(
                    (window.viewport_size().width - px(16.0))
                        .clamp(px(24.0), px(288.0))
                        .into(),
                );
                Some(tooltip.into_any_element())
            })
            .unwrap_or_else(|| div().into_any_element())
    }
}

#[derive(Clone)]
struct Roster {
    scope: Rc<PresenceScope>,
    limit: usize,
    snapshot: SnapshotId,
}

impl Roster {
    fn panel(&self, window: &Window, app: &App) -> Option<ui::Stateful<ui::Div>> {
        self.scope.read(app, |shell, app| {
            let (theme, count, peers) = pane_presence(
                shell,
                app,
                self.scope.pane,
                &self.scope.workspace,
                &self.scope.doc,
            );
            if count <= self.limit {
                return None;
            }
            let mode = shell.state.theme;
            let palette = crate::palette_for(mode);
            let width = (window.viewport_size().width - px(16.0)).clamp(px(0.0), px(240.0));
            let height = (window.viewport_size().height - px(32.0)).clamp(px(0.0), px(320.0));
            let snapshot = SharedString::from(self.snapshot.clone());
            let mut panel = div()
                .id("collaborator-list")
                .snapshot(self.snapshot.clone(), None)
                .occlude()
                .w(width)
                .p(px(6.0))
                .rounded(px(8.0))
                .bg(palette.bg_elevated)
                .shadow(crate::theme_shadow(mode, "--affine-popover-shadow"))
                .text_color(palette.text_primary)
                .text_size(px(13.0))
                .flex()
                .flex_col()
                .children(peers.map(|(id, payload)| {
                    let name = SharedString::from(display_name(payload));
                    div()
                        .id(("collaborator-list-row", id))
                        .snapshot(ui::snap_id!("{snapshot}.row.{id}"), None)
                        .snapshot_text(name.clone())
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(4.0))
                        .py(px(4.0))
                        .flex_shrink(0.0)
                        .child(avatar(
                            theme,
                            id,
                            payload,
                            palette.accent,
                            palette.bg_elevated,
                        ))
                        .child(div().flex_1().min_w_0().truncate().child(name))
                }));
            panel.style().max_size.height = Some(height.into());
            panel.style().overflow.y = Some(ui::Overflow::Scroll);
            Some(panel)
        })
    }
}

impl Render for Roster {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.panel(window, cx)
            .map_or_else(|| div().into_any_element(), IntoElement::into_any_element)
    }
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]

    use std::{sync::Arc, time::Duration};

    use blocksuite_playground_doc::awareness::{
        AwarenessPayload, TextRangePoint, TextSelectionState,
    };
    use ui::{MouseMoveEvent, PlatformInput, point};
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, DocViewMode, editor_host::tests::open_test_shell};

    #[test]
    fn split_presence_shows_each_document_and_opens_its_roster() {
        for distinct_documents in [false, true] {
            check_split_presence(distinct_documents);
        }
    }

    fn check_split_presence(distinct_documents: bool) {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_split_edgeless_for_active_doc();
        state.split.focus_pane(1);
        if distinct_documents {
            state.open_doc_in_active_pane_with_mode("doc-sync", Some(DocViewMode::Page));
        }
        let (platform, app, window, headless) = open_test_shell(state, 1440, 900);
        headless.request_frame();
        platform.run_until_parked();

        app.update(|app| {
            window
                .update(app, |shell, _, cx| {
                    let left = [
                        (31, "Ada", "var(--affine-multi-players-purple)"),
                        (32, "Bo", "#176b98"),
                        (33, "Cora", ""),
                        (34, "Dev", "var(--affine-multi-players-red)"),
                    ];
                    let right = [(41, "Emi", "var(--affine-multi-players-green)")];
                    let (right_block, right_peers) = if distinct_documents {
                        ("p-sync", right.as_slice())
                    } else {
                        ("p-1", left.as_slice())
                    };
                    for (index, (block, peers)) in
                        [("p-1", left.as_slice()), (right_block, right_peers)]
                            .into_iter()
                            .enumerate()
                    {
                        let pane = &shell.state.split.panes[index];
                        let doc = pane.active_route().doc_id().unwrap();
                        let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                        let mut remotes = Vec::new();
                        for (offset, &(id, name, color)) in peers.iter().enumerate() {
                            let mut peer = AwarenessPayload::new(name, color);
                            peer.set_text_selection(
                                doc,
                                TextSelectionState::range(
                                    TextRangePoint {
                                        block_id: block.into(),
                                        index: (offset * 15) as u64,
                                        length: 0,
                                    },
                                    None,
                                    false,
                                ),
                            )
                            .unwrap();
                            remotes.push((id, peer));
                        }
                        let mut remotes = Some(Arc::from(remotes));
                        editor.update(cx, |view, cx| {
                            view.set_embedded_awareness(
                                doc,
                                "",
                                90,
                                |_| {},
                                async move || match remotes.take() {
                                    Some(next) => next,
                                    None => std::future::pending().await,
                                },
                                cx,
                            );
                        });
                    }
                })
                .unwrap();
        });
        platform.run_until_parked();
        let frame = || {
            headless.request_frame();
            app.update(|app| {
                window
                    .update(app, |_, win, _| win.frame_snapshot().clone())
                    .unwrap()
            })
        };
        let initial = frame();
        let left = "desktop.shell.collaborators";
        let right = "desktop.pane.1.collaborators";
        assert!(initial.elements.contains_key(&format!("{left}.avatar.31")));
        assert_eq!(
            initial.elements.contains_key(&format!("{right}.avatar.41")),
            distinct_documents,
        );
        assert_eq!(
            initial.elements.contains_key(&format!("{right}.avatar.31")),
            !distinct_documents,
        );

        let hover = |id: &str| {
            let bounds = initial.elements[id].bounds;
            headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(
                    ui::px(bounds.x + bounds.width / 2.0),
                    ui::px(bounds.y + bounds.height / 2.0),
                ),
                pressed_button: None,
                modifiers: Default::default(),
            }));
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(900));
            platform.run_until_parked();
        };
        hover(&format!("{left}.avatar.31"));
        assert!(
            frame()
                .elements
                .contains_key("desktop.shell.collaborators.name")
        );
        let overflow = format!("{left}.overflow");
        hover(&overflow);
        for id in 31..=34 {
            assert!(
                frame()
                    .elements
                    .contains_key(&format!("{left}.list.row.{id}"))
            );
        }
        if !distinct_documents {
            hover(&format!("{right}.avatar.31"));
            let name = frame();
            assert_eq!(
                name.elements[&format!("{right}.name")].text.as_deref(),
                Some("Ada")
            );
            assert!(!name.elements.contains_key(&format!("{left}.name")));
            hover(&format!("{right}.overflow"));
            let right_roster = frame();
            assert!(
                right_roster
                    .elements
                    .contains_key(&format!("{right}.list.row.34"))
            );
            assert!(
                !right_roster
                    .elements
                    .contains_key(&format!("{left}.list.row.34"))
            );
            return;
        }
        let bounds = initial.elements[&overflow].bounds;
        headless.simulate_click(point(
            ui::px(bounds.x + bounds.width / 2.0),
            ui::px(bounds.y + bounds.height / 2.0),
        ));
        hover(&format!("{right}.avatar.41"));
        let clicked = frame();
        assert!(
            clicked
                .elements
                .contains_key(&format!("{left}.list.row.34"))
        );
        assert!(
            !clicked
                .elements
                .contains_key(&format!("{left}.list.row.41"))
        );
    }

    #[test]
    fn presence_hover_updates_on_awareness_and_clears_when_the_document_changes() {
        use std::{cell::RefCell, future::poll_fn, rc::Rc, task::Poll};

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_header_doc_in_background_tab("doc-sync");
        let (platform, app, window, headless) = open_test_shell(state, 1440, 900);
        headless.request_frame();
        platform.run_until_parked();

        type Snapshot = Arc<[(u64, AwarenessPayload)]>;
        let connect = || {
            let next = Rc::new(RefCell::new(None::<Snapshot>));
            let ready = Rc::new(RefCell::new(None::<std::task::Waker>));
            app.update(|app| {
                window
                    .update(app, |shell, _, cx| {
                        let pane = shell.state.split.active();
                        let doc = pane.active_route().doc_id().unwrap();
                        let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                        let next = next.clone();
                        let ready = ready.clone();
                        editor.update(cx, |view, cx| {
                            view.set_embedded_awareness(
                                doc,
                                "",
                                90,
                                |_| {},
                                async move || {
                                    poll_fn(|cx| match next.borrow_mut().take() {
                                        Some(next) => Poll::Ready(next),
                                        None => {
                                            *ready.borrow_mut() = Some(cx.waker().clone());
                                            Poll::Pending
                                        }
                                    })
                                    .await
                                },
                                cx,
                            );
                        });
                    })
                    .unwrap();
            });
            platform.run_until_parked();
            move |peers: &[(u64, &str)]| {
                *next.borrow_mut() = Some(
                    peers
                        .iter()
                        .map(|&(id, name)| (id, AwarenessPayload::new(name, "#176b98")))
                        .collect::<Vec<_>>()
                        .into(),
                );
                ready
                    .borrow_mut()
                    .take()
                    .expect("awareness receiver ready")
                    .wake();
            }
        };
        let frame = || {
            platform.run_until_parked();
            headless.request_frame();
            app.update(|app| {
                window
                    .update(app, |_, win, _| win.frame_snapshot().clone())
                    .unwrap()
            })
        };
        let hover = |id: &str| {
            let bounds = frame().elements[id].bounds;
            headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(
                    ui::px(bounds.x + bounds.width / 2.0),
                    ui::px(bounds.y + bounds.height / 2.0),
                ),
                pressed_button: None,
                modifiers: Default::default(),
            }));
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(900));
            frame()
        };

        let send = connect();
        let avatar = "desktop.shell.collaborators.avatar.31";
        let name = "desktop.shell.collaborators.name";
        let overflow = "desktop.shell.collaborators.overflow";
        let row34 = "desktop.shell.collaborators.list.row.34";
        let row35 = "desktop.shell.collaborators.list.row.35";
        let row45 = "desktop.shell.collaborators.list.row.45";

        send(&[(31, "Ada"), (32, "Bo"), (33, "Cora"), (34, "Dev")]);
        let initial = hover(overflow);
        assert!(initial.elements.contains_key(row34));
        send(&[(31, "Ada"), (32, "Bo"), (33, "Cora"), (35, "Fay")]);
        let replaced = frame();
        assert_eq!(replaced.elements[overflow].text.as_deref(), Some("+1"));
        assert_eq!(
            initial.elements[overflow].bounds,
            replaced.elements[overflow].bounds
        );
        assert!(app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    let pane = shell.state.split.active();
                    let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                    editor
                        .read(cx)
                        .embedded_presence()
                        .unwrap()
                        .iter()
                        .any(|(id, _)| *id == 35)
                })
                .unwrap()
        }));
        assert!(!replaced.elements.contains_key(row34));
        assert_eq!(replaced.elements[row35].text.as_deref(), Some("Fay"));

        let _ = hover("desktop.topbar.title");
        let tooltip = hover(avatar);
        assert_eq!(tooltip.elements[name].text.as_deref(), Some("Ada"));
        send(&[(31, "Avery"), (32, "Bo"), (33, "Cora"), (35, "Fay")]);
        let renamed = frame();
        assert_eq!(renamed.elements[avatar].text.as_deref(), Some("Avery"));
        assert_eq!(renamed.elements[name].text.as_deref(), Some("Avery"));

        let _ = hover("desktop.topbar.title");
        let opened = hover(overflow);
        assert!(opened.elements.contains_key(row35));
        let press = |key| {
            app.update(|cx| {
                ui::AnyWindowHandle::from(window)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(ui::Keystroke::parse(key).unwrap(), cx);
                    })
                    .unwrap();
            });
            frame()
        };
        let old_doc = app.update(|cx| {
            window
                .update(cx, |shell, _, _| {
                    shell
                        .state
                        .split
                        .active()
                        .active_route()
                        .doc_id()
                        .unwrap()
                        .to_owned()
                })
                .unwrap()
        });
        let switched = press("ctrl-tab");
        let new_doc = app.update(|cx| {
            window
                .update(cx, |shell, _, _| {
                    shell
                        .state
                        .split
                        .active()
                        .active_route()
                        .doc_id()
                        .unwrap()
                        .to_owned()
                })
                .unwrap()
        });
        assert_ne!(old_doc, new_doc);
        assert!(!switched.elements.contains_key(row35));

        let send = connect();
        let long_name = "UnbrokenNickname".repeat(40);
        let mut peers = vec![
            (31, long_name.as_str()),
            (43, "Hana"),
            (44, "Ivo"),
            (45, "Jo"),
        ];
        peers.extend((46..=70).map(|id| (id, "Peer")));
        send(&peers);
        assert!(!frame().elements.contains_key(row35));
        let _ = hover("desktop.topbar.title");
        let tooltip = hover("desktop.shell.collaborators.avatar.31");
        assert_eq!(
            tooltip.elements[name].text.as_deref(),
            Some(long_name.as_str())
        );
        assert!(tooltip.elements[name].bounds.width <= 288.0);

        let click = |id: &str| {
            let b = frame().elements[id].bounds;
            headless.simulate_click(point(
                ui::px(b.x + b.width / 2.0),
                ui::px(b.y + b.height / 2.0),
            ));
            frame()
        };
        let roster = "desktop.shell.collaborators.list";
        let clicked = click(overflow);
        assert!(clicked.elements[overflow].focused);
        let bounds = clicked.elements[roster].bounds;
        let name_bounds = clicked.elements["desktop.shell.collaborators.list.row.31"].bounds;
        assert!(bounds.width <= 240.0);
        assert!(name_bounds.height <= 32.0);
        assert!(clicked.elements.contains_key(row45));
        headless.dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
            position: point(
                ui::px(bounds.x + bounds.width / 2.0),
                ui::px(bounds.y + bounds.height / 2.0),
            ),
            delta: ui::ScrollDelta::Pixels(point(ui::px(0.0), ui::px(-48.0))),
            modifiers: Default::default(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
        let scrolled = frame();
        assert!(scrolled.elements.contains_key(roster));
        assert!(scrolled.elements[row45].bounds.y < clicked.elements[row45].bounds.y);
        assert!(click(row45).elements.contains_key(roster));
        assert!(!press("escape").elements.contains_key(roster));
        assert!(!press("ctrl-enter").elements.contains_key(roster));
        assert!(press("enter").elements.contains_key(roster));
        let focused = || {
            app.update(|cx| {
                window
                    .update(cx, |_, window, cx| window.focused(cx).unwrap())
                    .unwrap()
            })
        };
        for key in ["tab", "shift-tab"] {
            let trigger = focused();
            press(key);
            assert_ne!(focused(), trigger, "{key}");
            // Focus listeners run after the frame is drawn.
            let blurred = frame();
            assert!(!blurred.elements[overflow].focused, "{key}");
            assert!(!blurred.elements.contains_key(roster), "{key}");
            assert!(click(overflow).elements.contains_key(roster));
        }
        assert!(!click(overflow).elements.contains_key(roster));
        assert!(press("space").elements.contains_key(roster));
        assert!(!click("desktop.topbar.title").elements.contains_key(roster));
        let tooltip = hover(avatar);
        assert_eq!(
            tooltip.elements[name].text.as_deref(),
            Some(long_name.as_str())
        );
        let previous = press("ctrl-shift-tab");
        assert!(!previous.elements.contains_key(name));
        assert!(!previous.elements.contains_key(roster));
        let send = connect();
        send(&[(31, "Avery"), (32, "Bo"), (33, "Cora"), (35, "Fay")]);
        assert!(!frame().elements.contains_key(name));
        let _ = hover("desktop.topbar.title");
        assert_eq!(hover(avatar).elements[name].text.as_deref(), Some("Avery"));
    }
}
