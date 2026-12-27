use affine_i18n::Key;
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::tests::ExplorerShell;
use crate::{DesktopAppState, DesktopRoute, sidebar::SidebarSection};

struct EmptyCase {
    name: &'static str,
    illustration_id: &'static str,
    title_id: &'static str,
    description_id: &'static str,
    expected_height: f32,
    expected_title: &'static str,
    expected_description: &'static str,
    expected_actions: &'static [(&'static str, &'static str)],
    absent_actions: &'static [&'static str],
}

fn assert_empty_case(shell: &ExplorerShell, case: &EmptyCase) {
    let ids = [case.illustration_id, case.title_id, case.description_id];
    let first_bounds = ids.map(|id| shell.bounds(id));
    shell.platform.run_until_parked();
    shell.window.request_frame();
    shell.update(|_, window, _| {
        let frame = window.frame_snapshot();
        let img = &frame.elements[case.illustration_id];
        assert_eq!(ids.map(|id| frame.elements[id].bounds), first_bounds);
        assert!(
            window
                .rendered_scene()
                .polychrome_sprites
                .iter()
                .any(|sprite| {
                    let bounds = sprite.bounds;
                    (bounds.origin.x.0 - img.bounds.x).abs() <= 1.0
                        && (bounds.origin.y.0 - img.bounds.y).abs() <= 1.0
                        && (bounds.size.width.0 - img.bounds.width).abs() <= 1.0
                        && (bounds.size.height.0 - img.bounds.height).abs() <= 1.0
                }),
            "{}: illustration is missing from the rendered frame",
            case.name
        );
        assert_eq!(img.bounds.width, 300.0, "{}", case.name);
        assert!(
            (img.bounds.height - case.expected_height).abs() <= 0.5,
            "{}: height {} != {}",
            case.name,
            img.bounds.height,
            case.expected_height
        );
        assert_eq!(
            frame.elements[case.title_id].text.as_deref(),
            Some(case.expected_title),
            "{}",
            case.name
        );
        assert_eq!(
            frame.elements[case.description_id].text.as_deref(),
            Some(case.expected_description),
            "{}",
            case.name
        );
        for &(action_id, label) in case.expected_actions {
            assert_eq!(
                frame.elements[action_id].text.as_deref(),
                Some(label),
                "{}: {action_id}",
                case.name
            );
        }
        for &absent_id in case.absent_actions {
            assert!(
                !frame.elements.contains_key(absent_id),
                "{}: unexpected {absent_id}",
                case.name
            );
        }
        let violations = ui::audit_frame_snapshot(frame);
        assert!(violations.is_empty(), "{}: {violations:?}", case.name);
    });
}

#[test]
fn empty_states_render_illustrations_copy_and_actions_in_light_and_dark_themes() {
    assert_eq!(Key::ShellWorkbenchNewFolder.t(Locale::En), "New folder");
    assert_eq!(
        Key::ShellWorkbenchCreateFolderDefault.t(Locale::En),
        "New Folder"
    );

    const ALL_DOCS_CASE: EmptyCase = EmptyCase {
        name: "all-docs-empty",
        illustration_id: "desktop.explorer.empty_illustration",
        title_id: "desktop.explorer.empty_title",
        description_id: "desktop.explorer.empty_description",
        expected_height: 220.5,
        expected_title: "Docs management",
        expected_description: "Create your first doc here.",
        expected_actions: &[],
        absent_actions: &[
            "desktop.explorer.tag.new_doc",
            "desktop.explorer.collection.add_docs",
            "desktop.explorer.collection.add_rules",
        ],
    };
    const COLLECTIONS_CASE: EmptyCase = EmptyCase {
        name: "collections-overview-empty",
        illustration_id: "desktop.explorer.overview.empty_illustration",
        title_id: "desktop.explorer.overview.empty_title",
        description_id: "desktop.explorer.overview.empty_description",
        expected_height: 220.5,
        expected_title: "Collection management",
        expected_description: "Create your first collection here.",
        expected_actions: &[("desktop.explorer.overview.empty_create", "Add collection")],
        absent_actions: &[],
    };
    const TAGS_CASE: EmptyCase = EmptyCase {
        name: "tags-overview-empty",
        illustration_id: "desktop.explorer.overview.empty_illustration",
        title_id: "desktop.explorer.overview.empty_title",
        description_id: "desktop.explorer.overview.empty_description",
        expected_height: 220.5,
        expected_title: "Tag management",
        expected_description: "Create a new tag for your documents.",
        expected_actions: &[],
        absent_actions: &["desktop.explorer.overview.empty_create"],
    };
    const COLLECTION_DETAIL_CASE: EmptyCase = EmptyCase {
        name: "collection-detail-empty",
        illustration_id: "desktop.explorer.empty_illustration",
        title_id: "desktop.explorer.empty_title",
        description_id: "desktop.explorer.empty_description",
        expected_height: 220.0,
        expected_title: "Empty collection",
        expected_description: "Collection is a smart folder where you can manually add docs or automatically add docs through rules.",
        expected_actions: &[
            ("desktop.explorer.collection.add_docs", "Add docs"),
            ("desktop.explorer.collection.add_rules", "Add rules"),
        ],
        absent_actions: &["desktop.explorer.tag.new_doc"],
    };
    const TAG_DETAIL_CASE: EmptyCase = EmptyCase {
        name: "tag-detail-empty",
        illustration_id: "desktop.explorer.empty_illustration",
        title_id: "desktop.explorer.empty_title",
        description_id: "desktop.explorer.empty_description",
        expected_height: 220.5,
        expected_title: "Docs management",
        expected_description: "Create your first doc here.",
        expected_actions: &[("desktop.explorer.tag.new_doc", "New doc")],
        absent_actions: &[
            "desktop.explorer.collection.add_docs",
            "desktop.explorer.collection.add_rules",
        ],
    };

    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-05");
        let doc_ids: Vec<String> = state
            .store
            .visible_docs()
            .into_iter()
            .map(|doc| doc.id.clone())
            .collect();
        for id in doc_ids {
            assert!(state.trash_doc(&id));
        }
        let col_ids: Vec<String> = state
            .store
            .collections
            .iter()
            .map(|col| col.id.clone())
            .collect();
        for id in col_ids {
            assert!(state.store.delete_collection(&id));
        }
        let tag_ids: Vec<String> = state
            .store
            .views()
            .tags
            .iter()
            .map(|tag| tag.definition.id.clone())
            .collect();
        for id in tag_ids {
            assert!(state.store.delete_tag(&id));
        }
        while let Some(id) = state.store.folder_rows.first().map(|row| row.id.clone()) {
            assert!(!state.store.delete_folder_subtree(&id).is_empty());
        }
        assert!(state.store.folder_rows.is_empty());
        state.sidebar.expanded_sections = [SidebarSection::Folders].into();

        let shell = ExplorerShell::open(1280, 800, state);

        // Sidebar Organize "New folder" casing + All docs empty
        shell.update(|_, window, _| {
            assert_eq!(
                window.frame_snapshot().elements["desktop.sidebar.empty.new_folder"]
                    .text
                    .as_deref(),
                Some("New folder")
            );
        });
        assert_empty_case(&shell, &ALL_DOCS_CASE);

        // Collections overview empty
        shell.click("desktop.explorer.nav.collections");
        assert_empty_case(&shell, &COLLECTIONS_CASE);

        // Tags overview empty
        shell.click("desktop.explorer.nav.tags");
        assert_empty_case(&shell, &TAGS_CASE);

        // Empty collection detail (unconfigured)
        shell.update(|view, _, cx| {
            assert!(view.state.store.create_collection("Empty Col"));
            let col_id = view.state.store.collections[0].id.clone();
            view.state
                .navigate_active_pane(DesktopRoute::Collection(col_id));
            cx.notify();
        });
        shell.window.request_frame();
        assert_empty_case(&shell, &COLLECTION_DETAIL_CASE);

        // Empty tag detail + clicking New doc creates a tagged doc and navigates to it
        let tag_id = shell.update(|view, _, cx| {
            assert!(view.state.store.create_tag("Empty Tag"));
            let tag_id = view.state.store.views().tags[0].definition.id.clone();
            view.state
                .navigate_active_pane(DesktopRoute::Tag(tag_id.clone()));
            cx.notify();
            tag_id
        });
        shell.window.request_frame();
        assert_empty_case(&shell, &TAG_DETAIL_CASE);

        shell.click("desktop.explorer.tag.new_doc");
        shell.update(|view, _, _| {
            let tagged: Vec<String> = view
                .state
                .store
                .visible_docs()
                .into_iter()
                .filter(|doc| doc.tags.contains(&tag_id))
                .map(|doc| doc.id.clone())
                .collect();
            assert_eq!(tagged.len(), 1);
            assert_eq!(
                view.state.split.active().active_route(),
                &DesktopRoute::Doc(tagged[0].clone())
            );
        });
    }
}
