//! Web Desktop composition root.

#![forbid(unsafe_code)]

#[cfg(any(target_arch = "wasm32", test))]
use affine_client::WorkspaceSyncProgress;
use affine_client::remote::PublicDocAddress;

fn public_address(url: &str, origin: &str) -> Option<PublicDocAddress> {
    PublicDocAddress::from_share_url(url).filter(|address| address.origin.as_str() == origin)
}

/// Whether a resume of its account restarts a replica: one that stopped, or one whose
/// connection the server refused for its credential.
#[cfg(any(target_arch = "wasm32", test))]
fn resumes_replica(active: bool, status: &affine_client::WorkspaceSyncStatus) -> bool {
    !active || matches!(status, affine_client::WorkspaceSyncStatus::AuthRequired)
}

/// Keep the last sync progress while its final writes are pending.
/// A store write can also follow a remote update when the replica is already in sync.
#[cfg(any(target_arch = "wasm32", test))]
fn replica_sync_progress(
    previous: Option<WorkspaceSyncProgress>,
    progress: Option<WorkspaceSyncProgress>,
    storage_pending: bool,
    failed: bool,
) -> Option<WorkspaceSyncProgress> {
    use WorkspaceSyncProgress::{Failed, Synced, Syncing};

    match progress {
        Some(Synced | Syncing { .. }) if failed => Some(Failed),
        Some(Synced) if storage_pending && matches!(previous, Some(Syncing { .. })) => previous,
        Some(Synced) if storage_pending => Some(Syncing {
            settled: 0,
            total: 1,
        }),
        _ => progress,
    }
}

/// The user that the `affine_user_id` cookie names. A missing or empty cookie names none, so
/// the session endpoint decides for the known accounts.
#[cfg(any(target_arch = "wasm32", test))]
fn cookie_user_id(cookie: Option<String>) -> Option<String> {
    cookie.filter(|id| !id.is_empty())
}

/// Evaluate Web Desktop network metering with Safari 17+ polarity:
/// `navigator.connection == undefined` (`has_connection == false`) returns `Unknown` (which
/// Web Desktop policy ALLOWS), pausing only when offline, `saveData == true`, or `2g`/`slow-2g`.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn evaluate_web_network_metering(
    online: Option<bool>,
    has_connection: bool,
    save_data: bool,
    effective_type: Option<&str>,
) -> affine_client::space_sync::NetworkMetering {
    use affine_client::space_sync::NetworkMetering;
    if online == Some(false) {
        return NetworkMetering::Metered;
    }
    if !has_connection {
        return NetworkMetering::Unknown;
    }
    if save_data || matches!(effective_type, Some("slow-2g" | "2g")) {
        return NetworkMetering::Metered;
    }
    NetworkMetering::Unmetered
}

/// Evaluate `navigator.storage.estimate()` headroom: pause when `quota > 0` and either fewer than
/// `256 MiB` remain or usage ratio is `>= 85%`. Fail-open (`true`) when `quota == 0`.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn evaluate_web_storage_quota(usage: u64, quota: u64) -> bool {
    const MIN_FREE_BYTES: u64 = 256 * 1024 * 1024;
    if quota == 0 {
        return true;
    }
    let free = quota.saturating_sub(usage);
    if free < MIN_FREE_BYTES {
        return false;
    }
    usage.saturating_mul(100) < quota.saturating_mul(85)
}

/// Whether a queued lazy refresh is eligible to load from IndexedDB.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn should_refresh_lazy_doc(
    foreground: bool,
    managed: bool,
    recovery_allowed: bool,
    unopened_doc: bool,
) -> bool {
    foreground || managed || (recovery_allowed && unopened_doc)
}

/// Whether an in-flight lazy IndexedDB read should be retained on this poll.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn should_retain_lazy_read(
    foreground: bool,
    managed: bool,
    recovery_allowed: bool,
    unopened_doc: bool,
    refreshing: bool,
    pending: bool,
) -> bool {
    foreground
        || (refreshing
            && should_refresh_lazy_doc(foreground, managed, recovery_allowed, unopened_doc))
        || (recovery_allowed && pending)
}

/// Whether a scanned IndexedDB marker row matches the in-memory pending markers without
/// introducing a concurrent delete marker or tombstone.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn reconcile_row_unchanged(
    tombstone: bool,
    writes_match: bool,
    has_delete_markers: bool,
    deletes_match: bool,
) -> bool {
    (!tombstone && writes_match && !has_delete_markers) || deletes_match
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn is_web_desktop_public_url(url: &str, origin: &str) -> bool {
    public_address(url, origin).is_some()
}

#[cfg(target_arch = "wasm32")]
mod http_transport;

#[cfg(target_arch = "wasm32")]
mod blobs;
#[cfg(target_arch = "wasm32")]
mod copy;
#[cfg(any(target_arch = "wasm32", test))]
mod copy_subscriptions;
#[cfg(any(target_arch = "wasm32", test))]
mod open_flight;
#[cfg(target_arch = "wasm32")]
mod peer;
#[cfg(target_arch = "wasm32")]
mod ports;
#[cfg(any(target_arch = "wasm32", test))]
mod read_barrier;
#[cfg(target_arch = "wasm32")]
mod search;
#[cfg(any(target_arch = "wasm32", test))]
mod session_notices;
#[cfg(target_arch = "wasm32")]
mod socket;
#[cfg(target_arch = "wasm32")]
mod vault;
#[cfg(target_arch = "wasm32")]
mod workspace;
#[cfg(target_arch = "wasm32")]
mod workspace_profile;

#[cfg(target_arch = "wasm32")]
pub use affine_desktop::*;
#[cfg(target_arch = "wasm32")]
pub use http_transport::WebHttpTransport;
#[cfg(target_arch = "wasm32")]
pub use mount::mount_web_desktop;
#[cfg(target_arch = "wasm32")]
pub use socket::BrowserCloud;

/// `true` when this build exports the default `mount_web_desktop_host` entry (`entry`
/// feature). An app root that builds without it exports its own entry and calls
/// `mount_web_desktop`.
pub const DEFAULT_ENTRY: bool = cfg!(feature = "entry");

#[cfg(target_arch = "wasm32")]
mod mount {
    use std::rc::Rc;

    use affine_client::{
        doc_sync::SyncWake,
        host::PlatformKind,
        remote::{
            BlobManagementPort, BlobPort, ByteStreamPort, CatalogPort, LinkPreview,
            LinkPreviewPort, OpaqueEventHub, PublicDocAddress, PublicDocBlob, PublicDocBundle,
            PublicDocHead, PublicDocReader, RemoteFuture,
        },
    };
    use affine_compat_v027::{
        CompatV027Adapter, CompatV027PublicReader, api_client::ApiClientKind, http::HttpClient,
        read_account_avatar, sync::is_reserved_event,
    };
    use affine_desktop::{
        cloud::{
            CanonicalOrigin, DesktopAuthCallback, DesktopCloud, DesktopCollabPorts,
            DesktopReleaseChannel, DocFactsPorts, LinkPreviewPorts, StreamPorts,
        },
        wasm_entry::{WebDesktopHost, WebDesktopStore, mount_web_desktop_with_configure},
    };
    use wasm_bindgen::prelude::*;

    use crate::{
        copy::CopyHost,
        http_transport::WebHttpTransport,
        ports::{CookiePorts, SessionNotices},
        public_address,
        socket::BrowserCloud,
        vault::CookieVault,
        workspace::{Replicas, WebHost, WebLastWorkspace, WebWorkspaceNameStore},
        workspace_profile::WebWorkspaceProfileStore,
    };

    struct WebPublicReader(CompatV027PublicReader<WebHttpTransport>);

    struct WebLinkPreviewPort(CompatV027Adapter<crate::http_transport::WebHttp>);

    impl LinkPreviewPort for WebLinkPreviewPort {
        fn fetch_link_preview<'a>(
            &'a mut self,
            origin: &'a CanonicalOrigin,
            url: &'a str,
        ) -> RemoteFuture<'a, LinkPreview> {
            self.0.set_now_ms(js_sys::Date::now() as i64);
            self.0.fetch_link_preview(origin, url)
        }
    }

    impl PublicDocReader for WebPublicReader {
        fn head_public_doc<'a>(
            &'a mut self,
            address: &'a PublicDocAddress,
        ) -> RemoteFuture<'a, PublicDocHead> {
            self.0.set_now_ms(js_sys::Date::now() as i64);
            self.0.head_public_doc(address)
        }

        fn fetch_public_doc<'a>(
            &'a mut self,
            address: &'a PublicDocAddress,
        ) -> RemoteFuture<'a, PublicDocBundle> {
            self.0.set_now_ms(js_sys::Date::now() as i64);
            self.0.fetch_public_doc(address)
        }

        fn fetch_public_blob<'a>(
            &'a mut self,
            address: &'a PublicDocAddress,
            key: &'a str,
        ) -> RemoteFuture<'a, PublicDocBlob> {
            self.0.set_now_ms(js_sys::Date::now() as i64);
            self.0.fetch_public_blob(address, key)
        }
    }

    fn string_field(value: &JsValue, name: &str) -> Option<String> {
        js_sys::Reflect::get(value, &name.into()).ok()?.as_string()
    }

    /// Mount the Web Desktop shell with its cloud and collaboration ports.
    #[cfg(feature = "entry")]
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen]
    pub fn mount_web_desktop_host(
        dark: bool,
        split_view: bool,
        workspace_id: Option<String>,
        doc_id: Option<String>,
        store: Option<WebDesktopStore>,
        now_ms: f64,
        host: Option<WebDesktopHost>,
        transport: Option<WebHttpTransport>,
        public_url: Option<String>,
        origin: &str,
        leave_public_view: Option<js_sys::Function>,
        watch_online: Option<js_sys::Function>,
        cookie_transport: Option<WebHttpTransport>,
        browser_cloud: Option<BrowserCloud>,
        onboarding_zip: Option<Vec<u8>>,
    ) -> Result<(), JsError> {
        mount_web_desktop_inner(
            dark,
            split_view,
            workspace_id,
            doc_id,
            store,
            now_ms,
            host,
            transport,
            public_url,
            origin,
            leave_public_view,
            watch_online,
            cookie_transport,
            browser_cloud,
            onboarding_zip,
            None,
        )
    }

    /// Mount the shell of `mount_web_desktop_host` and run `configure` on it after the host
    /// attaches its ports.
    #[allow(clippy::too_many_arguments)]
    pub fn mount_web_desktop(
        dark: bool,
        split_view: bool,
        workspace_id: Option<String>,
        doc_id: Option<String>,
        store: Option<WebDesktopStore>,
        now_ms: f64,
        host: Option<WebDesktopHost>,
        transport: Option<WebHttpTransport>,
        public_url: Option<String>,
        origin: &str,
        leave_public_view: Option<js_sys::Function>,
        watch_online: Option<js_sys::Function>,
        cookie_transport: Option<WebHttpTransport>,
        browser_cloud: Option<BrowserCloud>,
        configure: Option<affine_desktop::ShellConfigure>,
    ) -> Result<(), JsError> {
        mount_web_desktop_inner(
            dark,
            split_view,
            workspace_id,
            doc_id,
            store,
            now_ms,
            host,
            transport,
            public_url,
            origin,
            leave_public_view,
            watch_online,
            cookie_transport,
            browser_cloud,
            None,
            configure,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn mount_web_desktop_inner(
        dark: bool,
        split_view: bool,
        workspace_id: Option<String>,
        doc_id: Option<String>,
        store: Option<WebDesktopStore>,
        now_ms: f64,
        host: Option<WebDesktopHost>,
        transport: Option<WebHttpTransport>,
        public_url: Option<String>,
        origin: &str,
        leave_public_view: Option<js_sys::Function>,
        watch_online: Option<js_sys::Function>,
        cookie_transport: Option<WebHttpTransport>,
        browser_cloud: Option<BrowserCloud>,
        onboarding_zip: Option<Vec<u8>>,
        configure: Option<affine_desktop::ShellConfigure>,
    ) -> Result<(), JsError> {
        let address = public_url.and_then(|url| public_address(&url, origin));
        let public_only = address.is_some();
        let origin = CanonicalOrigin::parse(origin);
        let block_search = host
            .as_ref()
            .filter(|_| !public_only)
            .and_then(crate::search::block_search);
        let link_workspace = workspace_id.clone();
        let replicas = Replicas::default();
        let to_save = replicas.clone();
        mount_web_desktop_with_configure(
            dark,
            split_view,
            workspace_id,
            doc_id,
            if public_only { None } else { store },
            now_ms,
            host,
            if public_only { None } else { onboarding_zip },
            public_only,
            move |now| {
                for replica in to_save.borrow_mut().values_mut() {
                    let _ = replica.flush(now);
                }
            },
            move |shell, cx| {
                if let Some(search) = block_search {
                    shell
                        .state_mut()
                        .quick_search
                        .set_block_search_source(Some(search));
                }
                let mut ports = DesktopCollabPorts::default();
                let mut doc_facts_ports = None;
                let mut mention_members_port = None;
                if let Some(transport) = transport {
                    if let Ok(preview_origin) = origin.as_ref() {
                        let omit_transport = transport.clone();
                        let preview_origin = preview_origin.clone();
                        let link_preview_ports: LinkPreviewPorts = Rc::new(move || {
                            let http = crate::http_transport::WebHttp {
                                transport: omit_transport.clone(),
                                account: Rc::new(std::cell::RefCell::new(None)),
                                abort_on_drop: true,
                            };
                            Box::new(WebLinkPreviewPort(CompatV027Adapter::new(
                                http,
                                HttpClient::Web {
                                    origin: preview_origin.clone(),
                                },
                                js_sys::Date::now() as i64,
                            ))) as Box<dyn LinkPreviewPort>
                        });
                        ports.link_preview_ports = Some(link_preview_ports);
                    }
                    let reader =
                        CompatV027PublicReader::new(transport, ApiClientKind::Web, now_ms as i64);
                    ports.public_reader = Some(Box::new(WebPublicReader(reader)));
                }
                if !public_only
                    && let (Some(browser), Some(http), Ok(origin)) =
                        (browser_cloud, cookie_transport, origin)
                {
                    let notices = SessionNotices::default();
                    let services =
                        || CookiePorts::new(http.clone(), origin.clone(), notices.clone());
                    let opaque_events = OpaqueEventHub::new(is_reserved_event);
                    let opening = crate::open_flight::OpenFlight::default();
                    // The host clock and copy use the same wake source for in-flight reads.
                    let wake = SyncWake::default();
                    let waker = affine_client::space_sync::tick_waker(wake.clone());
                    let web_host = || WebHost {
                        browser: browser.clone(),
                        origin: origin.to_string(),
                        replicas: replicas.clone(),
                        opening: opening.clone(),
                        notices: notices.clone(),
                        copy: CopyHost {
                            sink: browser.local_copy(),
                            browser: browser.clone(),
                            ports: services(),
                            replicas: replicas.clone(),
                            waker: waker.clone(),
                        },
                        sign_out_copies: Vec::new(),
                        opaque_events: opaque_events.clone(),
                        blob_sync: None,
                    };
                    let host = web_host();
                    // The clock ticks the replicas through a host of its own, and the frames
                    // that the connections receive wake it. It also syncs their blobs.
                    let blob_ports = (http.clone(), origin.clone(), notices.clone());
                    let pump = WebHost {
                        blob_sync: Some((
                            Rc::new(move || {
                                let (http, origin, notices) = blob_ports.clone();
                                Box::new(CookiePorts::new(http, origin, notices).abortable_blobs())
                                    as Box<dyn BlobPort>
                            }),
                            wake.clone(),
                        )),
                        ..web_host()
                    };
                    let wake_on_frames = {
                        let wake = wake.clone();
                        Closure::<dyn FnMut()>::new(move || wake.wake())
                    };
                    let wake_on_frames: js_sys::Function =
                        wasm_bindgen::JsCast::unchecked_into(wake_on_frames.into_js_value());
                    browser.set_wake(&wake_on_frames);
                    let vault = CookieVault {
                        vault: browser.vault(),
                        origin: origin.clone(),
                        revision: None,
                        signed_out: Default::default(),
                    };
                    if let Ok(cloud) = DesktopCloud::for_release(
                        PlatformKind::Web,
                        DesktopReleaseChannel::build(),
                        Some(origin.clone()),
                        Box::new(services()),
                        Box::new(vault),
                        Box::new(host),
                    )
                    .map(|cloud| {
                        cloud
                            .with_billing(Box::new(services()))
                            .with_license(Box::new(services()))
                            .with_admin(Box::new(services()), Box::new(services()))
                            .with_last_workspace(
                                Rc::new(WebLastWorkspace(browser.clone())),
                                link_workspace,
                            )
                    }) {
                        ports.members = Some(Box::new(services()));
                        mention_members_port = Some(Box::new(services()));
                        ports.publication = Some(Box::new(services()));
                        doc_facts_ports = Some(DocFactsPorts {
                            members: Some(Box::new(services())),
                            publication: Some(Box::new(services())),
                        });
                        ports.history = Some(Box::new(services()));
                        ports.comments = Some(Box::new(services()));
                        ports.notifications = Some(Box::new(services()));
                        let blob_ports = (http.clone(), origin.clone(), notices.clone());
                        ports.blob_management = Some(Rc::new(move || {
                            let (http, origin, notices) = blob_ports.clone();
                            Box::new(CookiePorts::new(http, origin, notices))
                                as Box<dyn BlobManagementPort>
                        }));
                        let catalog_ports = (http.clone(), origin.clone(), notices.clone());
                        ports.catalog_ports = Some(Rc::new(move || {
                            let (http, origin, notices) = catalog_ports.clone();
                            Box::new(CookiePorts::new(http, origin, notices))
                                as Box<dyn CatalogPort>
                        }));
                        ports.workspace_name_store = Some(Box::new(WebWorkspaceNameStore {
                            browser: browser.clone(),
                            origin: origin.to_string(),
                        }));
                        ports.workspace_profile_store = Some(Rc::new(WebWorkspaceProfileStore {
                            browser: browser.clone(),
                            origin: origin.to_string(),
                            replicas: replicas.clone(),
                        }));
                        let avatar_ports = (http.clone(), origin.clone(), notices.clone());
                        ports.workspace_blob_ports = Some(Rc::new(move || {
                            let (http, origin, notices) = avatar_ports.clone();
                            Box::new(CookiePorts::new(http, origin, notices)) as Box<dyn BlobPort>
                        }));
                        let stream = (http.clone(), origin.clone(), notices.clone());
                        let stream_ports: StreamPorts = Rc::new(move || {
                            let (http, origin, notices) = stream.clone();
                            Box::new(CookiePorts::new(http, origin, notices))
                                as Box<dyn ByteStreamPort>
                        });
                        let account_avatar_ports = stream_ports.clone();
                        shell.set_account_avatar_reader(
                            move |scope, url| {
                                let mut port = account_avatar_ports();
                                Box::pin(async move {
                                    read_account_avatar(port.as_mut(), &scope, &url).await
                                })
                            },
                            cx,
                        );
                        ports.stream_ports = Some(stream_ports);
                        ports.opaque_events = Some(opaque_events);
                        ports.local_copy_host = Some(Box::new(CopyHost {
                            sink: browser.local_copy(),
                            browser: browser.clone(),
                            ports: services(),
                            replicas,
                            waker,
                        }));
                        shell.attach_cloud(cloud, cx);
                        shell.start_cloud_replica_clock(
                            Box::new(pump),
                            wake,
                            || js_sys::Date::now() as i64,
                            cx,
                        );

                        let weak = cx.weak_entity();
                        let app = cx.to_async();
                        let accepts = {
                            let weak = weak.clone();
                            let app = app.clone();
                            Closure::<dyn FnMut(JsValue) -> bool>::new(move |hint| {
                                let Some(state) = string_field(&hint, "state") else {
                                    return false;
                                };
                                app.update(|app| {
                                    weak.update(app, |shell, _| shell.accepts_web_oauth(&state))
                                        .unwrap_or(false)
                                })
                            })
                        };
                        let callback =
                            Closure::<dyn FnMut(JsValue) -> js_sys::Promise>::new(move |payload| {
                                let task = string_field(&payload, "code")
                                    .zip(string_field(&payload, "state"))
                                    .and_then(|(code, state)| {
                                        app.update(|app| {
                                            weak.update(app, |shell, cx| {
                                                shell.apply_auth_callback(
                                                    DesktopAuthCallback::OAuth { code, state },
                                                    cx,
                                                )
                                            })
                                            .ok()
                                            .flatten()
                                        })
                                    });
                                wasm_bindgen_futures::future_to_promise(async move {
                                    match task {
                                        Some(task) => {
                                            if task.await {
                                                return Ok(JsValue::UNDEFINED);
                                            }
                                        }
                                        None => {}
                                    }
                                    Err(JsError::new("Authorization callback failed").into())
                                })
                            });
                        use wasm_bindgen::JsCast as _;
                        let _ = browser.listen_auth(
                            accepts.into_js_value().unchecked_ref(),
                            callback.into_js_value().unchecked_ref(),
                        );
                    }
                }
                shell.attach_collab_ports(ports, cx);
                if let Some(port) = mention_members_port {
                    shell.attach_mention_members_port(port);
                }
                if let Some(ports) = doc_facts_ports {
                    shell.attach_doc_facts_ports(ports, cx);
                }
                if let Some(watch_online) = watch_online {
                    let shell = cx.weak_entity();
                    let app = cx.to_async();
                    let callback = Closure::<dyn FnMut()>::new(move || {
                        app.update(|app| {
                            let _ = shell.update(app, |shell, cx| {
                                if public_only {
                                    shell.public_reader_online(cx);
                                } else {
                                    shell.web_cloud_online(cx);
                                }
                            });
                        });
                    });
                    let _ = watch_online.call1(&JsValue::UNDEFINED, &callback.into_js_value());
                }
                if let Some(address) = address {
                    if let Some(leave) = leave_public_view {
                        shell.set_public_back_handler(move || {
                            let _ = leave.call0(&JsValue::UNDEFINED);
                        });
                    }
                    shell.open_public_doc(address, cx);
                }
                if let Some(configure) = configure {
                    shell.configure(configure);
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use affine_client::WorkspaceSyncStatus;

    use super::{
        cookie_user_id, is_web_desktop_public_url, replica_sync_progress, resumes_replica,
    };

    #[test]
    fn indexed_db_writes_keep_sync_pending_until_commit_or_failure() {
        use affine_client::WorkspaceSyncProgress::{Connecting, Failed, Offline, Synced, Syncing};

        let syncing = Syncing {
            settled: 2,
            total: 3,
        };
        let writing = Syncing {
            settled: 0,
            total: 1,
        };
        let mut previous = Some(Synced);
        let mut changes = 0;
        for (peer, pending, failed, expected, total_changes) in [
            (Synced, true, false, writing, 1),
            (Synced, false, false, Synced, 2),
            (
                Syncing {
                    settled: 0,
                    total: 3,
                },
                true,
                false,
                Syncing {
                    settled: 0,
                    total: 3,
                },
                3,
            ),
            (syncing, true, false, syncing, 4),
            (Synced, true, false, syncing, 4),
            (Synced, false, false, Synced, 5),
            (Synced, false, false, Synced, 5),
            (Synced, true, true, Failed, 6),
            (Synced, true, true, Failed, 6),
            (Offline, true, true, Offline, 7),
            (Connecting, true, false, Connecting, 8),
            (Synced, false, false, Synced, 9),
        ] {
            let next = replica_sync_progress(previous, Some(peer), pending, failed);
            assert_eq!(next, Some(expected));
            changes += usize::from(next != previous);
            assert_eq!(changes, total_changes, "{peer:?}, pending: {pending}");
            previous = next;
        }
    }

    #[test]
    fn first_sync_progress_waits_for_a_pending_idb_transaction() {
        use affine_client::WorkspaceSyncProgress::{Synced, Syncing};

        assert_eq!(
            replica_sync_progress(None, Some(Synced), true, false),
            Some(Syncing {
                settled: 0,
                total: 1
            })
        );
    }

    #[test]
    fn only_a_non_empty_cookie_names_an_account() {
        for (cookie, user) in [(None, None), (Some(""), None), (Some("lin"), Some("lin"))] {
            assert_eq!(
                cookie_user_id(cookie.map(str::to_owned)).as_deref(),
                user,
                "{cookie:?}"
            );
        }
    }

    #[test]
    fn web_network_metering_honors_safari_undefined_connection_and_pauses_on_save_data_or_2g() {
        use affine_client::space_sync::{BlobPrefetchPolicy, NetworkMetering};

        let policy = BlobPrefetchPolicy::web_desktop();
        for (case, online, has_conn, save_data, eff, expected_metering, expected_allow) in [
            (
                "safari-no-connection-api",
                Some(true),
                false,
                false,
                None,
                NetworkMetering::Unknown,
                true,
            ),
            (
                "offline",
                Some(false),
                false,
                false,
                None,
                NetworkMetering::Metered,
                false,
            ),
            (
                "save-data",
                Some(true),
                true,
                true,
                Some("4g"),
                NetworkMetering::Metered,
                false,
            ),
            (
                "slow-2g",
                Some(true),
                true,
                false,
                Some("slow-2g"),
                NetworkMetering::Metered,
                false,
            ),
            (
                "2g",
                Some(true),
                true,
                false,
                Some("2g"),
                NetworkMetering::Metered,
                false,
            ),
            (
                "4g-allowed",
                Some(true),
                true,
                false,
                Some("4g"),
                NetworkMetering::Unmetered,
                true,
            ),
        ] {
            let metering = super::evaluate_web_network_metering(online, has_conn, save_data, eff);
            assert_eq!(metering, expected_metering, "{case}");
            assert_eq!(
                policy.allows_prefetch(metering, true),
                expected_allow,
                "{case}"
            );
        }
    }

    #[test]
    fn web_storage_quota_guard_enforces_free_headroom_ratio_and_fail_open() {
        const MIB: u64 = 1024 * 1024;
        for (case, usage, quota, expected) in [
            ("unavailable-fail-open", 0, 0, true),
            ("plenty-of-room", 100 * MIB, 2048 * MIB, true),
            ("under-256mib-free", 800 * MIB, 1000 * MIB, false),
            ("at-85-percent", 8500 * MIB, 10000 * MIB, false),
            (
                "below-85-percent-and-256mib-free",
                8400 * MIB,
                10000 * MIB,
                true,
            ),
        ] {
            assert_eq!(
                super::evaluate_web_storage_quota(usage, quota),
                expected,
                "{case}"
            );
        }
    }

    #[test]
    fn a_resume_restarts_stopped_and_refused_replicas_only() {
        for (active, status, resumes) in [
            // The cookie named no account, so the replica stopped.
            (false, WorkspaceSyncStatus::Synced, true),
            // The server refused the connection and the replica waits for a credential.
            (true, WorkspaceSyncStatus::AuthRequired, true),
            (true, WorkspaceSyncStatus::Synced, false),
            (true, WorkspaceSyncStatus::PermissionRevoked, false),
        ] {
            assert_eq!(
                resumes_replica(active, &status),
                resumes,
                "{active} {status:?}"
            );
        }
    }

    #[test]
    fn matches_only_same_origin_share_urls() {
        let origin = "https://example.com";
        for (url, expected) in [
            ("https://example.com/workspace/team/doc", true),
            (
                "https://example.com/workspace/team/doc/?mode=page#block",
                true,
            ),
            ("https://example.com/workspace/team/a%2Fb", true),
            ("https://example.com/workspace/team/", false),
            ("https://example.com/workspace/team/doc/extra", false),
            ("https://example.com/workspace/team/%XX", false),
            ("https://example.com/desktop/?workspace=team&doc=doc", false),
            ("https://example.com/sign-in", false),
            ("https://other.example/workspace/team/doc", false),
        ] {
            assert_eq!(is_web_desktop_public_url(url, origin), expected, "{url}");
        }
    }

    #[test]
    fn lazy_read_retains_unopened_doc_refreshes_when_recovery_allowed() {
        use super::{should_refresh_lazy_doc, should_retain_lazy_read};

        // Non-foreground, unmanaged, unopened doc in `refresh` must be retained while
        // `recovery_allowed` is true so `poll` does not cancel and restart `io.load_doc` forever.
        assert!(should_refresh_lazy_doc(false, false, true, true));
        assert!(should_retain_lazy_read(
            false, false, true, true, true, false
        ));
        // When recovery is paused, both start and retain return false consistently.
        assert!(!should_refresh_lazy_doc(false, false, false, true));
        assert!(!should_retain_lazy_read(
            false, false, false, true, true, false
        ));
        // When not in `refresh` or `pending`, non-foreground unopened read is dropped.
        assert!(!should_retain_lazy_read(
            false, false, true, true, false, false
        ));
    }

    #[test]
    fn reconcile_invalidates_matching_writes_when_delete_markers_appear() {
        use super::reconcile_row_unchanged;

        // Matching writes with no delete markers stay intact.
        assert!(reconcile_row_unchanged(false, true, false, false));
        // Matching writes with a concurrent delete marker must trigger invalidation.
        assert!(!reconcile_row_unchanged(false, true, true, false));
        // Tombstone invalidates matching writes, while an unacknowledged local delete
        // (`tombstone == true && deletes_match == true`) stays intact until acknowledged.
        assert!(!reconcile_row_unchanged(true, true, false, false));
        assert!(reconcile_row_unchanged(true, false, true, true));
        // Matching delete markers stay intact without tombstone as well.
        assert!(reconcile_row_unchanged(false, false, true, true));
    }
}
