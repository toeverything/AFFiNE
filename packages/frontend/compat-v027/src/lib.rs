#![forbid(unsafe_code)]

pub mod api_client;
pub mod auth;
pub mod blob_api;
mod catalog_api;
pub mod client_auth;
mod comments;
mod history;
pub mod http;
mod members;
pub mod migration;
mod notifications;
pub mod peer;
mod probe_api;
pub mod public_reader;
mod publication;
mod session_api;
pub mod sync;

use affine_store::{error, id_converter};

pub use http::CompatV027Adapter;
pub use public_reader::CompatV027PublicReader;
