//! Edgeless viewport, focus, and offscreen rasterization hooks on [`EditorHandle`].

use playground::edgeless::EdgelessRasterizeExclusions;
#[cfg(not(any(target_family = "wasm", target_os = "android", target_os = "ios")))]
use playground::{CaptureError, PlaygroundView};
use ui::{App, Window};

use super::{EditorError, EditorHandle};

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
            !shell.workbench_input_blocked(window, cx)
                && shell.workspace_export_allowed(&self.pane.scope.workspace_id)
                && shell.state.is_openable_doc(&self.pane.scope.doc_id)
        });
        if !export_allowed.unwrap_or(false) {
            return Err(EditorError::Blocked);
        }
        Ok(view)
    }
}
