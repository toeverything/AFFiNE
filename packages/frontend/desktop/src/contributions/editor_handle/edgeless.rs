//! Edgeless viewport, focus, and offscreen rasterization hooks on [`EditorHandle`].

use affine_store::directory::DocMode;
use playground::PlaygroundMode;
use playground::edgeless::EdgelessRasterizeExclusions;
#[cfg(not(any(target_family = "wasm", target_os = "android", target_os = "ios")))]
use playground::{CaptureError, PlaygroundView};
use ui::{App, Window};

use super::{EditorError, EditorHandle};
use crate::split_view::DocViewMode;

/// PNG-encoded offscreen rasterization of selected Edgeless canvas elements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RasterizedCanvasImage {
    pub png_bytes: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
}

impl EditorHandle {
    /// Visible world-space viewport `[x, y, w, h]` when the pane shows an Edgeless canvas, or
    /// `None` in Page mode, before the editor is mounted, or when the handle is stale.
    pub fn edgeless_viewport_bounds(&self, cx: &App) -> Option<[f64; 4]> {
        let (view, _) = self.view(cx).ok()?;
        view.read(cx).edgeless_viewport_bounds()
    }

    /// Switch the transient view mode (`Page` or `Edgeless`) of this handle's workbench pane
    /// without mutating CRDT state, `default_mode`, or focus.
    ///
    /// Rejects (returning `false`, before same-mode idempotence) during render/draw, when `window`
    /// is not the shell's owning window, when the handle is stale, when a blocking shell overlay
    /// or modal is open, when cloud workspace/account access is blocked (`Sealed`, `SignedOut`, or
    /// `VaultLocked`), when the document is not openable (deleted or trashed), or while IME
    /// composition, an inline edit, a focused Page Find field, or an active drag/gesture is in
    /// progress. Openable read-only or locked panes may still switch transient view modes while
    /// remaining read-only/locked.
    pub fn set_doc_mode(&self, mode: DocMode, window: &mut Window, cx: &mut App) -> bool {
        if self.editors.live.borrow().rendering.get()
            || ui::draw_in_progress()
            || cx.has_active_drag()
        {
            return false;
        }
        let Ok((view, _)) = self.view(cx) else {
            return false;
        };
        let Some(selection) = view.read(cx).editor_selection(cx) else {
            return false;
        };
        if selection.composing || view.read(cx).has_active_mode_switch_blocker(window, cx) {
            return false;
        }
        let Some(shell) = self.editors.shell.upgrade() else {
            return false;
        };
        let (target_view_mode, target_pg_mode) = match mode {
            DocMode::Page => (DocViewMode::Page, PlaygroundMode::Page),
            DocMode::Edgeless => (DocViewMode::Edgeless, PlaygroundMode::Edgeless),
        };
        let doc_id = &self.pane.scope.doc_id;
        let pane_id = self.pane_id;
        let expected_visit = self.pane.visit;

        // Read-only pre-gate and same-mode idempotent early return before mutating the shell.
        {
            let shell_ref = shell.read(cx);
            if !shell_ref.owns_window(window)
                || shell_ref.dnd.session.is_some()
                || shell_ref.editor_host.edgeless_capture_stage().is_some()
                || shell_ref.workbench_input_blocked(window, cx)
                || shell_ref.is_active_workspace_cloud_access_blocked()
                || !shell_ref.state.is_openable_doc(doc_id)
            {
                return false;
            }
            let Some(pane) = shell_ref.state.split.panes.iter().find(|p| p.id == pane_id) else {
                return false;
            };
            let visit = (
                pane.active_tab().id,
                pane.history.current().map_or(0, |entry| entry.seq),
            );
            if pane.active_route().doc_id() != Some(doc_id.as_str()) || visit != expected_visit {
                return false;
            }
            if pane.active_mode() == target_view_mode && view.read(cx).mode() == target_pg_mode {
                return true;
            }
        }

        let doc_id = self.pane.scope.doc_id.clone();
        shell.update(cx, |shell, cx| {
            shell.sync_editors(cx);
            let active_pane_id = shell.state.split.active().id;
            let Some(pane) = shell.state.split.panes.iter_mut().find(|p| p.id == pane_id) else {
                return false;
            };
            let visit = (
                pane.active_tab().id,
                pane.history.current().map_or(0, |entry| entry.seq),
            );
            if pane.active_route().doc_id() != Some(doc_id.as_str()) || visit != expected_visit {
                return false;
            }
            pane.set_mode(target_view_mode);
            shell.editor_host.sync_pane_mode(
                pane_id,
                active_pane_id,
                &doc_id,
                target_pg_mode,
                shell.state.theme,
                &shell.state.store,
                window,
                cx,
            );
            if shell.sync_live_pane(pane_id) {
                shell.close_stale_panel(cx);
            }
            shell.sync_pane_editor_actions(pane_id, cx);
            shell.sync_pane_surface_cards(pane_id, cx);
            shell.sync_pane_region_tools(pane_id, cx);
            cx.notify();
            true
        })
    }

    /// Select the existing visible Edgeless canvas items in `element_ids` and focus the viewport
    /// on their combined bounding box. Returns `Err(EditorError::Stale)` while the shell renders
    /// or when the handle is stale, `Err(EditorError::Composing)` during active IME composition
    /// (checked before touching the editor view), and `Ok(false)` with no side effects outside
    /// Edgeless mode or when none of `element_ids` match a visible canvas item.
    pub fn edgeless_select_and_focus(
        &self,
        element_ids: &[String],
        cx: &mut App,
    ) -> Result<bool, EditorError> {
        if self.editors.live.borrow().rendering.get() {
            return Err(EditorError::Stale);
        }
        if self.selection_snapshot(cx)?.composing {
            return Err(EditorError::Composing);
        }
        let (view, _) = self.view(cx)?;
        Ok(view.update(cx, |view, cx| {
            view.edgeless_select_and_focus(element_ids, cx)
        }))
    }

    /// Select the existing visible Edgeless canvas items in `element_ids` without moving the
    /// camera. Shares preflight guards with [`Self::edgeless_select_and_focus`].
    pub fn edgeless_select_only(
        &self,
        element_ids: &[String],
        cx: &mut App,
    ) -> Result<bool, EditorError> {
        if self.editors.live.borrow().rendering.get() {
            return Err(EditorError::Stale);
        }
        if self.selection_snapshot(cx)?.composing {
            return Err(EditorError::Composing);
        }
        let (view, _) = self.view(cx)?;
        Ok(view.update(cx, |view, cx| view.edgeless_select_only(element_ids, cx)))
    }

    /// Offscreen-rasterize Edgeless `element_ids` to PNG without mutating camera, selection,
    /// inline editing, or clipboard.
    ///
    /// Supported on macOS desktop hosts and `test`/`harness` offscreen hosts. Returns:
    /// - `Ok(None)` on Wasm, mobile, and other desktop hosts, outside Edgeless mode, when no
    ///   visible element matches, or when `max_edge_px == 0`.
    /// - `Err(EditorError::Stale)` while the shell renders or when the handle is stale (including
    ///   if the pane switches documents while waiting for selected local images to decode).
    /// - `Err(EditorError::Blocked)` when a blocking shell modal/overlay is open or the workspace's
    ///   account is sealed, signed out, or vault-locked (ordinary read-only panes remain allowed).
    /// - `Err(EditorError::DragInProgress)` when a canvas drag is active.
    /// - `Err(EditorError::ImagesStillLoading)` when selected local images remain unready after
    ///   decode settlement (for example, corrupt or unavailable blobs).
    /// - `Err(EditorError::Capture(_))` when offscreen rendering or PNG encoding fails.
    pub fn edgeless_rasterize_elements(
        &self,
        element_ids: &[String],
        max_edge_px: u32,
        padding_px: u32,
        background: Option<[u8; 4]>,
        window: &mut Window,
        cx: &mut App,
    ) -> ui::Task<Result<Option<RasterizedCanvasImage>, EditorError>> {
        self.edgeless_rasterize_elements_with_exclusions(
            element_ids,
            max_edge_px,
            padding_px,
            background,
            EdgelessRasterizeExclusions::default(),
            window,
            cx,
        )
    }

    /// Offscreen-rasterize Edgeless `element_ids` to PNG with neutral
    /// [`EdgelessRasterizeExclusions`] applied after descendant expansion on both initial and
    /// post-decode passes.
    #[allow(clippy::too_many_arguments)]
    pub fn edgeless_rasterize_elements_with_exclusions(
        &self,
        element_ids: &[String],
        max_edge_px: u32,
        padding_px: u32,
        background: Option<[u8; 4]>,
        exclusions: EdgelessRasterizeExclusions,
        window: &mut Window,
        cx: &mut App,
    ) -> ui::Task<Result<Option<RasterizedCanvasImage>, EditorError>> {
        let view = match self.check_rasterize_access(window, cx) {
            Ok(v) => v,
            Err(err) => return ui::Task::ready(Err(err)),
        };
        #[cfg(any(target_family = "wasm", target_os = "android", target_os = "ios"))]
        {
            let _ = (view, element_ids, max_edge_px, padding_px, exclusions);
            let _ = (background, window, cx);
            ui::Task::ready(Ok(None))
        }
        #[cfg(not(any(target_family = "wasm", target_os = "android", target_os = "ios")))]
        {
            fn map_capture_err(err: CaptureError) -> EditorError {
                match err {
                    CaptureError::DragInProgress => EditorError::DragInProgress,
                    CaptureError::ImagesStillLoading => EditorError::ImagesStillLoading,
                    err => EditorError::Capture(err.to_string()),
                }
            }

            let handle = self.clone();
            let task = PlaygroundView::rasterize_edgeless_elements_with_guard_and_exclusions(
                &view,
                element_ids,
                max_edge_px,
                padding_px,
                background,
                exclusions,
                move |window, cx| handle.check_rasterize_access(window, cx).map(Some),
                map_capture_err,
                window,
                cx,
            );
            cx.background_executor().spawn(async move {
                Ok(task
                    .await?
                    .map(|(png_bytes, width_px, height_px)| RasterizedCanvasImage {
                        png_bytes,
                        width_px,
                        height_px,
                    }))
            })
        }
    }

    fn check_rasterize_access(
        &self,
        window: &Window,
        cx: &App,
    ) -> Result<ui::Entity<playground::PlaygroundView>, EditorError> {
        if self.editors.live.borrow().rendering.get() {
            return Err(EditorError::Stale);
        }
        let (view, _) = self.view(cx)?;
        let export_allowed = self.editors.read(cx, |shell| {
            let shell_id = &shell.state.store.active_workspace().id;
            shell.owns_window(window)
                && !shell.workbench_input_blocked(window, cx)
                && shell.doc_scope(&self.pane.scope.doc_id) == self.pane.scope
                && shell.workspace_export_allowed(shell_id)
                && shell.state.is_openable_doc(&self.pane.scope.doc_id)
        });
        if !export_allowed.unwrap_or(false) {
            return Err(EditorError::Blocked);
        }
        Ok(view)
    }
}

#[cfg(all(
    test,
    not(any(target_family = "wasm", target_os = "android", target_os = "ios"))
))]
mod tests {
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::{Arc, Mutex},
    };

    use affine_client::{AccountAccess, HostKind, WorkspaceSession, remote::RemoteWorkspace};
    use affine_store::{AccountScope, CanonicalOrigin};
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
    use ui::AppContext as _;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState, WorkspaceKind,
        cloud::{CloudBinding, DesktopCloudAccount},
        contributions::WindowContributions,
        doc_store::PendingUpdates,
        editor_host::tests::open_test_shell,
    };

    struct EmptyWindowView;

    impl ui::Render for EmptyWindowView {
        fn render(
            &mut self,
            _: &mut ui::Window,
            _: &mut ui::Context<Self>,
        ) -> impl ui::IntoElement {
            ui::div()
        }
    }

    #[test]
    fn check_rasterize_access_enforces_window_ownership_and_cloud_shell_id() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, shell_handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();

        let editors = app.update(|cx| {
            shell_handle
                .update(cx, |shell, _, cx| {
                    let pane_id = shell.state.split.active().id;
                    let editor = shell.editor_host.pane_entity(pane_id).expect("editor");
                    editor.update(cx, |view, cx| {
                        view.set_mode_immediate(PlaygroundMode::Edgeless, cx);
                    });
                    WindowContributions { shell }.editors()
                })
                .unwrap()
        });
        window.request_frame();
        platform.run_until_parked();

        let initial_handle = app.update(|cx| editors.active(cx).expect("active handle"));
        app.update(|cx| {
            initial_handle
                .edit_page(cx, |page| {
                    let sid = page.ensure_surface_block(1)?;
                    page.add_block(
                        "access-shape",
                        BlockSpec::Frame {
                            title: "Access".into(),
                            xywh: Some(PageDocSession::format_xywh([100.0, 100.0, 120.0, 80.0])),
                            presentation_index: Some("a0".into()),
                        },
                        Some(&sid),
                        None,
                        2,
                    )?;
                    Ok(())
                })
                .unwrap();
        });
        window.request_frame();
        platform.run_until_parked();

        // 1. Bind a sealed cloud workspace whose `remote_id` differs from `shell_id`.
        let account = AccountScope {
            origin: CanonicalOrigin::parse("https://rast-seal.example").unwrap(),
            user_id: "user-1".into(),
        };
        app.update(|cx| {
            shell_handle
                .update(cx, |shell, _, cx| {
                    let shell_id = shell.state.store.active_workspace().id.clone();
                    shell.state.store.workspaces[shell.state.store.active_workspace_idx].kind =
                        WorkspaceKind::Cloud;
                    let sess = WorkspaceSession::new(
                        "remote-sealed-ws",
                        "user-1",
                        1,
                        HostKind::Native,
                        "rast-seal-test",
                        "https://rast-seal.example",
                        1,
                    )
                    .unwrap();
                    shell
                        .cloud
                        .access
                        .insert(account.clone(), AccountAccess::Sealed);
                    shell.cloud.accounts.insert(
                        account.clone(),
                        DesktopCloudAccount {
                            profile: None,
                            workspaces: vec![RemoteWorkspace {
                                id: "remote-sealed-ws".into(),
                                name: "Sealed".into(),
                                read_only: false,
                            }],
                        },
                    );
                    shell.cloud.session_epochs.insert(account.clone(), 1);
                    shell.cloud.mounted_keys.insert(
                        (account.clone(), "remote-sealed-ws".into()),
                        shell_id.clone(),
                    );
                    shell.cloud.binding = Some(CloudBinding {
                        scope: account.clone(),
                        remote_id: "remote-sealed-ws".into(),
                        shell_id,
                        session: Arc::new(Mutex::new(sess)),
                        editor_updates: PendingUpdates::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                    });
                    cx.notify();
                })
                .unwrap();
        });
        window.request_frame();
        platform.run_until_parked();

        let sealed_handle = app.update(|cx| editors.active(cx).expect("cloud handle"));
        let sealed_slot: Rc<RefCell<Option<Result<Option<RasterizedCanvasImage>, EditorError>>>> =
            Rc::new(RefCell::new(None));
        {
            let slot = sealed_slot.clone();
            app.update(|cx| {
                let any_win: ui::AnyWindowHandle = shell_handle.into();
                let task = cx
                    .update_window(any_win, |_, window, cx| {
                        sealed_handle.edgeless_rasterize_elements(
                            &["access-shape".into()],
                            512,
                            8,
                            None,
                            window,
                            cx,
                        )
                    })
                    .unwrap();
                cx.foreground_executor()
                    .spawn(async move {
                        *slot.borrow_mut() = Some(task.await);
                    })
                    .detach();
            });
        }
        platform.run_until_parked();
        let sealed_res = sealed_slot.borrow_mut().take().expect("sealed result");
        assert!(
            matches!(sealed_res, Err(EditorError::Blocked)),
            "sealed cloud workspace must block rasterize via shell_id, got {sealed_res:?}"
        );

        // 2. Unseal the account, then verify a foreign window is rejected.
        app.update(|cx| {
            shell_handle
                .update(cx, |shell, _, cx| {
                    shell
                        .cloud
                        .access
                        .insert(account.clone(), AccountAccess::Active);
                    cx.notify();
                })
                .unwrap();
        });
        window.request_frame();
        platform.run_until_parked();

        let active_handle = app.update(|cx| editors.active(cx).expect("active cloud handle"));
        let other_window = app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_, cx| {
                cx.new(|_| EmptyWindowView)
            })
            .expect("foreign window")
        });
        let foreign_slot: Rc<RefCell<Option<Result<Option<RasterizedCanvasImage>, EditorError>>>> =
            Rc::new(RefCell::new(None));
        {
            let slot = foreign_slot.clone();
            app.update(|cx| {
                let task = other_window
                    .update(cx, |_, window, cx| {
                        active_handle.edgeless_rasterize_elements(
                            &["access-shape".into()],
                            512,
                            8,
                            None,
                            window,
                            cx,
                        )
                    })
                    .expect("foreign window update");
                cx.foreground_executor()
                    .spawn(async move {
                        *slot.borrow_mut() = Some(task.await);
                    })
                    .detach();
            });
        }
        platform.run_until_parked();
        let foreign_res = foreign_slot.borrow_mut().take().expect("foreign result");
        assert!(
            matches!(foreign_res, Err(EditorError::Blocked)),
            "rasterize on a foreign window must fail with Blocked, got {foreign_res:?}"
        );
    }
}
