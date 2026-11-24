//! Cloud types and shell event JSON shared by the mobile hosts.

#![forbid(unsafe_code)]

use affine_store::AccountScope;

pub mod auth;
pub mod callback;
pub mod events;
pub mod inbox;
pub mod stream;

/// The document peer of one workspace of one account. Two accounts, or two servers, can hold
/// a workspace with the same ID, so the workspace ID alone never names a peer.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PeerKey {
    pub scope: AccountScope,
    pub workspace_id: String,
}
