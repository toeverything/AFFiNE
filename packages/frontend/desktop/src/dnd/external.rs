use playground::{PlaygroundMode, PlaygroundView, overlays::ExternalDocDrop};
use ui::{App, Context, Entity, Pixels, Point, Window};

use crate::{
    split_view::{DocViewMode, PaneId},
    workbench::DesktopShellView,
};

pub(super) const MAX_FILES: usize = 20;

pub(super) fn file_limit(name: &str, mime: &str) -> usize {
    let suffix = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    if matches!(
        mime.to_ascii_lowercase().as_str(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/pjpeg"
            | "image/webp"
            | "image/gif"
            | "image/bmp"
            | "image/x-ms-bmp"
    ) || matches!(
        suffix.as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
    ) {
        32 * 1024 * 1024
    } else {
        64 * 1024 * 1024
    }
}

#[derive(Default)]
pub(super) struct ExternalBatch {
    pub(super) files: Vec<(String, String, Vec<u8>)>,
    pub(super) urls: Vec<String>,
    pub(super) rejected: usize,
}

impl ExternalBatch {
    pub(super) fn push_file(&mut self, name: String, mime: String, bytes: Vec<u8>) {
        if self.files.len() == MAX_FILES
            || bytes.is_empty()
            || bytes.len() > file_limit(&name, &mime)
        {
            self.rejected += 1;
        } else {
            self.files.push((name, mime, bytes));
        }
    }
}

#[derive(PartialEq)]
struct DropEditor {
    pane: PaneId,
    tab: u64,
    doc: String,
    editor: Entity<PlaygroundView>,
    mode: PlaygroundMode,
    route_mode: DocViewMode,
}

pub(super) struct PendingExternalDrop {
    pub(super) token: u32,
    workspace: String,
    target: DropEditor,
    drop: ExternalDocDrop,
    require_active: bool,
    #[cfg(target_arch = "wasm32")]
    pub(super) batch: ExternalBatch,
}

impl DesktopShellView {
    fn external_editor(&self, pane: PaneId, cx: &App) -> Option<DropEditor> {
        let pane = self
            .state
            .split
            .panes
            .iter()
            .find(|entry| entry.id == pane)?;
        let tab = pane.active_tab();
        let doc = tab.route.doc_id()?;
        if !self.state.is_openable_doc(doc) {
            return None;
        }
        let editor = self.editor_host.pane_entity(pane.id)?;
        let mode = editor.read(cx).mode();
        Some(DropEditor {
            pane: pane.id,
            tab: tab.id,
            doc: doc.into(),
            editor,
            mode,
            route_mode: tab.mode,
        })
    }

    fn external_target(
        &self,
        position: Point<Pixels>,
        window_active: bool,
        require_active: bool,
        freeze_note_fallback: bool,
        cx: &mut Context<Self>,
    ) -> Option<(DropEditor, ExternalDocDrop)> {
        if (require_active && (!window_active || cx.has_active_drag()))
            || self.has_blocking_modal()
            || crate::cloud::has_collab_overlay(self)
            || self.state.store.is_readonly_sqlite()
            || self.dnd.session.is_some()
        {
            return None;
        }
        self.state.split.panes.iter().find_map(|pane| {
            let target = self.external_editor(pane.id, cx)?;
            let drop = target.editor.update(cx, |view, _| {
                view.external_media_drop(position, (320.0, 180.0), freeze_note_fallback)
            })?;
            Some((target, drop))
        })
    }

    pub(super) fn hover_external_drop(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        require_active: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = self.external_target(
            position,
            window.is_window_active(),
            require_active,
            false,
            cx,
        );
        let active = target.is_some();
        self.dnd.external_hover = target.as_ref().map(|(target, _)| target.pane);
        self.dnd.preview.update(cx, |preview, cx| {
            preview.show_external(target.map(|(_, drop)| drop), self.state.theme, cx);
        });
        active
    }

    pub(super) fn begin_external_drop(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        require_active: bool,
        cx: &mut Context<Self>,
    ) -> Option<u32> {
        self.cancel_external_drop(cx);
        let (target, drop) = self.external_target(
            position,
            window.is_window_active(),
            require_active,
            true,
            cx,
        )?;
        let token = self.dnd.next_generation() as u32;
        self.dnd.pending_external_drop = Some(PendingExternalDrop {
            token,
            workspace: self.state.store.active_workspace().id.clone(),
            target,
            drop,
            require_active,
            #[cfg(target_arch = "wasm32")]
            batch: ExternalBatch::default(),
        });
        Some(token)
    }

    fn external_drop_is_live(&self, window_active: bool, cx: &App) -> bool {
        self.dnd
            .pending_external_drop
            .as_ref()
            .is_some_and(|pending| {
                (!pending.require_active || window_active)
                    && self.dnd.session.is_none()
                    && !self.has_blocking_modal()
                    && !crate::cloud::has_collab_overlay(self)
                    && !self.state.store.is_readonly_sqlite()
                    && pending.workspace == self.state.store.active_workspace().id
                    && self.external_editor(pending.target.pane, cx).as_ref()
                        == Some(&pending.target)
            })
    }

    pub(super) fn refresh_external_drop(&mut self, active: bool, cx: &mut Context<Self>) {
        #[cfg(not(target_arch = "wasm32"))]
        let lost_native_focus = self.dnd.native_hover_was_active && !active;
        #[cfg(target_arch = "wasm32")]
        let lost_native_focus = false;
        let lost_hover = self.dnd.external_hover.is_some_and(|pane| {
            lost_native_focus
                || self.has_blocking_modal()
                || crate::cloud::has_collab_overlay(self)
                || self.state.store.is_readonly_sqlite()
                || self.external_editor(pane, cx).is_none()
        });
        if lost_hover
            || (self.dnd.pending_external_drop.is_some() && !self.external_drop_is_live(active, cx))
        {
            #[cfg(not(target_arch = "wasm32"))]
            if lost_hover && cx.has_active_drag() {
                self.dnd.native_drag_canceled = true;
            }
            self.cancel_external_drop(cx);
        }
    }

    pub(super) fn cancel_external_drop(&mut self, cx: &mut Context<Self>) -> bool {
        let hover = self.dnd.external_hover.take().is_some();
        let pending = self.dnd.pending_external_drop.take().is_some();
        if hover {
            self.dnd.preview.update(cx, |preview, cx| {
                preview.show_external(None, self.state.theme, cx);
            });
        }
        hover || pending
    }

    pub(super) fn finish_external_drop(
        &mut self,
        token: u32,
        batch: ExternalBatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let live = self.external_drop_is_live(window.is_window_active(), cx);
        let Some(pending) = self
            .dnd
            .pending_external_drop
            .take_if(|drop| drop.token == token)
        else {
            return false;
        };
        if !live {
            return false;
        }
        let written = pending.target.editor.update(cx, |view, cx| {
            view.drop_external_media(
                pending.drop,
                batch.files,
                batch.urls,
                batch.rejected,
                window,
                cx,
            )
        });
        if written {
            self.sync_editors(cx);
        }
        written
    }
}
