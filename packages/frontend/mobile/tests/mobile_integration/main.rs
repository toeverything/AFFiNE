//! Integration tests for `affine-mobile` in a single test binary.

mod a11y_parity;
mod auth_forwarding;
mod cloud_shell;
mod collab_shell;
mod contributed_actions;
mod discussion_shell;
mod doc_display;
mod doc_info_cells;
mod docs_menu;
mod export_png;
#[cfg(not(target_family = "wasm"))]
mod host_sync_bridge;
mod interactive_clicks;
mod mobile_settings_auth_share;
mod mobile_shell_e2e;
mod native_auth_parity;
#[cfg(not(target_family = "wasm"))]
mod native_media_ownership;
mod page_chrome;
mod public_image_loading;
mod record_sheet_linked_doc;
mod scale_work_counts;
