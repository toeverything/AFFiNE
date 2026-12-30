//! Cloud accounts of the native desktop app.
//!
//! Each window shell gets a `DesktopCloud` with the bearer-token ports of the legacy cloud
//! adapter (`affine-compat-v027`), the generation-checked credential vault of
//! `affine-desktop`, and a [`host::NativeCloudHost`] over the replicas that the windows share.
//! The byte transports and the credential cipher come from the composition root:
//! [`NativeCloudConfig::system`] gives the transports and the cipher of the system.

mod authenticated_http;
mod blob_prefetch;
pub mod host;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod macos_http;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod macos_keychain;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos_objc;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod macos_ws;
pub mod plain;
pub mod ports;
mod refresh;
mod replica;
mod sockets;
pub mod transport;
pub mod vault;
mod workspace_names;
mod workspace_profile;
pub(crate) use workspace_profile::read_committed_local_profile_roots;

#[cfg(test)]
mod blob_sync_tests;
#[cfg(test)]
mod refresh_tests;
#[cfg(test)]
mod replica_tests;
#[cfg(test)]
mod shell_tests;
#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod tests;

use std::{
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
};

use affine_client::{
    host::PlatformKind,
    remote::{
        BlobManagementPort, BlobPort, ByteStreamPort, CatalogPort, LinkPreview, LinkPreviewPort,
        PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocHead, PublicDocReader,
        RemoteFuture,
    },
};
use affine_compat_v027::{
    CompatV027Adapter, CompatV027PublicReader, api_client::ApiClientKind, read_account_avatar,
};
use affine_desktop::{
    DesktopShellView,
    cloud::{
        CanonicalOrigin, CatalogPorts, DesktopAuthCallback, DesktopCloud, DesktopCollabPorts,
        DesktopCredentialCipher, DesktopFileCredentialVault, DesktopReleaseChannel, DocFactsPorts,
        LinkPreviewPorts, StreamPorts,
    },
};
use anyhow::{Context as _, Result};
use tokio::runtime::Handle;
use ui::{App, Context, Task, WindowHandle};

use crate::{deep_link::AuthLink, local_host::SqliteLocalStore, platform::unix_ms};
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

impl NativeCloudConfig {
    /// The transports and the credential cipher of the system. On macOS, `NSURLSession`
    /// carries `https://` and `wss://` and the Keychain keeps the credential key; the plain
    /// transports carry `http://` and `ws://`. Elsewhere only the plain transports run, and
    /// the credential records are bound but not encrypted.
    pub fn system(data_dir: PathBuf, runtime: Handle, open_url: Rc<dyn Fn(&str)>) -> Result<Self> {
        let plain_http: Arc<dyn ByteHttp> = Arc::new(plain::PlainHttp::new(runtime.clone())?);
        let plain_sockets: Arc<dyn ByteSocket> = Arc::new(plain::PlainSocket::new(runtime.clone()));
        #[cfg(target_os = "macos")]
        let (http, sockets, cipher): (_, _, Arc<dyn DesktopCredentialCipher>) = (
            Arc::new(transport::ByScheme::<Arc<dyn ByteHttp>> {
                plain: plain_http,
                tls: Arc::new(macos_http::UrlSessionHttp),
            }),
            Arc::new(transport::ByScheme::<Arc<dyn ByteSocket>> {
                plain: plain_sockets,
                tls: Arc::new(macos_ws::UrlSessionSocket::new(runtime.clone())),
            }),
            Arc::new(macos_keychain::KeychainCipher::new(&installation_id(
                &data_dir,
            )?)),
        );
        #[cfg(not(target_os = "macos"))]
        let (http, sockets, cipher): (_, _, Arc<dyn DesktopCredentialCipher>) = (
            plain_http,
            plain_sockets,
            Arc::new(vault::BoundRecordCipher),
        );
        Ok(Self {
            data_dir,
            runtime,
            http,
            sockets,
            cipher,
            open_url,
        })
    }
}

/// The cloud of the process: its configuration and the state that the windows share.
pub struct NativeCloud {
    http: Arc<dyn ByteHttp>,
    cipher: Arc<dyn DesktopCredentialCipher>,
    shared: Rc<CloudShared>,
    local_store: Weak<SqliteLocalStore>,
}

fn bearer_ports(http: &Arc<dyn ByteHttp>, shared: &Rc<CloudShared>) -> BearerPorts {
    BearerPorts::new(NativeHttp(http.clone()), shared)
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
        let auth = refresh::NativeAuth::new(NativeHttp(config.http.clone()), config.cipher.clone());
        Ok(Self {
            http: config.http,
            cipher: config.cipher,
            shared: Rc::new(CloudShared::new(
                config.data_dir,
                config.runtime,
                config.sockets,
                installation_id,
                config.open_url,
                auth,
            )),
            local_store: Weak::new(),
        })
    }

    pub(crate) fn bind_local_store(&mut self, store: &Rc<SqliteLocalStore>) {
        self.local_store = Rc::downgrade(store);
    }

    fn ports(&self) -> BearerPorts {
        bearer_ports(&self.http, &self.shared)
    }

    /// The ports that open streamed responses on the server of a signed-in account, with the
    /// access token of that account.
    fn stream_ports(&self) -> StreamPorts {
        let (http, shared) = (self.http.clone(), self.shared.clone());
        Rc::new(move || Box::new(bearer_ports(&http, &shared)) as Box<dyn ByteStreamPort>)
    }

    /// The ports that manage the blobs of the workspaces of a signed-in account, one for each
    /// request.
    fn blob_management_ports(&self) -> Rc<dyn Fn() -> Box<dyn BlobManagementPort>> {
        let (http, shared) = (self.http.clone(), self.shared.clone());
        Rc::new(move || Box::new(bearer_ports(&http, &shared)) as Box<dyn BlobManagementPort>)
    }

    /// The ports that read cloud workspace root snapshots in parallel to resolve display names.
    fn catalog_ports(&self) -> CatalogPorts {
        let (http, shared) = (self.http.clone(), self.shared.clone());
        Rc::new(move || Box::new(bearer_ports(&http, &shared)) as Box<dyn CatalogPort>)
    }

    /// Uncredentialed link preview ports for bookmark and external embed reloads.
    fn link_preview_ports(&self) -> LinkPreviewPorts {
        let http = self.http.clone();
        let installation_id = self.shared.installation_id.clone();
        Rc::new(move || {
            let adapter =
                ports::native_adapter(NativeHttp(http.clone()), installation_id.clone(), unix_ms());
            Box::new(NativeLinkPreviewPort(adapter)) as Box<dyn LinkPreviewPort>
        })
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
            Box::new(NativeCloudHost::new(shared.clone())),
        )?
        .with_billing(Box::new(self.ports()))
        .with_license(Box::new(self.ports()))
        .with_admin(Box::new(self.ports()), Box::new(self.ports()));
        shell.attach_cloud(cloud, cx);
        let (http, ports_shared) = (self.http.clone(), shared.clone());
        let blob_ports: host::BlobPorts =
            Rc::new(move || Box::new(bearer_ports(&http, &ports_shared)) as Box<dyn BlobPort>);
        let stream_ports = self.stream_ports();
        let avatar_ports = stream_ports.clone();
        shell.set_account_avatar_reader(
            move |scope, url| {
                let mut port = avatar_ports();
                Box::pin(async move { read_account_avatar(port.as_mut(), &scope, &url).await })
            },
            cx,
        );
        shell.attach_collab_ports(
            DesktopCollabPorts {
                comments: Some(Box::new(self.ports())),
                notifications: Some(Box::new(self.ports())),
                members: Some(Box::new(self.ports())),
                publication: Some(Box::new(self.ports())),
                history: Some(Box::new(self.ports())),
                public_reader: Some(Box::new(NativePublicReader(CompatV027PublicReader::new(
                    NativeHttp(self.http.clone()),
                    ApiClientKind::Native,
                    unix_ms(),
                )))),
                local_copy_host: None,
                blob_management: Some(self.blob_management_ports()),
                catalog_ports: Some(self.catalog_ports()),
                workspace_name_store: Some(Box::new(
                    workspace_names::NativeWorkspaceNameStore::new(
                        shared.data_dir.join("workspace-names"),
                    ),
                )),
                workspace_profile_store: Some(Rc::new(workspace_profile::NativeProfileStore {
                    cloud: shared.clone(),
                    local: self.local_store.clone(),
                })),
                workspace_blob_ports: Some(blob_ports.clone()),
                stream_ports: Some(stream_ports),
                link_preview_ports: Some(self.link_preview_ports()),
                opaque_events: Some(shared.opaque_events.clone()),
            },
            cx,
        );
        shell.attach_mention_members_port(Box::new(self.ports()));
        shell.attach_doc_facts_ports(
            DocFactsPorts {
                members: Some(Box::new(self.ports())),
                publication: Some(Box::new(self.ports())),
            },
            cx,
        );
        // The clock ticks the shared replicas through a host of its own, so an account
        // operation of the shell stops no sync, and received frames wake it.
        shell.start_cloud_replica_clock(
            Box::new(NativeCloudHost::new(shared.clone()).with_blob_ports(blob_ports)),
            shared.wake.clone(),
            unix_ms,
            cx,
        );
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

/// Uncredentialed link preview port over the native desktop HTTP transport.
struct NativeLinkPreviewPort(CompatV027Adapter<NativeHttp>);

impl LinkPreviewPort for NativeLinkPreviewPort {
    fn fetch_link_preview<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        url: &'a str,
    ) -> RemoteFuture<'a, LinkPreview> {
        self.0.set_now_ms(unix_ms());
        self.0.fetch_link_preview(origin, url)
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
/// pending sign-in, an OAuth callback with another state, or a magic link for another email
/// returns no task. `OpenAppSignIn`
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
            if !shell.accepts_magic_link(&email) {
                return None;
            }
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
