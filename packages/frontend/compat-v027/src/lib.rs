#![forbid(unsafe_code)]

mod account_settings;
mod admin;
pub mod api_client;
pub mod auth;
mod billing;
pub mod blob_api;
mod catalog_api;
pub mod client_auth;
mod comments;
mod history;
pub mod http;
mod json_decode;
mod license;
mod link_preview;
mod members;
mod mentions;
pub mod migration;
mod notifications;
pub mod peer;
mod probe_api;
pub mod public_reader;
mod publication;
mod session_api;
pub mod stream;
pub mod sync;
pub mod workspace_settings;

use affine_store::{error, id_converter};

pub use account_settings::read_account_avatar;
pub use http::CompatV027Adapter;
pub use public_reader::CompatV027PublicReader;
