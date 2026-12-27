//! The shell modals as layers of the dismiss stack: `Escape`, a press beside the card, and a
//! press that starts on the card and ends beside it, from each focus state.

use std::sync::{Arc, Mutex};

use affine_client::{history::HistoryPreviewSession, remote::InviteToken};
use affine_store::{AccountScope, CanonicalOrigin};
use blocksuite_editor::overlays::{FormatAction, OverlayEvent};
use blocksuite_playground_doc::read::BlockContent;
use playground::editor_session::{DocPoint, DocumentSelection};
use ui::{
    Context, EntityInputHandler, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, Point, Window, point, px,
};
use ui_tokens::ThemeMode;

use super::{DesktopShellView, interaction_tests::Workbench};
use crate::{
    DesktopAppState, DesktopModal, StoredWorkspaces,
    cloud::{CloudBinding, CloudDialog, HistoryModalState},
    doc_store::PendingUpdates,
};

type Step = fn(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>);
type Open = fn(&DesktopShellView) -> bool;

/// Where the focus is when the key or the press comes.
#[derive(Clone, Copy, Debug)]
enum FocusAt {
    /// Where the modal put it when it opened.
    Modal,
    /// On the root of the shell, as after a press on the shell chrome.
    ShellRoot,
    /// Nowhere, as after the focused element unmounted.
    Nothing,
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Escape,
    PressBeside,
    DragOutOfCard,
}

/// A point that no card of the shell covers.
const BESIDE: (f32, f32) = (6.0, 400.0);

fn origin() -> CanonicalOrigin {
    CanonicalOrigin::parse("https://example.com").expect("origin")
}

fn pointer(app: &Workbench, down: Point<ui::Pixels>, up: Point<ui::Pixels>) {
    app.window
        .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: down,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
    if down != up {
        app.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: up,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
    }
    app.window
        .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: up,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
    app.window.request_frame();
}

fn center(app: &Workbench, id: &str) -> Point<ui::Pixels> {
    app.shell(|_, window, _| {
        let bounds = window.frame_snapshot().elements[id].bounds;
        point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        )
    })
}

/// Moves the focus to `focus` without a frame in between: the next frame of the shell moves
/// the focus into the modal again.
fn send(app: &Workbench, card: &str, focus: FocusAt, input: Input) {
    let inside = center(app, card);
    app.shell(|view, window, cx| match focus {
        FocusAt::Modal => {}
        FocusAt::ShellRoot => window.focus(&view.focus_handle, cx),
        FocusAt::Nothing => window.blur(cx),
    });
    let beside = point(px(BESIDE.0), px(BESIDE.1));
    match input {
        Input::Escape => app.key("escape"),
        Input::PressBeside => pointer(app, beside, beside),
        Input::DragOutOfCard => pointer(app, inside, beside),
    }
}

fn check(
    app: &Workbench,
    label: &str,
    (card, open, is_open): (&str, Step, Open),
    persistent: bool,
) {
    for focus in [FocusAt::Modal, FocusAt::ShellRoot, FocusAt::Nothing] {
        for input in [Input::Escape, Input::PressBeside, Input::DragOutOfCard] {
            app.shell(open);
            app.window.request_frame();
            assert!(app.shell(|view, _, _| is_open(view)), "{label}: opens");
            send(app, card, focus, input);
            let closes = !persistent && !matches!(input, Input::DragOutOfCard);
            assert_eq!(
                !app.shell(|view, _, _| is_open(view)),
                closes,
                "{label}: {input:?} with the focus at {focus:?}"
            );
            app.shell(|view, window, cx| {
                // Leave the next case without the modal, whatever this one did.
                view.collab.invite = None;
                view.cloud.dialog = None;
                view.state.collection_editor = None;
                view.state.peek_view.close();
                view.dismiss_modal(window, cx);
            });
            app.window.request_frame();
        }
    }
}

#[test]
fn shell_modals_close_on_escape_and_a_press_beside_from_every_focus_unless_persistent() {
    let cases: [(&str, (&str, Step, Open), bool); 8] = [
        (
            "settings",
            (
                "desktop.settings.modal",
                |view, window, cx| view.open_settings(window, cx),
                |view| view.state.modal == Some(DesktopModal::Settings),
            ),
            false,
        ),
        (
            "quick search",
            (
                "desktop.qs.modal",
                |view, window, cx| view.open_search(window, cx),
                |view| view.state.quick_search.open,
            ),
            false,
        ),
        (
            "create workspace",
            (
                "desktop.create_workspace_modal",
                |view, _, cx| view.open_create_workspace(cx),
                |view| view.state.modal == Some(DesktopModal::CreateWorkspace),
            ),
            false,
        ),
        (
            "peek",
            (
                "desktop.peek.modal",
                |view, _, cx| {
                    view.state.open_peek_view("doc-sync");
                    cx.notify();
                },
                |view| view.state.peek_view.is_open(),
            ),
            false,
        ),
        (
            "invite",
            (
                "desktop.invite.modal",
                |view, _, cx| view.open_invite(origin(), InviteToken::new("invite"), cx),
                |view| view.collab.invite.is_some(),
            ),
            false,
        ),
        (
            "add server",
            (
                "desktop.shell.cloud_dialog",
                |view, _, cx| {
                    view.cloud.dialog = Some(CloudDialog::AddServer);
                    cx.notify();
                },
                |view| view.cloud.dialog.is_some(),
            ),
            false,
        ),
        // The `0.27.5` `Enable Cloud` and collection editor modals are `persistent`.
        (
            "enable cloud",
            (
                "desktop.shell.cloud_dialog",
                |view, _, cx| {
                    view.cloud.dialog = Some(CloudDialog::EnableCloud);
                    cx.notify();
                },
                |view| view.cloud.dialog.is_some(),
            ),
            true,
        ),
        (
            "collection editor",
            (
                "desktop.collection_editor",
                |view, _, cx| {
                    assert!(
                        view.state
                            .open_collection_editor("col-rust-core", Some(false))
                    );
                    cx.notify();
                },
                |view| view.state.collection_editor.is_some(),
            ),
            true,
        ),
    ];
    let app = Workbench::new(1280, 800);
    for (label, case, persistent) in cases {
        check(&app, label, case, persistent);
    }
}

fn history(view: &DesktopShellView) -> HistoryModalState {
    HistoryModalState {
        scope: AccountScope {
            origin: origin(),
            user_id: "lin".into(),
        },
        workspace_id: "remote-ws".into(),
        shell_workspace_id: view.state.store.active_workspace().id.clone(),
        doc_id: "doc-sync".into(),
        doc_title: "Sync".into(),
        entries: Vec::new(),
        has_more: false,
        selected_idx: None,
        pending_select_idx: None,
        preview_session: HistoryPreviewSession::default(),
        selected_snapshot: None,
        loading_list: false,
        loading_snapshot: false,
        restoring: false,
        confirm_restore: false,
        error: None,
        generation: 1,
    }
}

#[test]
fn history_closes_on_a_press_beside_and_its_restore_confirmation_closes_first() {
    let (state, mut sessions) = DesktopAppState::open_local(
        &StoredWorkspaces::new(),
        ThemeMode::Light,
        "2026-12-10",
        1_765_000_000_000,
    )
    .expect("local state");
    let workspace = state.store.active_workspace().id.clone();
    let index = sessions
        .iter()
        .position(|(id, _)| id == &workspace)
        .expect("workspace session");
    let (_, session) = sessions.swap_remove(index);
    let app = Workbench::with_state(state, 1280, 800);
    app.shell(|view, _, _| {
        let scope = history(view).scope;
        view.cloud.active_scope = Some(scope.clone());
        view.cloud.binding = Some(CloudBinding {
            scope,
            remote_id: "remote-ws".into(),
            shell_id: workspace,
            session: Arc::new(Mutex::new(session)),
            editor_updates: PendingUpdates::default(),
            doc_id: None,
            collaborators: Vec::new(),
        });
    });
    check(
        &app,
        "history",
        (
            "desktop.history.modal",
            |view, _, cx| {
                view.collab.history = Some(history(view));
                cx.notify();
            },
            |view| view.collab.history.is_some(),
        ),
        false,
    );

    // (restoring, the history and its confirmation after `Escape` and after a press beside the
    // history): the confirmation is the top layer, so either input closes only it.
    for (restoring, after_escape, after_press) in [
        (false, (true, false), (true, false)),
        (true, (true, true), (true, true)),
    ] {
        let open = |view: &mut DesktopShellView, cx: &mut Context<DesktopShellView>| {
            let mut state = history(view);
            state.confirm_restore = true;
            state.restoring = restoring;
            view.collab.history = Some(state);
            cx.notify();
        };
        let shown = |app: &Workbench| {
            app.shell(|view, _, _| {
                let history = view.collab.history.as_ref();
                (
                    history.is_some(),
                    history.is_some_and(|history| history.confirm_restore),
                )
            })
        };
        app.shell(|view, _, cx| open(view, cx));
        app.window.request_frame();
        app.key("escape");
        assert_eq!(shown(&app), after_escape, "Escape, restoring={restoring}");
        app.shell(|view, _, cx| open(view, cx));
        app.window.request_frame();
        let beside = point(px(BESIDE.0), px(BESIDE.1));
        pointer(&app, beside, beside);
        assert_eq!(shown(&app), after_press, "press, restoring={restoring}");
        app.shell(|view, _, _| view.collab.history = None);
        app.window.request_frame();
    }
}

#[test]
fn two_layers_close_in_order_without_a_frame_between_and_leave_the_focus_on_the_shell() {
    let app = Workbench::new(1280, 800);
    app.shell(|view, _, cx| view.open_create_workspace(cx));
    app.window.request_frame();
    app.click("desktop.create_workspace_modal.type");
    let menu_open = |app: &Workbench| {
        app.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.create_workspace_modal.type_menu")
        })
    };
    assert!(menu_open(&app), "the type menu opens");
    // Two `Escape` keys with no request for a frame between them: the first one closes the menu
    // and the second one the dialog under it. The window may still
    // draw a dirty frame between the two keys, so this does not prove one frame.
    for _ in 0..2 {
        app.window
            .dispatch_input(PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: ui::Keystroke::parse("escape").expect("key"),
                is_held: false,
                prefer_character_input: false,
            }));
    }
    app.window.request_frame();
    assert!(!menu_open(&app));
    app.shell(|view, window, cx| {
        assert_eq!(view.state.modal, None);
        assert!(ui_kit::DismissStack::is_empty(window, cx));
        assert!(
            view.focus_handle.contains_focused(window, cx),
            "the focus returns to the shell"
        );
    });
}

/// Opens one modal surface of the pane editor over its first paragraph with text.
type OpenSurface = fn(
    &mut playground::PlaygroundView,
    String,
    &mut Window,
    &mut Context<playground::PlaygroundView>,
);

fn open_editor_surface(app: &Workbench, open: OpenSurface) {
    let block = app.shell(|view, window, cx| {
        let pane = view.state.split.active().id;
        let editor = view.editor_host.pane_entity(pane).expect("page editor");
        editor.update(cx, |editor, cx| {
            let block = editor
                .page_snapshot()
                .expect("page snapshot")
                .root
                .as_ref()
                .expect("page root")
                .walk()
                .find(|block| {
                    matches!(
                        &block.content,
                        BlockContent::Paragraph { text, .. } if text.plain.len() >= 5
                    )
                })
                .expect("a paragraph")
                .id
                .clone();
            editor.select_document_range(
                DocumentSelection {
                    anchor: DocPoint::new(&block, 0),
                    focus: DocPoint::new(&block, 4),
                },
                window,
                cx,
            );
            block
        })
    });
    // The formatting toolbar over the selection shows in the next frames.
    for _ in 0..3 {
        app.window.request_frame();
    }
    app.shell(|view, window, cx| {
        let pane = view.state.split.active().id;
        let editor = view.editor_host.pane_entity(pane).expect("page editor");
        editor.update(cx, |editor, cx| open(editor, block, window, cx));
    });
    for _ in 0..3 {
        app.window.request_frame();
    }
}

fn surface_open(app: &Workbench) -> bool {
    app.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .contains_key("overlay.bookmark_prompt.input")
    })
}

const SURFACES: [(&str, OpenSurface); 2] = [
    ("bookmark prompt", |editor, block_id, window, cx| {
        editor.dispatch_overlay(OverlayEvent::OpenBookmarkPrompt { block_id }, window, cx);
    }),
    ("linked doc title", |editor, _, window, cx| {
        editor.dispatch_overlay(
            OverlayEvent::Format(FormatAction::CreateLinkedDoc),
            window,
            cx,
        );
    }),
];

#[test]
fn escape_closes_an_editor_modal_surface_from_every_focus() {
    let app = Workbench::new(1280, 800);
    for (label, open) in SURFACES {
        for focus in [FocusAt::Modal, FocusAt::ShellRoot, FocusAt::Nothing] {
            open_editor_surface(&app, open);
            assert!(surface_open(&app), "{label}: opens");
            app.shell(|view, window, cx| match focus {
                FocusAt::Modal => {}
                FocusAt::ShellRoot => window.focus(&view.focus_handle, cx),
                FocusAt::Nothing => window.blur(cx),
            });
            app.key("escape");
            assert!(
                !surface_open(&app),
                "{label}: Escape with the focus at {focus:?}"
            );
        }
    }
}

#[test]
fn escape_on_an_editor_modal_surface_ends_a_composition_first_and_writes_nothing() {
    let app = Workbench::new(1280, 800);
    let page = |app: &Workbench| {
        app.shell(|view, _, _| {
            let doc = view
                .state
                .split
                .active()
                .active_route()
                .doc_id()
                .expect("page route")
                .to_owned();
            view.state
                .store
                .get_doc(&doc)
                .expect("page")
                .try_session()
                .expect("loaded page")
                .encode_update_v1()
                .expect("page update")
        })
    };
    let marked = |app: &Workbench| {
        app.shell(|view, window, cx| {
            let pane = view.state.split.active().id;
            let editor = view.editor_host.pane_entity(pane).expect("page editor");
            editor.update(cx, |editor, cx| editor.marked_text_range(window, cx))
        })
    };
    for (label, open) in SURFACES {
        let before = page(&app);
        open_editor_surface(&app, open);
        app.shell(|view, window, cx| {
            let pane = view.state.split.active().id;
            let editor = view.editor_host.pane_entity(pane).expect("page editor");
            editor.update(cx, |editor, cx| {
                editor.replace_and_mark_text_in_range(None, "中文", None, window, cx);
            });
        });
        app.window.request_frame();
        assert!(marked(&app).is_some(), "{label}: the input method composes");
        app.key("escape");
        assert!(
            marked(&app).is_none(),
            "{label}: the first Escape ends the composition"
        );
        assert!(
            surface_open(&app),
            "{label}: the first Escape keeps the surface"
        );
        app.key("escape");
        assert!(
            !surface_open(&app),
            "{label}: the second Escape closes the surface"
        );
        assert_eq!(page(&app), before, "{label}: no document write");
    }
}
