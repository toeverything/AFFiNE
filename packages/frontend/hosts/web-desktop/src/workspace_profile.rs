//! Read workspace profile data and write avatar blobs through the browser host.

use affine_client::{ClientError, enable_cloud::SourceFuture};
use affine_desktop::cloud::{AccountScope, WorkspaceProfileStore};
use js_sys::{Array, Uint8Array};
use wasm_bindgen::JsCast as _;
use wasm_bindgen_futures::JsFuture;

use crate::{
    socket::{BrowserCloud, browser_error},
    workspace::Replicas,
};

pub(crate) struct WebWorkspaceProfileStore {
    pub browser: BrowserCloud,
    pub origin: String,
    pub replicas: Replicas,
}

impl WorkspaceProfileStore for WebWorkspaceProfileStore {
    fn read_root<'a>(
        &'a self,
        scope: &'a AccountScope,
        workspace: &'a str,
    ) -> SourceFuture<'a, Vec<Vec<u8>>> {
        Box::pin(async move {
            if scope.origin.as_str() != self.origin {
                return Ok(Vec::new());
            }
            let read = self
                .browser
                .read_profile_root(&scope.user_id, workspace)
                .map_err(browser_error)?;
            let frames = JsFuture::from(read).await.map_err(browser_error)?;
            Ok(Array::from(&frames)
                .iter()
                .map(|frame| Uint8Array::new(&frame).to_vec())
                .collect())
        })
    }

    fn read_blob<'a>(
        &'a self,
        scope: Option<&'a AccountScope>,
        workspace: &'a str,
        key: &'a str,
    ) -> SourceFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            if scope.is_some_and(|scope| scope.origin.as_str() != self.origin) {
                return Ok(None);
            }
            let account = scope.map(|scope| scope.user_id.clone());
            let read = self
                .browser
                .read_profile_blob(account, workspace, key)
                .map_err(browser_error)?;
            let bytes = JsFuture::from(read).await.map_err(browser_error)?;
            Ok(bytes
                .dyn_into::<Uint8Array>()
                .ok()
                .map(|bytes| bytes.to_vec()))
        })
    }

    fn write_blob<'a>(
        &'a self,
        scope: &'a AccountScope,
        workspace: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: &'a [u8],
        downloaded: bool,
    ) -> SourceFuture<'a, ()> {
        Box::pin(async move {
            let io = self
                .replicas
                .borrow()
                .get(&(scope.clone(), workspace.to_owned()))
                .map(|replica| replica.io.clone());
            let Some(io) = io else {
                if downloaded {
                    return Ok(());
                }
                return Err(ClientError::Store("The workspace is closed.".into()));
            };
            let write = io
                .write_profile_blob(key, mime, bytes, downloaded)
                .map_err(browser_error)?;
            JsFuture::from(write).await.map_err(browser_error)?;
            Ok(())
        })
    }
}
