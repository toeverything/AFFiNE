#[macro_use]
#[path = "../support/settings_ports.rs"]
mod settings_ports;

mod alloc;
mod collection_custom_property_filter;
#[cfg(not(target_family = "wasm"))]
mod contributions_frame_alloc;
mod database_backlinks_perf_parity;
mod docs_explorer_order_cache;
mod docs_explorer_rows;
mod member_list_window;
#[cfg(not(target_family = "wasm"))]
mod page_header_zero_alloc;
mod settings_parity;
#[cfg(not(target_family = "wasm"))]
mod template_snapshot_clone;
mod workbench_i18n_alloc;
