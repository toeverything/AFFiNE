//! Cloud accounts of the native desktop app.
//!
//! Each window shell gets a `DesktopCloud` with the bearer-token ports of the legacy cloud
//! adapter (`affine-compat-v027`), the generation-checked credential vault of
//! `affine-desktop`, and a [`host::NativeCloudHost`] over the replicas that the windows share.
//! The byte transports and the credential cipher come from the composition root.

pub mod host;
pub mod plain;
pub mod ports;
mod replica;
mod sockets;
pub mod transport;
pub mod vault;

#[cfg(test)]
mod replica_tests;
#[cfg(test)]
mod shell_tests;
#[cfg(test)]
mod tests;

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use affine_client::{
    host::PlatformKind,
    remote::{
        PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocHead, PublicDocReader,
        RemoteFuture,
    },
};
use affine_compat_v027::{CompatV027PublicReader, api_client::ApiClientKind};
use affine_desktop::{
    DesktopShellView,
    cloud::{
        DesktopAuthCallback, DesktopCloud, DesktopCollabPorts, DesktopCredentialCipher,
        DesktopFileCredentialVault, DesktopReleaseChannel,
    },
};
use anyhow::{Context as _, Result};
use tokio::runtime::Handle;
use ui::{App, Context, Task, WindowHandle};

use crate::{deep_link::AuthLink, platform::unix_ms};
use host::{CloudShared, NativeCloudHost};
use ports::BearerPorts;
use transport::{ByteHttp, ByteSocket, NativeHttp};

/// What the composition root gives the cloud of every window.
pub struct NativeCloudConfig {
    pub data_dir: PathBuf,
    pub runtime: Handle,
    pub http: Arc<dyn ByteHttp>,
    pub sockets: Arc<dyn ByteSocket>,
    pub cipher: Arc<dyn DesktopCredentialCipher>,
    /// Open the authorization page in the system browser.
    pub open_url: Rc<dyn Fn(&str)>,
}

/// The cloud of the process: its configuration and the state that the windows share.
pub struct NativeCloud {
    http: Arc<dyn ByteHttp>,
    cipher: Arc<dyn DesktopCredentialCipher>,
    shared: Rc<CloudShared>,
}

/// The installation ID of this data directory, created on the first start.
fn installation_id(data_dir: &Path) -> Result<String> {
    let path = data_dir.join("cloud-installation-id");
    match std::fs::read_to_string(&path) {
        Ok(id) if !id.trim().is_empty() => return Ok(id.trim().to_owned()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("read the installation ID"),
    }
    let id = uuid::Uuid::new_v4().as_hyphenated().to_string();
    std::fs::write(&path, &id).context("write the installation ID")?;
    Ok(id)
}

impl NativeCloud {
    pub fn new(config: NativeCloudConfig) -> Result<Self> {
        let installation_id = installation_id(&config.data_dir)?;
        Ok(Self {
            http: config.http,
            cipher: config.cipher,
            shared: Rc::new(CloudShared::new(
                config.data_dir,
                config.runtime,
                config.sockets,
                installation_id,
                config.open_url,
            )),
        })
    }

    fn ports(&self) -> BearerPorts {
        let shared = &self.shared;
        BearerPorts::new(
            NativeHttp(self.http.clone()),
            shared.installation_id.clone(),
            shared.tokens.clone(),
            shared.notices.clone(),
        )
    }

    /// Give `shell` its cloud accounts, collaboration ports, and replica clock.
    pub fn attach(
        &self,
        shell: &mut DesktopShellView,
        cx: &mut Context<DesktopShellView>,
    ) -> Result<()> {
        let shared = &self.shared;
        let vault = DesktopFileCredentialVault::new(
            shared.data_dir.join("credentials"),
            self.cipher.clone(),
            shared.runtime.clone(),
        );
        let cloud = DesktopCloud::for_release(
            PlatformKind::Desktop,
            DesktopReleaseChannel::build(),
            None,
            Box::new(self.ports()),
            Box::new(vault),
            Box::new(NativeCloudHost(shared.clone())),
        )?;
        shell.attach_cloud(cloud, cx);
        shell.attach_collab_ports(
            DesktopCollabPorts {
                members: Some(Box::new(self.ports())),
                publication: Some(Box::new(self.ports())),
                history: Some(Box::new(self.ports())),
                public_reader: Some(Box::new(NativePublicReader(CompatV027PublicReader::new(
                    NativeHttp(self.http.clone()),
                    ApiClientKind::Native,
                    unix_ms(),
                )))),
                local_copy_host: None,
            },
            cx,
        );
        shell.start_web_cloud_clock(unix_ms, cx);
        Ok(())
    }

    /// Write the edits of every cloud workspace to its replica database.
    pub fn save(&self) -> affine_client::ClientResult<()> {
        self.shared.save()
    }

    #[cfg(test)]
    pub(crate) fn shared(&self) -> Rc<CloudShared> {
        self.shared.clone()
    }

    /// Write the edits of every cloud workspace and close their replicas.
    pub fn close(&self) -> affine_client::ClientResult<()> {
        self.shared.close_all()
    }
}

/// The anonymous reader of published documents. It holds no account and no credential.
struct NativePublicReader(CompatV027PublicReader<NativeHttp>);

impl PublicDocReader for NativePublicReader {
    fn head_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocHead> {
        self.0.set_now_ms(unix_ms());
        self.0.head_public_doc(address)
    }

    fn fetch_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocBundle> {
        self.0.set_now_ms(unix_ms());
        self.0.fetch_public_doc(address)
    }

    fn fetch_public_blob<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
        key: &'a str,
    ) -> RemoteFuture<'a, PublicDocBlob> {
        self.0.set_now_ms(unix_ms());
        self.0.fetch_public_blob(address, key)
    }
}

/// Give a sign-in callback to the sign-in that `shell` started. A callback that belongs to no
/// pending sign-in, or an OAuth callback with another state, returns no task. `OpenAppSignIn`
/// opens the sign-in dialog.
pub fn deliver_auth_link(
    shell: &mut DesktopShellView,
    link: &AuthLink,
    cx: &mut Context<DesktopShellView>,
) -> Option<Task<bool>> {
    let callback = match link.clone() {
        AuthLink::OAuth { code, state } => {
            if !shell.accepts_web_oauth(&state) {
                return None;
            }
            DesktopAuthCallback::OAuth { code, state }
        }
        AuthLink::MagicLink { email, token } => {
            DesktopAuthCallback::MagicLink { email, code: token }
        }
        AuthLink::OpenAppSignIn => {
            shell.open_cloud_sign_in(None, None, String::new(), cx);
            return None;
        }
    };
    shell.apply_auth_callback(callback, cx)
}

/// The windows of the app with a shell, the active one first.
pub fn shell_windows(cx: &App) -> Vec<WindowHandle<DesktopShellView>> {
    let active = cx.active_window().and_then(|window| window.downcast());
    active
        .into_iter()
        .chain(
            cx.windows()
                .iter()
                .filter_map(|window| window.downcast())
                .filter(|window| Some(*window) != active),
        )
        .collect()
}

/// Give a sign-in callback to the window that started its sign-in, in the order of `windows`,
/// and bring that window to the front. `OpenAppSignIn` goes to the first window. Return whether
/// a window took the link.
pub fn route_auth_link(
    link: &AuthLink,
    windows: &[WindowHandle<DesktopShellView>],
    cx: &mut App,
) -> bool {
    let windows = match link {
        AuthLink::OpenAppSignIn => windows.get(..1).unwrap_or_default(),
        AuthLink::OAuth { .. } | AuthLink::MagicLink { .. } => windows,
    };
    windows.iter().any(|window| {
        window
            .update(cx, |shell, window, cx| {
                let task = deliver_auth_link(shell, link, cx);
                let took = task.is_some() || matches!(link, AuthLink::OpenAppSignIn);
                if let Some(task) = task {
                    task.detach();
                }
                if took {
                    window.activate_window();
                }
                took
            })
            .unwrap_or(false)
    })
}
