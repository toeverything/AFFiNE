//! Static `shell-gallery` shot definitions and shared deterministic state setups.

use std::borrow::Cow;

use affine_client::{
    BlobUploadState, DirectKind, Origin, WorkspaceSyncStatus,
    search::{BlockSearchHit, SnippetPart},
};
use affine_mobile::{
    ExperimentalFlag, MobileAppState, MobileDocBlock,
    MobileLocale::{self, Ar, En},
    MobileSheet, MobileTab, SettingsGroupId,
};
use ui_tokens::ThemeMode::{self, Dark, Light};

use crate::cloud_fixtures::{
    seed_signed_in_alice, setup_account_sheet, setup_confirm_sign_out, setup_enable_cloud,
    setup_multi_server_selector, setup_reauth_collaborators, setup_sign_in_code,
    setup_sign_in_email,
};

pub(super) const PHONE: (u32, u32) = (390, 844);
pub(super) const TABLET: (u32, u32) = (1024, 768);

/// One deterministic gallery shot specification.
#[derive(Clone)]
pub(super) struct ShotSpec {
    pub(super) filename: Cow<'static, str>,
    pub(super) size: (u32, u32),
    pub(super) locale: MobileLocale,
    pub(super) theme: ThemeMode,
    pub(super) font_scale: f32,
    pub(super) setup: fn(&mut MobileAppState),
}

pub(super) fn shot_spec(
    filename: impl Into<Cow<'static, str>>,
    size: (u32, u32),
    locale: MobileLocale,
    theme: ThemeMode,
    font_scale: f32,
    setup: fn(&mut MobileAppState),
) -> ShotSpec {
    ShotSpec {
        filename: filename.into(),
        size,
        locale,
        theme,
        font_scale,
        setup,
    }
}

enum ShellEntry {
    Pair(&'static str, (u32, u32), fn(&mut MobileAppState)),
    One(&'static str, (u32, u32), ThemeMode, fn(&mut MobileAppState)),
}

pub(super) fn shell_shots() -> Vec<ShotSpec> {
    use ShellEntry::{One, Pair};
    let entries: &[ShellEntry] = &[
        Pair("mobile-phone-workspace-selector", PHONE, open_workspace),
        One(
            "mobile-phone-doc-before-light.png",
            PHONE,
            Light,
            open_doc_arch,
        ),
        One(
            "mobile-phone-doc-after-light.png",
            PHONE,
            Light,
            open_doc_sync,
        ),
        Pair(
            "mobile-phone-media-blocks",
            PHONE,
            attach_sample_media_blocks,
        ),
        Pair("mobile-phone-experimental", PHONE, open_experimental_sheet),
        Pair("mobile-phone-doc-info", PHONE, open_doc_info_sheet),
        Pair("mobile-phone-journal-strip", PHONE, open_journal_strip),
        Pair("mobile-phone-all-docs", PHONE, open_all_docs),
        One(
            "mobile-phone-doc-actions-light.png",
            PHONE,
            Light,
            open_doc_actions,
        ),
        Pair("mobile-tablet-workspace-selector", TABLET, open_workspace),
        Pair(
            "mobile-tablet-media-sync",
            TABLET,
            attach_sample_media_blocks,
        ),
        Pair("cloud-sign-in-email", PHONE, setup_sign_in_email),
        Pair("cloud-sign-in-code", PHONE, setup_sign_in_code),
        Pair(
            "cloud-multi-server-workspace-selector",
            PHONE,
            setup_multi_server_selector,
        ),
        Pair("cloud-account-settings", PHONE, setup_account_sheet),
        Pair("cloud-confirm-sign-out", PHONE, setup_confirm_sign_out),
        Pair("cloud-enable-cloud", PHONE, setup_enable_cloud),
        Pair(
            "cloud-reauth-collaborators",
            PHONE,
            setup_reauth_collaborators,
        ),
        One(
            "mobile-phone-doc-before-dark.png",
            PHONE,
            Dark,
            open_doc_arch,
        ),
        Pair("mobile-phone-journal-month", PHONE, open_journal_month),
        Pair("m2b-home", PHONE, open_workspace),
        Pair("m2b-page", PHONE, open_doc_arch),
        Pair("m2b-doc-info", PHONE, open_doc_info_sheet),
        Pair("m2b-all-docs", PHONE, open_all_docs),
        Pair("m2b-journals", PHONE, open_journal_month),
        Pair("m2b-home-cloud", PHONE, open_cloud_workspace_selector),
        Pair("mobile-phone-search-blocks", PHONE, open_search_blocks),
        One(
            "mobile-phone-search-blocks-rtl-light.png",
            PHONE,
            Light,
            open_search_rtl,
        ),
    ];
    let mut out = Vec::with_capacity(51);
    for entry in entries {
        match *entry {
            Pair(stem, size, setup) => {
                out.push(shot_spec(
                    format!("{stem}-light.png"),
                    size,
                    En,
                    Light,
                    1.0,
                    setup,
                ));
                out.push(shot_spec(
                    format!("{stem}-dark.png"),
                    size,
                    En,
                    Dark,
                    1.0,
                    setup,
                ));
            }
            One(name, size, theme, setup) => {
                out.push(shot_spec(name, size, En, theme, 1.0, setup));
            }
        }
    }
    out
}

fn attach_sample_media_blocks(state: &mut MobileAppState) {
    state.set_sync_status(WorkspaceSyncStatus::Syncing { pending_updates: 2 });
    state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    if let Some(doc) = state.active_workspace_mut().doc_mut("doc-arch") {
        doc.blocks.push(MobileDocBlock::Image {
            id: "media-img-1".into(),
            blob_key: "sha256-sample-diagram".into(),
            caption: "Architecture overview diagram".into(),
            width: 1280,
            height: 720,
            byte_size: 248_320,
            mime_type: "image/png".into(),
            upload_state: BlobUploadState::Uploaded,
        });
        doc.blocks.push(MobileDocBlock::Attachment {
            id: "media-att-1".into(),
            blob_key: "sha256-sample-spec".into(),
            name: "offline-sync-protocol-v1.pdf".into(),
            mime_type: "application/pdf".into(),
            byte_size: 1_420_000,
            upload_state: BlobUploadState::Queued,
        });
    }
}

/// `Search` for `mobile`: the title hits and the block hits that a host source answered.
fn open_search_blocks(state: &mut MobileAppState) {
    state.switch_tab(MobileTab::Search, 0.0);
    state.search_query = "mobile".into();
    let hit = |doc: &str, block: &str, parts: &[(&str, bool)]| BlockSearchHit {
        doc_id: doc.into(),
        block_id: block.into(),
        snippet: parts
            .iter()
            .map(|(text, matched)| SnippetPart {
                text: (*text).into(),
                matched: *matched,
            })
            .collect(),
    };
    let hits = vec![
        hit(
            "doc-arch",
            "b-arch-1",
            &[
                ("Pure Rust ", false),
                ("mobile", true),
                (" shell with logical RTL", false),
            ],
        ),
        hit(
            "doc-sync",
            "b-sync-1",
            &[
                ("SpaceSync engine for zero-loss ", false),
                ("mobile", true),
                (" upgrades.", false),
            ],
        ),
    ];
    let workspace = state.active_workspace().scope.workspace_id.clone();
    state
        .block_search
        .apply_answer(workspace, "mobile".into(), hits);
}

fn open_search_rtl(s: &mut MobileAppState) {
    s.settings.locale = Ar;
    open_search_blocks(s);
}

fn open_doc_arch(s: &mut MobileAppState) {
    s.open_document("doc-arch", 0.0);
}

fn open_doc_sync(s: &mut MobileAppState) {
    s.open_document("doc-arch", 0.0);
    s.open_document("doc-sync", 10.0);
}

fn open_doc_actions(s: &mut MobileAppState) {
    s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    s.open_sheet(MobileSheet::DocActions, 0.0);
    s.settle_animations(500.0);
}

fn open_workspace(s: &mut MobileAppState) {
    s.open_sheet(MobileSheet::WorkspaceSelector, 0.0);
    s.settle_animations(500.0);
}

fn open_cloud_workspace_selector(s: &mut MobileAppState) {
    seed_signed_in_alice(s);
    if let Some(index) = s
        .workspace_store
        .iter()
        .position(|ws| ws.summary.id == "ws-cloud-team")
    {
        s.select_workspace(index, 0.0);
    }
    open_workspace(s);
}

fn open_experimental_sheet(s: &mut MobileAppState) {
    s.open_settings();
    s.activate_setting(SettingsGroupId::Experimental, 0.0);
    s.toggle_experimental_flag(ExperimentalFlag::MobileEdgelessEditing);
    s.settle_animations(500.0);
}

fn open_doc_info_sheet(s: &mut MobileAppState) {
    s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    let ws = s.active_workspace_mut();
    ws.doc_created_ms
        .insert("doc-arch".into(), 1_763_712_000_000);
    if let Some(doc) = ws.doc_mut("doc-arch") {
        doc.updated_at_ms = 1_764_317_400_000;
    }
    s.open_sheet(MobileSheet::DocInfo, 0.0);
    s.settle_animations(500.0);
}

fn open_journal_strip(s: &mut MobileAppState) {
    s.open_doc("doc-journal", Origin::Journal);
}

fn open_journal_month(s: &mut MobileAppState) {
    s.switch_tab(MobileTab::Journals, 0.0);
    open_journal_strip(s);
    affine_mobile::perform_a11y_action(
        s,
        "mobile.page.journal_strip.calendar_btn",
        affine_mobile::MobileA11yAction::Activate,
        0.0,
    );
}

pub(super) fn open_all_docs(s: &mut MobileAppState) {
    s.switch_tab(MobileTab::Explorer, 0.0);
}
