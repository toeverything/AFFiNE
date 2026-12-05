//! Cloud accounts of the iOS host: the Keychain credential vault, the `URLSession` HTTP and
//! WebSocket transport, sign-in callbacks, and the runtime that composes them with
//! `affine-client` and the legacy adapters of `affine-compat-v027`.

mod callback;
mod events;
mod host_calls;
mod legacy;
mod runtime;
mod transport;
mod vault;

pub use callback::{AuthCallback, ParsedCallback, is_auth_callback, parse_auth_callback};
pub use host_calls::{HostCallKind, HostCalls, HostGone, HostReply, KeychainOp};
pub use legacy::LegacyImport;
pub use runtime::{CloudCommand, CloudConfig, CloudRuntime, SignInAction};
pub use transport::{IosHttpTransport, PeerKey, SOCKET_PATH, WsBridge, WsFrame};
pub use vault::{IosCredentialVault, VAULT_SERVICE};
