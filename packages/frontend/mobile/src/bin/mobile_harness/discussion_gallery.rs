//! Offscreen evidence of the comments and the notification inbox (part of `mobile-harness
//! collab-gallery`): Home with the unread badge of the bell, the `Notifications` sheet, and the
//! `Comments` sheet with a reply in the field and the confirmation of a delete.

use affine_client::{
    DirectKind, NavTarget, Origin,
    remote::{
        Comment, CommentAuthor, CommentDocMode, CommentDraftTarget, CommentEntry, Notification,
        NotificationDocMode, NotificationKind, NotificationLevel, NotificationTarget, Page, Reply,
        comment_body,
    },
};
use affine_mobile::{
    MobileShellView,
    state::{CommentComposer, DocMode, MobileSheet, MobileTab},
};
use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use anyhow::{Context as _, Result};
use ui::Context;

use super::collab_gallery::{DOC, ViewSetup, WS, cloud_view};

fn page<T>(items: Vec<T>) -> Page<T> {
    Page {
        items,
        start_cursor: Some("start".into()),
        end_cursor: None,
        has_next_page: false,
        total_count: 0,
    }
}

fn notification(
    id: &str,
    kind: NotificationKind,
    title: &str,
    read: bool,
    at: i64,
) -> Notification {
    Notification {
        id: id.into(),
        kind,
        level: NotificationLevel::Default,
        read,
        created_at_ms: at,
        updated_at_ms: at,
        target: NotificationTarget {
            workspace_id: Some(WS.into()),
            workspace_name: Some("Product Cloud".into()),
            doc_id: (!title.is_empty()).then(|| DOC.into()),
            doc_title: (!title.is_empty()).then(|| title.into()),
            doc_mode: Some(NotificationDocMode::Page),
            comment_id: Some("c-1".into()),
            ..NotificationTarget::default()
        },
    }
}

/// Alice signed in with a loaded inbox: `unread` unread notifications among six.
fn inbox(view: &mut MobileShellView, unread: usize) -> Result<()> {
    cloud_view(view);
    let state = &mut view.state;
    state.discussion.inbox.supported = true;
    state.follow_inbox_account();
    let roadmap = "Product Cloud Q4 Roadmap";
    let kinds = [
        (NotificationKind::CommentMention, roadmap),
        (NotificationKind::Comment, roadmap),
        (NotificationKind::Comment, "Passkey vault states"),
        (NotificationKind::InvitationAccepted, ""),
        (NotificationKind::Mention, "Awareness cursors"),
        (NotificationKind::InvitationReviewRequest, ""),
    ];
    let entries: Vec<_> = kinds
        .into_iter()
        .enumerate()
        .map(|(i, (kind, title))| {
            notification(
                &format!("n-{i}"),
                kind,
                title,
                i >= unread,
                1_796_640_000_000 - i as i64 * 3_600_000,
            )
        })
        .collect();
    let inbox = &mut state.discussion.inbox;
    let request = inbox.session.request().context("inbox session")?;
    let query = inbox.session.list_query(20).context("inbox query")?;
    inbox
        .session
        .accept_list_page(&request, &query, &page(entries.clone()));
    inbox.entries = entries;
    inbox.loaded = true;
    Ok(())
}

fn home_badge(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    inbox(view, 3)?;
    view.state.settle_animations(500.0);
    Ok(())
}

fn notifications_sheet(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    inbox(view, 3)?;
    let state = &mut view.state;
    state.open_sheet_from(
        MobileSheet::Notifications,
        Some("mobile.home.notifications_btn"),
        0.0,
    );
    state.settle_animations(500.0);
    Ok(())
}

fn notifications_unavailable(
    view: &mut MobileShellView,
    _: &mut Context<MobileShellView>,
) -> Result<()> {
    cloud_view(view);
    let state = &mut view.state;
    state.discussion.inbox.supported = false;
    state.follow_inbox_account();
    state.open_sheet_from(
        MobileSheet::Notifications,
        Some("mobile.home.notifications_btn"),
        0.0,
    );
    state.settle_animations(500.0);
    Ok(())
}

fn notifications_empty(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    cloud_view(view);
    let state = &mut view.state;
    state.discussion.inbox.supported = true;
    state.follow_inbox_account();
    let inbox = &mut state.discussion.inbox;
    let request = inbox.session.request().context("inbox session")?;
    let query = inbox.session.list_query(20).context("inbox query")?;
    inbox
        .session
        .accept_list_page(&request, &query, &page(Vec::new()));
    inbox.entries.clear();
    inbox.loaded = true;
    state.open_sheet_from(
        MobileSheet::Notifications,
        Some("mobile.home.notifications_btn"),
        0.0,
    );
    state.settle_animations(500.0);
    Ok(())
}

fn entry(id: &str, user: (&str, &str), text: &str, quote: Option<&str>, at: i64) -> CommentEntry {
    CommentEntry {
        id: id.into(),
        author: Some(CommentAuthor {
            id: user.0.into(),
            name: user.1.into(),
            avatar_url: None,
        }),
        content: comment_body(text, quote, CommentDocMode::Page),
        created_at_ms: at,
        updated_at_ms: at,
    }
}

fn comments_sheet(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    cloud_view(view);
    let state = &mut view.state;
    state.discussion.comments_supported = true;
    state.open_document(DOC, 0.0);
    state.open_comments_sheet(DOC, Some("mobile.page.more_btn"), 0.0);
    let lin = ("lin", "Lin Park");
    let alice = ("alice", "Alice");
    let threads = vec![
        Comment {
            entry: entry(
                "c-1",
                lin,
                "Can we ship the passkey vault states before the sync rollout?",
                Some("Multi-server sync rollout"),
                1_796_640_000_000,
            ),
            resolved: false,
            replies: vec![
                Reply {
                    entry: entry(
                        "r-1",
                        alice,
                        "Yes, the vault lands first.",
                        None,
                        1_796_640_600_000,
                    ),
                    comment_id: "c-1".into(),
                },
                Reply {
                    entry: entry(
                        "r-2",
                        alice,
                        "I will update the plan today.",
                        None,
                        1_796_641_200_000,
                    ),
                    comment_id: "c-1".into(),
                },
            ],
        },
        Comment {
            entry: entry(
                "c-2",
                alice,
                "Awareness cursors need the new color tokens.",
                Some("awareness cursors"),
                1_796_630_000_000,
            ),
            resolved: false,
            replies: Vec::new(),
        },
        Comment {
            entry: entry("c-3", lin, "Typo fixed.", None, 1_796_620_000_000),
            resolved: true,
            replies: Vec::new(),
        },
    ];
    let comments = &mut state.discussion.comments;
    let (request, _) = comments.session.request().context("comment session")?;
    let query = comments.session.list_query(20).context("comment query")?;
    let list = page(threads);
    comments.session.accept_list_page(&request, &query, &list);
    comments.rows.merge_page(list.items);
    comments.loaded = true;
    comments.focused = Some("c-1".into());
    state.set_comment_composer(CommentComposer::New(CommentDraftTarget::Reply(
        "c-1".into(),
    )));
    state.discussion.comment_field.set("Sounds good");
    state.discussion.comments.confirm_delete = Some(("r-2".into(), Some("c-1".into())));
    state.settle_animations(500.0);
    Ok(())
}

fn home_navigation_tree(
    view: &mut MobileShellView,
    _: &mut Context<MobileShellView>,
) -> Result<()> {
    let ws = view.state.active_workspace_mut();
    if let Some(doc) = ws.doc_mut("doc-arch") {
        doc.primary_mode = DocMode::Edgeless;
    }
    ws.folder_rows.push(affine_store::workspace_db::FolderRow {
        id: "l-journal-eng".into(),
        parent_id: Some("f-eng".into()),
        data: "doc-journal".into(),
        folder_type: "doc".into(),
        index: "a2".into(),
    });
    ws.folder_revision += 1;
    view.state.switch_tab(MobileTab::Home, 0.0);
    view.state.home_scroll_y = 380.0;
    view.state.settle_animations(500.0);
    Ok(())
}

fn settings_general_top(
    view: &mut MobileShellView,
    _: &mut Context<MobileShellView>,
) -> Result<()> {
    view.state.open_settings();
    view.state.settings_scroll_y = 0.0;
    Ok(())
}

fn settings_about_others(
    view: &mut MobileShellView,
    _: &mut Context<MobileShellView>,
) -> Result<()> {
    view.state.open_settings();
    view.state.settings_scroll_y = 500.0;
    Ok(())
}

fn notifications_sheet_menu(
    view: &mut MobileShellView,
    cx: &mut Context<MobileShellView>,
) -> Result<()> {
    notifications_sheet(view, cx)?;
    view.state.discussion.inbox.menu_open = true;
    Ok(())
}

fn doc_actions_sheet(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    view.state.open_doc(
        "doc-journal",
        affine_client::Origin::Direct(affine_client::DirectKind::Home),
    );
    view.state.open_sheet(MobileSheet::DocActions, 0.0);
    view.state.settle_animations(500.0);
    Ok(())
}

fn search_grouped_results(
    view: &mut MobileShellView,
    _: &mut Context<MobileShellView>,
) -> Result<()> {
    {
        let ws = view.state.active_workspace_mut();
        if let Some(doc) = ws.doc_mut("doc-sync") {
            doc.primary_mode = DocMode::Edgeless;
        }
        ws.tags.push(("design".into(), "Sync Design".into()));
        ws.tag_colors
            .insert("design".into(), "var(--affine-palette-line-green)".into());
        ws.tags.push(("mobile".into(), "Sync Mobile".into()));
        ws.tag_colors
            .insert("mobile".into(), "var(--affine-palette-line-purple)".into());
    }
    for id in ["doc-journal", "doc-sync", "doc-arch"] {
        view.state.open_doc(id, Origin::Direct(DirectKind::Home));
    }
    view.state.switch_tab(MobileTab::Search, 0.0);
    view.state.search_query.clear();
    Ok(())
}

fn journals_tab(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    view.state.switch_tab(MobileTab::Journals, 0.0);
    Ok(())
}

fn explorer_collections_list(
    view: &mut MobileShellView,
    _: &mut Context<MobileShellView>,
) -> Result<()> {
    view.state.switch_tab(MobileTab::Explorer, 0.0);
    view.state.navigate_target(
        NavTarget::Collection(String::new()),
        Origin::Direct(DirectKind::AllDocs),
    );
    let ws_id = view.state.active_workspace_id().to_string();
    view.toggle_favorite_target_action(
        &ws_id,
        &FavoriteRef::new(FavoriteKind::Collection, "col-core"),
        0.0,
    );
    Ok(())
}

fn explorer_tags_list(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    {
        let ws = view.state.active_workspace_mut();
        ws.tags.push(("design".into(), "Design".into()));
        ws.tag_colors
            .insert("design".into(), "var(--affine-palette-line-green)".into());
    }
    view.state.switch_tab(MobileTab::Explorer, 0.0);
    view.state.navigate_target(
        NavTarget::Tag(String::new()),
        Origin::Direct(DirectKind::AllDocs),
    );
    let ws_id = view.state.active_workspace_id().to_string();
    view.toggle_favorite_target_action(&ws_id, &FavoriteRef::new(FavoriteKind::Tag, "rust"), 0.0);
    Ok(())
}

fn explorer_collection_docs(
    view: &mut MobileShellView,
    _: &mut Context<MobileShellView>,
) -> Result<()> {
    {
        let ws = view.state.active_workspace_mut();
        if let Some(doc) = ws.doc_mut("doc-sync") {
            doc.primary_mode = DocMode::Edgeless;
        }
        ws.collections[0].doc_ids.push("doc-sync".into());
        ws.collections[0].doc_ids.push("doc-journal".into());
    }
    view.state.switch_tab(MobileTab::Explorer, 0.0);
    view.state.navigate_target(
        NavTarget::Collection("col-core".into()),
        Origin::Direct(DirectKind::AllDocs),
    );
    Ok(())
}

pub(super) const SHOTS: [(&str, ViewSetup); 15] = [
    ("home-notification-badge", home_badge),
    ("home-navigation-tree", home_navigation_tree),
    ("settings-general-top", settings_general_top),
    ("settings-about-others", settings_about_others),
    ("doc-actions-sheet", doc_actions_sheet),
    ("notifications-sheet", notifications_sheet),
    ("notifications-sheet-menu", notifications_sheet_menu),
    ("notifications-unavailable", notifications_unavailable),
    ("notifications-empty", notifications_empty),
    ("comments-sheet-reply-delete", comments_sheet),
    ("search-grouped-results", search_grouped_results),
    ("journals-tab", journals_tab),
    ("explorer-collections-list", explorer_collections_list),
    ("explorer-tags-list", explorer_tags_list),
    ("explorer-collection-docs", explorer_collection_docs),
];
