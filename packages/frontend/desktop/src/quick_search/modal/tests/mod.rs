mod interaction;
mod scrollbar;
mod visual_evidence;

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
};

use affine_store::{
    directory::DocMode,
    workspace_db::{NavigationEdit, WorkspaceTag},
};
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform,
    HeadlessWindow, Keystroke, MouseButton, PlatformInput, PlatformWindow, ScrollDelta,
    ScrollEvent, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use super::{
    CommandGroup, ItemGroup, QuickCommandId, QuickSearchItem, list_height,
    modal_helpers::{
        command_icon, keybinding_fragment, resolve_tag_dot_color, search_doc_icon, updated_time,
    },
};
use crate::{
    DesktopAppState, DesktopDocStore, DesktopRoute, EDGELESS_ICON_SVG, Locale, QuickSearchState,
    TAG_ICON_SVG, register_desktop_fonts, rgba_to_hsla, workbench::DesktopShellView,
};

#[test]
fn command_list_follows_the_0275_registry_the_settings_and_the_active_document() {
    use crate::{
        ThemePreference,
        doc_store::PageWidth,
        quick_search::{DocCommand, DocExport},
        split_view::DocViewMode,
    };
    use playground::EditorFontStyle;

    let commands = |state: &DesktopAppState| -> Vec<QuickCommandId> {
        state
            .quick_search
            .items_with_split(&state.store, &state.split)
            .into_iter()
            .filter_map(|item| match item {
                QuickSearchItem::Command(command) => Some(command),
                _ => None,
            })
            .collect()
    };
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_doc_in_active_pane("doc-arch");
    state.open_quick_search();
    let favorite = state.store.get_doc("doc-arch").unwrap().meta.is_favorite;
    let page = |command| QuickCommandId::Doc(command, DocViewMode::Page);
    let mut expected = vec![
        QuickCommandId::FilterDocsByTag,
        QuickCommandId::ColorMode(ThemePreference::System),
        QuickCommandId::ColorMode(ThemePreference::Dark),
        QuickCommandId::FontStyle(EditorFontStyle::Serif),
        QuickCommandId::FontStyle(EditorFontStyle::Mono),
        QuickCommandId::DefaultPageWidth(PageWidth::Full),
    ];
    expected.extend(
        Locale::ALL[1..]
            .iter()
            .map(|locale| QuickCommandId::DisplayLanguage(*locale)),
    );
    expected.extend([
        QuickCommandId::ToggleSidebar,
        QuickCommandId::NewPage,
        QuickCommandId::NewEdgeless,
        QuickCommandId::NewWorkspace,
        QuickCommandId::WhatsNew,
        QuickCommandId::ContactUs,
        page(DocCommand::SwitchMode),
        page(DocCommand::ViewInfo),
        page(DocCommand::Favorite(!favorite)),
        page(DocCommand::Convert),
        QuickCommandId::SetPageWidth(PageWidth::Full),
        page(DocCommand::Duplicate),
        page(DocCommand::Export(DocExport::Html)),
        page(DocCommand::Export(DocExport::Png)),
        page(DocCommand::Export(DocExport::Markdown)),
        page(DocCommand::Export(DocExport::Snapshot)),
        page(DocCommand::MoveToTrash),
    ]);
    assert_eq!(commands(&state), expected);
    assert_eq!(command_icon(QuickCommandId::FilterDocsByTag), TAG_ICON_SVG);
    assert!(state.store.set_doc_page_width("doc-arch", PageWidth::Full));
    assert!(state.effective_page_full_width("doc-arch"));
    state.open_quick_search();
    assert!(commands(&state).contains(&QuickCommandId::SetPageWidth(PageWidth::Standard)));

    // Edgeless views move the document commands to their own group and drop the page-only
    // ones; routes without a document have none.
    state.split.active_mut().set_mode(DocViewMode::Edgeless);
    let edgeless = commands(&state);
    assert!(!edgeless.iter().any(|c| matches!(
        c,
        QuickCommandId::SetPageWidth(_)
            | QuickCommandId::Doc(DocCommand::Export(DocExport::Png), _)
    )));
    assert_eq!(
        QuickCommandId::Doc(DocCommand::SwitchMode, DocViewMode::Edgeless).group(),
        CommandGroup::DocCommands
    );
    assert_eq!(
        QuickCommandId::Doc(DocCommand::ViewInfo, DocViewMode::Edgeless).group(),
        CommandGroup::EdgelessCommands
    );
    state.navigate_active_pane(DesktopRoute::AllDocs);
    assert!(
        !commands(&state)
            .iter()
            .any(|c| matches!(c, QuickCommandId::SetPageWidth(_) | QuickCommandId::Doc(..)))
    );

    // A trashed document keeps only its restore command.
    state.open_doc_in_active_pane("doc-arch");
    assert!(state.trash_doc("doc-arch"));
    state.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
    let docs: Vec<_> = commands(&state)
        .into_iter()
        .filter(|c| matches!(c, QuickCommandId::Doc(..) | QuickCommandId::SetPageWidth(_)))
        .collect();
    assert_eq!(docs, [page(DocCommand::RestoreFromTrash)]);

    state.set_theme_preference(ThemePreference::System);
    state.editor_font.style = EditorFontStyle::Custom;
    state.open_quick_search();
    let settings: Vec<_> = commands(&state)
        .into_iter()
        .filter(|c| {
            matches!(
                c,
                QuickCommandId::ColorMode(_) | QuickCommandId::FontStyle(_)
            )
        })
        .collect();
    assert_eq!(
        settings,
        [
            QuickCommandId::ColorMode(ThemePreference::Dark),
            QuickCommandId::ColorMode(ThemePreference::Light),
            QuickCommandId::FontStyle(EditorFontStyle::Sans),
            QuickCommandId::FontStyle(EditorFontStyle::Serif),
            QuickCommandId::FontStyle(EditorFontStyle::Mono),
        ]
    );
    assert_eq!(
        command_icon(QuickCommandId::ColorMode(ThemePreference::Dark)),
        crate::SETTINGS_ICON_SVG
    );
}

#[test]
fn today_journal_shows_only_for_a_matching_query_and_names_its_creation() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let has_journal = |state: &DesktopAppState| {
        state
            .quick_search
            .items(&state.store)
            .contains(&QuickSearchItem::Command(QuickCommandId::OpenTodayJournal))
    };
    let label = |state: &DesktopAppState| {
        QuickCommandId::OpenTodayJournal
            .label(Locale::En, state.quick_search.label_context())
            .into_owned()
    };
    // The showcase has the journal of today: every workspace opens it.
    for readonly in [false, true] {
        state.open_quick_search();
        state.quick_search.workspace_readonly = readonly;
        assert!(state.quick_search.today_journal_exists);
        assert!(!has_journal(&state), "an empty query lists no journal");
        state.quick_search.set_query("journal");
        assert!(has_journal(&state), "readonly={readonly}");
        assert_eq!(label(&state), "Open today's journal");
        state.quick_search.set_query("calendar");
        assert!(!has_journal(&state));
    }

    // Without it, a writable workspace offers to create it and a read-only one hides it.
    assert!(state.trash_doc("doc-journal-today"));
    for (readonly, shown) in [(false, true), (true, false)] {
        state.open_quick_search();
        state.quick_search.workspace_readonly = readonly;
        state.quick_search.set_query("journal");
        assert!(!state.quick_search.today_journal_exists);
        assert_eq!(has_journal(&state), shown, "readonly={readonly}");
        assert_eq!(label(&state), "New today's journal");
    }
}

#[test]
fn quick_search_keeps_hash_literal_in_main_mode_and_filters_tags_in_submode() {
    let store = DesktopDocStore::seed_showcase("2026-12-02");
    let mut qs = QuickSearchState::default();
    for query in ["#architecture", "tags."] {
        qs.set_query(query);
        let items = qs.items(&store);
        assert!(items.ends_with(&[
            QuickSearchItem::Create(DocMode::Page),
            QuickSearchItem::Create(DocMode::Edgeless),
        ]));
        assert!(!items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Doc { summary, .. } if summary.contains("#architecture")
        )));
    }

    qs.enter_tag_filter_mode();
    for query in ["architecture", "#architecture"] {
        qs.set_query(query);
        let items = qs.items(&store);
        assert!(
            !items
                .iter()
                .any(|item| matches!(item, QuickSearchItem::Command(_)))
        );
        assert!(items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Doc { summary, .. } if summary.contains("#architecture")
        )));
    }
}

#[test]
fn quick_search_formats_legacy_and_current_update_times_consistently() {
    let zone = crate::views_extra::LocalZone::from_tz(Some("UTC"));
    for ms in [1_764_300_950, 1_764_300_950_000] {
        assert_eq!(
            updated_time(ms, &zone, Locale::En),
            "Nov 28, 2025, 3:35:50 AM"
        );
    }
}

pub(super) fn open_test_shell(
    theme: ThemeMode,
) -> (
    ApplicationHandle,
    WindowHandle<DesktopShellView>,
    HeadlessWindow,
) {
    open_test_shell_with_state(DesktopAppState::seed_showcase(theme, "2026-12-02"))
}

pub(super) fn open_test_shell_with_state(
    state: DesktopAppState,
) -> (
    ApplicationHandle,
    WindowHandle<DesktopShellView>,
    HeadlessWindow,
) {
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let handle = app.update(|cx| {
        register_desktop_fonts(cx).expect("desktop fonts");
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1280.0), px(800.0)),
                ))),
                ..WindowOptions::default()
            },
            |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
        )
        .expect("desktop window")
    });
    let window = platform
        .windows()
        .into_iter()
        .next()
        .expect("headless window");
    (app, handle, window)
}

pub(super) const SCALE_TAGS: u32 = 1024;

pub(super) fn scale_search_state(theme: ThemeMode) -> DesktopAppState {
    let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
    let store = &mut state.store;
    let mut active = String::new();
    store.docs.clear();
    for index in 0..SCALE_TAGS {
        let tag = format!("scale-{index:04}");
        assert!(
            store
                .directory
                .db_mut()
                .edit_navigation(
                    &NavigationEdit::CreateTag(WorkspaceTag {
                        id: tag.clone(),
                        name: format!("Scale {index:04}"),
                        color: String::new(),
                    }),
                    1,
                )
                .expect("create scale tag")
                .is_some()
        );
        let id = store.create_doc(
            format!("Scale Doc {index:04}"),
            DocMode::Page,
            None,
            1_764_400_000_000 + i64::from(index),
        );
        store.docs.get_mut(&id).expect("scale doc").meta.tags = vec![tag];
        if index == 0 {
            active = id;
        }
    }
    store.reindex_all();
    state.navigate_active_pane(DesktopRoute::Doc(active));
    state
}

#[test]
fn keybinding_fragments_follow_cmdk_display_rules() {
    for (fragment, is_mac, expected) in [
        ("$mod", true, "⌘"),
        ("$mod", false, "CTRL"),
        ("Alt", true, "⌥"),
        ("Alt", false, "ALT"),
        ("KeyK", false, "K"),
        ("ArrowUp", false, "↑"),
    ] {
        assert_eq!(keybinding_fragment(fragment, is_mac), expected);
    }
}

pub(super) fn glyph_centers_above(
    scene: &ui::Scene,
    background_order: ui::DrawOrder,
) -> impl Iterator<Item = ui::Point<ui::ScaledPixels>> + '_ {
    scene
        .monochrome_sprites
        .iter()
        .map(|sprite| (sprite.order, sprite.bounds))
        .chain(
            scene
                .subpixel_sprites
                .iter()
                .map(|sprite| (sprite.order, sprite.bounds)),
        )
        .filter(move |(order, _)| *order > background_order)
        .map(|(_, bounds)| bounds.center())
}
