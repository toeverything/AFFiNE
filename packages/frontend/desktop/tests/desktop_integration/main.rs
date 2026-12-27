// `cloud_shell` also loads `settings_ports` because `desktop-harness` compiles it standalone.
#![allow(clippy::duplicate_mod)]

#[macro_use]
#[path = "../support/settings_ports.rs"]
mod settings_ports;

mod bs_zip_snapshot_interop;
mod cloud_shell;
mod cloud_startup_probe;
mod collab_shell;
mod confirm_modal_ssot_parity;
mod copy_as_image_isolation;
mod desktop_icons_and_hover;
#[cfg(not(target_family = "wasm"))]
mod editor_contributions_probe;
#[cfg(not(target_family = "wasm"))]
mod editor_entity_cached;
#[cfg(not(target_family = "wasm"))]
mod explorer_icon_lock_templates;
mod explorer_trash_confirm_parity;
#[cfg(not(target_family = "wasm"))]
mod favorites_reorder_fastpath;
mod filterbar_and_save_parity;
mod frame_panel_parity;
#[cfg(not(target_family = "wasm"))]
mod fulltext_search_jump;
mod header_trash_confirm_parity;
mod history_queued_reconciliation;
mod i18n_filters_and_menu;
mod local_share_parity;
#[cfg(not(target_family = "wasm"))]
mod lock_and_readonly_guards;
#[cfg(not(target_family = "wasm"))]
mod mindmap_template_backup;
mod organize_and_filterbar;
#[cfg(not(target_family = "wasm"))]
mod page_header_layout_parity;
#[cfg(not(target_family = "wasm"))]
mod page_header_pickers_parity;
mod persistence_coords;
mod properties_and_settings_style;
mod properties_panel_cache_parity;
mod public_image_cache;
mod quick_search_notifications_parity;
mod resize_handles_visual_parity;
mod settings_visual_parity;
mod sidebar_cross_drop_and_linked_tree;
mod sign_in_parity;
#[cfg(not(target_family = "wasm"))]
mod split_pane_todo_hit;
mod topbar_share_and_settings_parity;
mod trash_confirm_and_tooltip_parity;
mod workbench_i18n;
