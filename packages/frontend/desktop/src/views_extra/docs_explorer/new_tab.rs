//! Opening a document in a new tab: a browser tab on Web Desktop, an app tab elsewhere.

use crate::workbench::DesktopShellView;

pub(in crate::views_extra) fn open_in_new_tab(shell: &mut DesktopShellView, id: &str) {
    // Web Desktop hides the app tab bar and leaves tabs to the browser.
    #[cfg(target_arch = "wasm32")]
    if shell.state.web_chrome {
        let workspace = String::from(js_sys::encode_uri_component(
            &shell.state.store.active_workspace().id,
        ));
        let doc = String::from(js_sys::encode_uri_component(id));
        shell.save_local_workspaces();
        crate::wasm_entry::open_document_tab(
            &format!("/desktop/?workspace={workspace}&doc={doc}"),
            "_blank",
            "noopener",
        );
        return;
    }
    shell.state.open_header_doc_in_new_tab(id);
}
