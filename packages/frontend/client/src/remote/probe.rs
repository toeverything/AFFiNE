use affine_store::CanonicalOrigin;
use serde_json::Value;

use super::RemoteFuture;

/// What a server reports about itself before it is added.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerProbe {
    pub name: String,
    pub version: String,
    pub captcha_required: bool,
    pub config: Option<Value>,
}

pub trait ServerProbePort {
    fn probe<'a>(&'a mut self, origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe>;
}
