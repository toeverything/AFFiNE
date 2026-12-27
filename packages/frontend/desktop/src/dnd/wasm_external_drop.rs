//! Translate browser host events to the desktop shell's external drop session.

use std::cell::RefCell;

use ui::{AsyncWindowContext, WeakEntity, Window, point, px};
use wasm_bindgen::prelude::*;

use crate::workbench::DesktopShellView;

thread_local! {
    static HOST: RefCell<Option<(AsyncWindowContext, WeakEntity<DesktopShellView>)>> = const { RefCell::new(None) };
}

pub(crate) fn bind(window: AsyncWindowContext, shell: WeakEntity<DesktopShellView>) {
    HOST.set(Some((window, shell)));
}

fn update<R>(
    f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut ui::Context<DesktopShellView>) -> R,
) -> Option<R> {
    let (mut window, shell) = HOST.with(|host| host.borrow().clone())?;
    window
        .update(|window, app| shell.update(app, |shell, cx| f(shell, window, cx)))
        .ok()?
        .ok()
}

#[wasm_bindgen]
pub fn web_external_drop_hover(x: f32, y: f32) -> bool {
    update(|shell, window, cx| shell.hover_external_drop(point(px(x), px(y)), window, true, cx))
        .unwrap_or(false)
}

#[wasm_bindgen]
pub fn web_external_drop_begin(x: f32, y: f32) -> Option<u32> {
    update(|shell, window, cx| shell.begin_external_drop(point(px(x), px(y)), window, true, cx))
        .flatten()
}

#[wasm_bindgen]
pub fn web_external_drop_cancel() {
    update(|shell, _, cx| shell.cancel_external_drop(cx));
}

#[wasm_bindgen]
pub fn web_external_drop_file(token: u32, name: String, mime: String, bytes: Vec<u8>) -> bool {
    update(|shell, _, _| {
        let Some(pending) = shell
            .dnd
            .pending_external_drop
            .as_mut()
            .filter(|entry| entry.token == token)
        else {
            return false;
        };
        pending.batch.push_file(name, mime, bytes);
        true
    })
    .unwrap_or(false)
}

#[wasm_bindgen]
pub fn web_external_drop_finish(token: u32, urls: Vec<String>, rejected: usize) -> bool {
    update(|shell, window, cx| {
        let Some(pending) = shell
            .dnd
            .pending_external_drop
            .as_mut()
            .filter(|entry| entry.token == token)
        else {
            return false;
        };
        let mut batch = std::mem::take(&mut pending.batch);
        batch.urls = urls;
        batch.rejected += rejected;
        shell.finish_external_drop(token, batch, window, cx)
    })
    .unwrap_or(false)
}
