//! Web Desktop composition root.

#![forbid(unsafe_code)]

use affine_client::remote::PublicDocAddress;

fn public_address(url: &str, origin: &str) -> Option<PublicDocAddress> {
    PublicDocAddress::from_share_url(url).filter(|address| address.origin.as_str() == origin)
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn is_web_desktop_public_url(url: &str, origin: &str) -> bool {
    public_address(url, origin).is_some()
}

#[cfg(target_arch = "wasm32")]
mod http_transport;

#[cfg(target_arch = "wasm32")]
mod copy;
#[cfg(any(target_arch = "wasm32", test))]
mod copy_subscriptions;
#[cfg(target_arch = "wasm32")]
mod peer;
#[cfg(target_arch = "wasm32")]
mod ports;
#[cfg(target_arch = "wasm32")]
mod socket;
#[cfg(target_arch = "wasm32")]
mod vault;
#[cfg(target_arch = "wasm32")]
mod workspace;

#[cfg(target_arch = "wasm32")]
pub use affine_desktop::*;

#[cfg(target_arch = "wasm32")]
mod mount {
    use affine_client::{
        host::PlatformKind,
        remote::{
            PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocHead, PublicDocReader,
            RemoteFuture,
        },
    };
    use affine_compat_v027::{CompatV027PublicReader, api_client::ApiClientKind};
    use affine_desktop::{
        cloud::{
            CanonicalOrigin, DesktopAuthCallback, DesktopCloud, DesktopCollabPorts,
            DesktopReleaseChannel,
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
        workspace::{Replicas, WebHost},
    };

    struct WebPublicReader(CompatV027PublicReader<WebHttpTransport>);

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
    ) -> Result<(), JsError> {
        let address = public_url.and_then(|url| public_address(&url, origin));
        let public_only = address.is_some();
        let origin = CanonicalOrigin::parse(origin);
        mount_web_desktop_with_configure(
            dark,
            split_view,
            workspace_id,
            doc_id,
            if public_only { None } else { store },
            now_ms,
            host,
            public_only,
            move |shell, cx| {
                let mut ports = DesktopCollabPorts::default();
                if let Some(transport) = transport {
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
                    let replicas = Replicas::default();
                    let host = WebHost {
                        browser: browser.clone(),
                        origin: origin.to_string(),
                        replicas: replicas.clone(),
                        notices: notices.clone(),
                        copy: CopyHost {
                            sink: browser.local_copy(),
                            browser: browser.clone(),
                            ports: services(),
                            replicas: replicas.clone(),
                        },
                        sign_out_copies: Vec::new(),
                    };
                    let vault = CookieVault {
                        vault: browser.vault(),
                        origin: origin.clone(),
                        revision: None,
                    };
                    if let Ok(cloud) = DesktopCloud::for_release(
                        PlatformKind::Web,
                        DesktopReleaseChannel::build(),
                        Some(origin.clone()),
                        Box::new(services()),
                        Box::new(vault),
                        Box::new(host),
                    ) {
                        ports.members = Some(Box::new(services()));
                        ports.publication = Some(Box::new(services()));
                        ports.history = Some(Box::new(services()));
                        ports.local_copy_host = Some(Box::new(CopyHost {
                            sink: browser.local_copy(),
                            browser: browser.clone(),
                            ports: services(),
                            replicas,
                        }));
                        shell.attach_cloud(cloud, cx);
                        shell.start_web_cloud_clock(|| js_sys::Date::now() as i64, cx);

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
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::is_web_desktop_public_url;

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
}
