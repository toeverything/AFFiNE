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
pub use affine_desktop::*;

#[cfg(target_arch = "wasm32")]
mod mount {
    use affine_client::remote::{
        PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocHead, PublicDocReader,
        RemoteFuture,
    };
    use affine_compat_v027::{CompatV027PublicReader, api_client::ApiClientKind};
    use affine_desktop::{
        cloud::DesktopCollabPorts,
        wasm_entry::{WebDesktopHost, WebDesktopStore, mount_web_desktop_with_configure},
    };
    use wasm_bindgen::prelude::*;

    use crate::{http_transport::WebHttpTransport, public_address};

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
    ) -> Result<(), JsError> {
        let address = public_url.and_then(|url| public_address(&url, origin));
        let public_only = address.is_some();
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
                if let Some(transport) = transport {
                    let reader =
                        CompatV027PublicReader::new(transport, ApiClientKind::Web, now_ms as i64);
                    shell.attach_collab_ports(
                        DesktopCollabPorts {
                            public_reader: Some(Box::new(WebPublicReader(reader))),
                            ..Default::default()
                        },
                        cx,
                    );
                }
                if let Some(address) = address {
                    if let Some(leave) = leave_public_view {
                        shell.set_public_back_handler(move || {
                            let _ = leave.call0(&JsValue::UNDEFINED);
                        });
                    }
                    if let Some(watch_online) = watch_online {
                        let shell = cx.weak_entity();
                        let app = cx.to_async();
                        let callback = Closure::<dyn FnMut()>::new(move || {
                            app.update(|app| {
                                let _ =
                                    shell.update(app, |shell, cx| shell.public_reader_online(cx));
                            });
                        });
                        let _ = watch_online.call1(&JsValue::UNDEFINED, &callback.into_js_value());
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
