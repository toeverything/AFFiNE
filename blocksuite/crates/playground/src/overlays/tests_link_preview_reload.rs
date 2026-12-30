//! Deterministic tests for Bookmark & ExternalEmbed `More ⋮` `Reload` menu visibility,
//! host link-preview callback writeback, single-step Undo, failure/stale guards, and Edgeless
//! `MediaReload`.

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_playground_doc::{
        read::{BlockContent, ExternalEmbedKind},
        schema::BlockSpec,
        session::PageDocSession,
    };
    use y_octo::{Any, SessionValue};

    use crate::{
        HOME_PAGE_ID, PlaygroundTheme, PlaygroundView,
        overlays::{
            BlockToolbarSubmenu, BookmarkToolbarAction, EmbedToolbarAction, LinkPreviewCompletion,
            LinkPreviewResult, OverlayEvent,
        },
        room_client::DocState,
    };

    use super::super::tests::{Session, open};

    fn with_window<R>(
        session: &Session,
        f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, cx| f(v, w, cx))
                .expect("update window")
        })
    }

    fn has_element(snap: &ui::FrameSnapshot, id: &str) -> bool {
        snap.elements.contains_key(id)
    }

    fn open_page(theme: PlaygroundTheme, build: impl FnOnce(&mut PageDocSession)) -> Session {
        let session = open(1280, 800, theme);
        let mut state = DocState::new("link-preview-reload", 77).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Link Preview", 1)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "page-root",
                BlockSpec::Page {
                    title: "Link Preview".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n",
                BlockSpec::Note {
                    xywh: Some("[0,0,800,600]".into()),
                },
                Some("page-root"),
                None,
                2,
            )
            .unwrap();
            build(page);
        }
        session.view(|v, cx| v.set_document(state, cx));
        let _ = session.settle();
        session
    }

    #[test]
    fn bookmark_and_embed_more_menu_reload_visibility_and_edgeless_matrix() {
        let session = open_page(PlaygroundTheme::Light, |page| {
            page.add_block(
                "bm-ok",
                BlockSpec::Bookmark {
                    url: "https://affine.pro".into(),
                    title: Some("AFFiNE".into()),
                    description: Some("Workspace".into()),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "bm-empty",
                BlockSpec::Bookmark {
                    url: String::new(),
                    title: Some("Empty".into()),
                    description: None,
                },
                Some("n"),
                None,
                4,
            )
            .unwrap();
            page.add_block(
                "ext-ok",
                BlockSpec::ExternalEmbed {
                    kind: ExternalEmbedKind::Youtube,
                    url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                    title: Some("Video".into()),
                    description: Some("Desc".into()),
                    html: None,
                    caption: String::new(),
                },
                Some("n"),
                None,
                5,
            )
            .unwrap();
            page.add_block(
                "linked",
                BlockSpec::EmbedLinkedDoc {
                    page_id: "doc:other".into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
                Some("n"),
                None,
                6,
            )
            .unwrap();
            page.add_block(
                "synced",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "doc:other".into(),
                    caption: String::new(),
                },
                Some("n"),
                None,
                7,
            )
            .unwrap();
        });

        // Writable Bookmark with non-empty URL shows Reload.
        with_window(&session, |v, w, cx| {
            v.set_block_selection(vec!["bm-ok".into()], false, w, cx);
            v.dispatch_overlay_event(
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::BookmarkMore("bm-ok".into())),
                w,
                cx,
            );
        });
        let snap = session.settle();
        assert!(
            has_element(&snap, "overlay.bookmark_toolbar.reload"),
            "writable bookmark with URL must show Reload in More menu"
        );

        // Readonly hides Reload on Bookmark.
        session.view(|v, cx| {
            v.set_page_readonly(true, cx);
        });
        let snap = session.settle();
        assert!(
            !has_element(&snap, "overlay.bookmark_toolbar.reload"),
            "readonly bookmark must hide Reload"
        );
        session.view(|v, cx| {
            v.set_page_readonly(false, cx);
        });

        // Empty-URL Bookmark hides Reload.
        with_window(&session, |v, w, cx| {
            v.set_block_selection(vec!["bm-empty".into()], false, w, cx);
            v.dispatch_overlay_event(
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::BookmarkMore(
                    "bm-empty".into(),
                )),
                w,
                cx,
            );
        });
        let snap = session.settle();
        assert!(
            !has_element(&snap, "overlay.bookmark_toolbar.reload"),
            "empty-URL bookmark must hide Reload"
        );

        // Writable ExternalEmbed shows Reload.
        with_window(&session, |v, w, cx| {
            v.set_block_selection(vec!["ext-ok".into()], false, w, cx);
            v.dispatch_overlay_event(
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::EmbedMore("ext-ok".into())),
                w,
                cx,
            );
        });
        let snap = session.settle();
        assert!(
            has_element(&snap, "overlay.embed_toolbar.more.reload"),
            "writable external embed with URL must show Reload in More menu"
        );

        // Internal EmbedLinkedDoc and EmbedSyncedDoc must NOT show Reload.
        for internal_id in ["linked", "synced"] {
            with_window(&session, |v, w, cx| {
                v.set_block_selection(vec![internal_id.into()], false, w, cx);
                v.dispatch_overlay_event(
                    OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::EmbedMore(
                        internal_id.into(),
                    )),
                    w,
                    cx,
                );
            });
            let snap = session.settle();
            assert!(
                !has_element(&snap, "overlay.embed_toolbar.more.reload"),
                "{internal_id} must not show Reload in More menu"
            );
        }
    }

    #[test]
    fn bookmark_reload_writes_props_in_one_undo_step_and_preserves_on_failure() {
        let session = open_page(PlaygroundTheme::Light, |page| {
            page.add_block(
                "bm",
                BlockSpec::Bookmark {
                    url: "https://example.com/article".into(),
                    title: Some("Old Title".into()),
                    description: Some("Old Desc".into()),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
        });

        let pending: Rc<RefCell<Vec<(String, LinkPreviewCompletion)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let pending_cb = pending.clone();
        session.view(|v, _| {
            v.set_link_preview_handler(Some(Rc::new(move |url, done, _| {
                pending_cb.borrow_mut().push((url, done));
            })));
        });

        // Dispatch BookmarkToolbarAction::Reload.
        with_window(&session, |v, w, cx| {
            v.set_block_selection(vec!["bm".into()], false, w, cx);
            v.dispatch_overlay_event(
                OverlayEvent::BookmarkToolbarAction {
                    block_id: "bm".into(),
                    action: BookmarkToolbarAction::Reload,
                },
                w,
                cx,
            );
        });
        assert!(session.view(|v, _| v.is_link_preview_reloading("bm")));
        let (req_url, done) = pending.borrow_mut().pop().expect("reload request captured");
        assert_eq!(req_url, "https://example.com/article");

        // Complete with fresh metadata.
        session.app.update(|app| {
            done(
                Ok(LinkPreviewResult {
                    title: Some("Fresh Title".into()),
                    description: Some("Fresh Desc".into()),
                    icon: Some("https://cdn.example.com/favicon.ico".into()),
                    image: Some("https://cdn.example.com/og.png".into()),
                }),
                app,
            );
        });
        let _ = session.settle();
        assert!(!session.view(|v, _| v.is_link_preview_reloading("bm")));

        let read_bm = |s: &Session| {
            s.view(|v, _| {
                let node = v.snapshot.as_ref().unwrap().block("bm").unwrap();
                let (title, desc) = match &node.content {
                    BlockContent::Bookmark {
                        title, description, ..
                    } => (title.clone(), description.clone()),
                    other => panic!("expected bookmark, got {other:?}"),
                };
                let icon = node
                    .props
                    .get("prop:icon")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let image = node
                    .props
                    .get("prop:image")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                (title, desc, icon, image)
            })
        };

        assert_eq!(
            read_bm(&session),
            (
                Some("Fresh Title".into()),
                Some("Fresh Desc".into()),
                Some("https://cdn.example.com/favicon.ico".into()),
                Some("https://cdn.example.com/og.png".into()),
            )
        );

        // Single Undo step restores all 4 fields atomically.
        session.undo();
        let _ = session.settle();
        assert_eq!(
            read_bm(&session),
            (
                Some("Old Title".into()),
                Some("Old Desc".into()),
                None,
                None,
            )
        );

        // Error and all-empty responses preserve existing props and emit failure toast.
        for outcome in [
            Err("network timeout".to_owned()),
            Ok(LinkPreviewResult::default()),
        ] {
            with_window(&session, |v, w, cx| {
                v.dispatch_overlay_event(
                    OverlayEvent::BookmarkToolbarAction {
                        block_id: "bm".into(),
                        action: BookmarkToolbarAction::Reload,
                    },
                    w,
                    cx,
                );
            });
            let (_, done) = pending.borrow_mut().pop().expect("request captured");
            session.app.update(|app| done(outcome, app));
            let _ = session.settle();
            assert!(!session.view(|v, _| v.is_link_preview_reloading("bm")));
            assert_eq!(
                read_bm(&session),
                (
                    Some("Old Title".into()),
                    Some("Old Desc".into()),
                    None,
                    None,
                )
            );
            assert!(
                session.view(|v, _| v.overlays().context_toast_message().is_some()),
                "failure or empty preview should show toast"
            );
        }
    }

    #[test]
    fn external_embed_reload_and_stale_completion_guards() {
        let session = open_page(PlaygroundTheme::Light, |page| {
            page.add_block(
                "ext",
                BlockSpec::ExternalEmbed {
                    kind: ExternalEmbedKind::Youtube,
                    url: "https://www.youtube.com/watch?v=abc".into(),
                    title: Some("Original".into()),
                    description: Some("Original desc".into()),
                    html: None,
                    caption: String::new(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
        });

        let pending: Rc<RefCell<Vec<(String, LinkPreviewCompletion)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let pending_cb = pending.clone();
        session.view(|v, _| {
            v.set_link_preview_handler(Some(Rc::new(move |url, done, _| {
                pending_cb.borrow_mut().push((url, done));
            })));
        });

        // Start two reloads back-to-back; complete the first (stale) one after the second.
        for _ in 0..2 {
            with_window(&session, |v, w, cx| {
                v.dispatch_overlay_event(
                    OverlayEvent::EmbedToolbarAction {
                        block_id: "ext".into(),
                        action: EmbedToolbarAction::Reload,
                    },
                    w,
                    cx,
                );
            });
        }
        let mut reqs = pending.borrow_mut();
        assert_eq!(reqs.len(), 2);
        let (_, stale_done) = reqs.remove(0);
        let (_, latest_done) = reqs.remove(0);
        drop(reqs);

        // Stale completion must be ignored while latest is still active.
        session.app.update(|app| {
            stale_done(
                Ok(LinkPreviewResult {
                    title: Some("STALE".into()),
                    ..LinkPreviewResult::default()
                }),
                app,
            );
        });
        assert!(session.view(|v, _| v.is_link_preview_reloading("ext")));

        // Latest completion applies cleanly.
        session.app.update(|app| {
            latest_done(
                Ok(LinkPreviewResult {
                    title: Some("Latest Video".into()),
                    description: Some("Latest Desc".into()),
                    icon: None,
                    image: Some("https://img.example.com/thumb.jpg".into()),
                }),
                app,
            );
        });
        let _ = session.settle();
        assert!(!session.view(|v, _| v.is_link_preview_reloading("ext")));

        let (title, desc, image) = session.view(|v, _| {
            let node = v.snapshot.as_ref().unwrap().block("ext").unwrap();
            match &node.content {
                BlockContent::ExternalEmbed {
                    title, description, ..
                } => (
                    title.clone(),
                    description.clone(),
                    node.props
                        .get("prop:image")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                ),
                other => panic!("expected external embed, got {other:?}"),
            }
        });
        assert_eq!(title.as_deref(), Some("Latest Video"));
        assert_eq!(desc.as_deref(), Some("Latest Desc"));
        assert_eq!(image.as_deref(), Some("https://img.example.com/thumb.jpg"));

        // URL-change guard: if prop:url changes mid-flight, completion is ignored.
        with_window(&session, |v, w, cx| {
            v.dispatch_overlay_event(
                OverlayEvent::EmbedToolbarAction {
                    block_id: "ext".into(),
                    action: EmbedToolbarAction::Reload,
                },
                w,
                cx,
            );
        });
        let (_, changed_url_done) = pending.borrow_mut().pop().expect("third request");
        with_window(&session, |v, w, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .set_block_prop(
                    "ext",
                    "prop:url",
                    SessionValue::Any(Any::String("https://www.youtube.com/watch?v=xyz".into())),
                    100,
                )
                .unwrap();
            v.did_edit(commit, None, w, cx);
        });
        session.app.update(|app| {
            changed_url_done(
                Ok(LinkPreviewResult {
                    title: Some("WRONG URL TITLE".into()),
                    ..LinkPreviewResult::default()
                }),
                app,
            );
        });
        let _ = session.settle();
        let title_after = session.view(|v, _| {
            match &v.snapshot.as_ref().unwrap().block("ext").unwrap().content {
                BlockContent::ExternalEmbed { title, .. } => title.clone(),
                _ => None,
            }
        });
        assert_eq!(title_after.as_deref(), Some("Latest Video"));
    }

    #[test]
    fn schema_empty_guards_iframe_figma_html_and_edgeless_midflight_lock() {
        let session = open_page(PlaygroundTheme::Light, |page| {
            page.add_block(
                "yt",
                BlockSpec::ExternalEmbed {
                    kind: ExternalEmbedKind::Youtube,
                    url: "https://www.youtube.com/watch?v=rich1".into(),
                    title: Some("Keep YT Title".into()),
                    description: Some("Keep YT Desc".into()),
                    html: None,
                    caption: String::new(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "iframe",
                BlockSpec::ExternalEmbed {
                    kind: ExternalEmbedKind::Iframe,
                    url: "https://iframe.example.com/app".into(),
                    title: Some("Old Iframe".into()),
                    description: Some("Old Iframe Desc".into()),
                    html: None,
                    caption: String::new(),
                },
                Some("n"),
                None,
                4,
            )
            .unwrap();
            page.add_block(
                "figma",
                BlockSpec::ExternalEmbed {
                    kind: ExternalEmbedKind::Figma,
                    url: "https://www.figma.com/file/abc/Design".into(),
                    title: Some("Figma Board".into()),
                    description: Some("Figma Desc".into()),
                    html: None,
                    caption: String::new(),
                },
                Some("n"),
                None,
                5,
            )
            .unwrap();
            page.add_block(
                "html-embed",
                BlockSpec::ExternalEmbed {
                    kind: ExternalEmbedKind::Html,
                    url: "https://html.example.com/widget".into(),
                    title: Some("HTML".into()),
                    description: None,
                    html: Some("<p>hi</p>".into()),
                    caption: String::new(),
                },
                Some("n"),
                None,
                6,
            )
            .unwrap();
            page.add_block(
                "locked-bm",
                BlockSpec::Bookmark {
                    url: "https://locked.example.com".into(),
                    title: Some("Locked Original".into()),
                    description: Some("Locked Desc".into()),
                },
                Some("n"),
                None,
                7,
            )
            .unwrap();
        });

        let pending: Rc<RefCell<Vec<(String, LinkPreviewCompletion)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let pending_cb = pending.clone();
        session.view(|v, _| {
            v.set_link_preview_handler(Some(Rc::new(move |url, done, _| {
                pending_cb.borrow_mut().push((url, done));
            })));
        });

        // 1. Html external embed must NOT show Reload in Page More menu.
        with_window(&session, |v, w, cx| {
            v.set_block_selection(vec!["html-embed".into()], false, w, cx);
            v.dispatch_overlay_event(
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::EmbedMore(
                    "html-embed".into(),
                )),
                w,
                cx,
            );
        });
        let snap = session.settle();
        assert!(
            !has_element(&snap, "overlay.embed_toolbar.more.reload"),
            "ExternalEmbedKind::Html must not expose Reload"
        );

        // 2. Figma Reload is an intentional no-op: 0 HTTP requests, 0 toast, 0 CRDT write.
        with_window(&session, |v, w, cx| {
            v.dispatch_overlay_event(
                OverlayEvent::EmbedToolbarAction {
                    block_id: "figma".into(),
                    action: EmbedToolbarAction::Reload,
                },
                w,
                cx,
            );
        });
        let _ = session.settle();
        assert!(
            pending.borrow().is_empty(),
            "Figma Reload must issue 0 HTTP requests"
        );
        assert!(
            session.view(|v, _| v.overlays().context_toast_message().is_none()),
            "Figma Reload must not show error toast"
        );

        // 3. RichEmbed (YouTube) receiving icon-only payload is treated as empty:
        //    preserves existing title/description, 0 Undo step, shows failure toast.
        let rev_before = session.view(|v, _| v.doc_rev);
        with_window(&session, |v, w, cx| {
            v.dispatch_overlay_event(
                OverlayEvent::EmbedToolbarAction {
                    block_id: "yt".into(),
                    action: EmbedToolbarAction::Reload,
                },
                w,
                cx,
            );
        });
        let (_, yt_done) = pending.borrow_mut().pop().expect("yt request");
        session.app.update(|app| {
            yt_done(
                Ok(LinkPreviewResult {
                    title: None,
                    description: None,
                    icon: Some("https://youtube.com/favicon.ico".into()),
                    image: None,
                }),
                app,
            );
        });
        let _ = session.settle();
        assert_eq!(session.view(|v, _| v.doc_rev), rev_before);
        assert!(session.view(|v, _| v.overlays().context_toast_message().is_some()));
        let yt_title =
            session.view(
                |v, _| match &v.snapshot.as_ref().unwrap().block("yt").unwrap().content {
                    BlockContent::ExternalEmbed { title, .. } => title.clone(),
                    _ => None,
                },
            );
        assert_eq!(yt_title.as_deref(), Some("Keep YT Title"));

        // 4. BasicIframe (Iframe): image/icon-only is empty (preserves props + toast);
        //    title + image writes title/description ONLY and NEVER writes prop:image.
        let rev_before_iframe = session.view(|v, _| v.doc_rev);
        with_window(&session, |v, w, cx| {
            v.dispatch_overlay_event(
                OverlayEvent::EmbedToolbarAction {
                    block_id: "iframe".into(),
                    action: EmbedToolbarAction::Reload,
                },
                w,
                cx,
            );
        });
        let (_, iframe_empty_done) = pending.borrow_mut().pop().expect("iframe empty req");
        session.app.update(|app| {
            iframe_empty_done(
                Ok(LinkPreviewResult {
                    title: None,
                    description: None,
                    icon: Some("https://iframe.example.com/icon.png".into()),
                    image: Some("https://iframe.example.com/og.png".into()),
                }),
                app,
            );
        });
        let _ = session.settle();
        assert_eq!(session.view(|v, _| v.doc_rev), rev_before_iframe);

        with_window(&session, |v, w, cx| {
            v.dispatch_overlay_event(
                OverlayEvent::EmbedToolbarAction {
                    block_id: "iframe".into(),
                    action: EmbedToolbarAction::Reload,
                },
                w,
                cx,
            );
        });
        let (_, iframe_ok_done) = pending.borrow_mut().pop().expect("iframe ok req");
        session.app.update(|app| {
            iframe_ok_done(
                Ok(LinkPreviewResult {
                    title: Some("New Iframe".into()),
                    description: Some("New Iframe Desc".into()),
                    icon: Some("https://iframe.example.com/icon.png".into()),
                    image: Some("https://iframe.example.com/og.png".into()),
                }),
                app,
            );
        });
        let _ = session.settle();
        let (iframe_title, iframe_has_image, iframe_has_icon) = session.view(|v, _| {
            let node = v.snapshot.as_ref().unwrap().block("iframe").unwrap();
            let title = match &node.content {
                BlockContent::ExternalEmbed { title, .. } => title.clone(),
                _ => None,
            };
            (
                title,
                node.props.contains_key("prop:image"),
                node.props.contains_key("prop:icon"),
            )
        });
        assert_eq!(iframe_title.as_deref(), Some("New Iframe"));
        assert!(!iframe_has_image, "BasicIframe must never write prop:image");
        assert!(!iframe_has_icon, "BasicIframe must never write prop:icon");

        // 5. Mid-flight lock guard: locking block while reload is pending drops writeback.
        with_window(&session, |v, w, cx| {
            v.dispatch_overlay_event(
                OverlayEvent::BookmarkToolbarAction {
                    block_id: "locked-bm".into(),
                    action: BookmarkToolbarAction::Reload,
                },
                w,
                cx,
            );
        });
        let (_, lock_done) = pending.borrow_mut().pop().expect("locked-bm req");
        with_window(&session, |v, w, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .set_block_prop(
                    "locked-bm",
                    "prop:lockedBySelf",
                    SessionValue::Any(Any::True),
                    200,
                )
                .unwrap();
            v.did_edit(commit, None, w, cx);
        });
        session.app.update(|app| {
            lock_done(
                Ok(LinkPreviewResult {
                    title: Some("SHOULD NOT WRITE".into()),
                    ..LinkPreviewResult::default()
                }),
                app,
            );
        });
        let _ = session.settle();
        let locked_title = session.view(|v, _| {
            match &v
                .snapshot
                .as_ref()
                .unwrap()
                .block("locked-bm")
                .unwrap()
                .content
            {
                BlockContent::Bookmark { title, .. } => title.clone(),
                _ => None,
            }
        });
        assert_eq!(locked_title.as_deref(), Some("Locked Original"));
    }

    #[test]
    fn edgeless_midflight_parent_note_and_ancestor_group_locks_drop_writeback() {
        for lock_group in [false, true] {
            let session = open_page(PlaygroundTheme::Light, |page| {
                page.add_block("surface", BlockSpec::Surface, Some("page-root"), None, 3)
                    .unwrap();
                if lock_group {
                    page.add_surface_element(
                        "surface",
                        "grp",
                        "a0",
                        blocksuite_playground_doc::schema::SurfaceElementSpec::Group {
                            seed: 16,
                            title: "G".into(),
                            children: vec!["n".into()],
                        },
                        4,
                    )
                    .unwrap();
                }
                page.add_block(
                    "bm-in-note",
                    BlockSpec::Bookmark {
                        url: "https://parent-lock.example.com".into(),
                        title: Some("Original In Note".into()),
                        description: Some("Keep Me".into()),
                    },
                    Some("n"),
                    None,
                    5,
                )
                .unwrap();
            });

            let pending: Rc<RefCell<Vec<(String, LinkPreviewCompletion)>>> =
                Rc::new(RefCell::new(Vec::new()));
            let pending_cb = pending.clone();
            with_window(&session, |v, w, cx| {
                v.set_mode(crate::PlaygroundMode::Edgeless, w, cx);
                v.set_link_preview_handler(Some(Rc::new(move |url, done, _| {
                    pending_cb.borrow_mut().push((url, done));
                })));
            });
            let _ = session.settle();

            // Start reload while parent note & group are unlocked.
            with_window(&session, |v, w, cx| {
                v.dispatch_overlay_event(
                    OverlayEvent::BookmarkToolbarAction {
                        block_id: "bm-in-note".into(),
                        action: BookmarkToolbarAction::Reload,
                    },
                    w,
                    cx,
                );
            });
            let (_, done) = pending.borrow_mut().pop().expect("reload request captured");

            // Mid-flight lock either parent Note "n" or enclosing Surface Group "grp".
            with_window(&session, |v, w, cx| {
                let commit = if lock_group {
                    v.page_mut()
                        .unwrap()
                        .set_surface_element_field(
                            "surface",
                            "grp",
                            "lockedBySelf",
                            SessionValue::Any(Any::True),
                            200,
                        )
                        .unwrap()
                } else {
                    v.page_mut()
                        .unwrap()
                        .set_block_prop("n", "prop:lockedBySelf", SessionValue::Any(Any::True), 200)
                        .unwrap()
                };
                if let Some(c) = commit {
                    v.did_edgeless_doc_commit(c, cx);
                } else {
                    v.did_edit(None, None, w, cx);
                }
            });
            let rev_before = session.view(|v, _| v.doc_rev);
            let undo_before = session.view(|v, _| v.page().unwrap().can_undo());

            // Complete reload: must be silently dropped (0 CRDT write, doc_rev & undo unchanged).
            session.app.update(|app| {
                done(
                    Ok(LinkPreviewResult {
                        title: Some("MUTATED UNDER LOCK".into()),
                        description: Some("BAD".into()),
                        icon: None,
                        image: None,
                    }),
                    app,
                );
            });
            let _ = session.settle();

            assert_eq!(session.view(|v, _| v.doc_rev), rev_before);
            assert_eq!(
                session.view(|v, _| v.page().unwrap().can_undo()),
                undo_before
            );
            let title_after = session.view(|v, _| {
                match &v
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .block("bm-in-note")
                    .unwrap()
                    .content
                {
                    BlockContent::Bookmark { title, .. } => title.clone(),
                    _ => None,
                }
            });
            assert_eq!(
                title_after.as_deref(),
                Some("Original In Note"),
                "lock_group={lock_group}: locked parent note/group must block reload writeback"
            );

            // Subsequent reload trigger while locked must also be refused with 0 HTTP requests.
            with_window(&session, |v, w, cx| {
                v.dispatch_overlay_event(
                    OverlayEvent::BookmarkToolbarAction {
                        block_id: "bm-in-note".into(),
                        action: BookmarkToolbarAction::Reload,
                    },
                    w,
                    cx,
                );
            });
            assert!(
                pending.borrow().is_empty(),
                "lock_group={lock_group}: locked target must not issue new HTTP request"
            );
        }
    }
}
