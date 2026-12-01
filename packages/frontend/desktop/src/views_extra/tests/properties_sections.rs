//! The collapsible sections of the properties views: the hidden rows toggle, `Workspace
//! properties`, and the order of the link sections.

use super::{Shell, properties_focus::properties};

impl Shell {
    /// Collapses `Workspace properties`, so that the sections below it fit in the window.
    pub(super) fn collapse_properties_section(&self, prefix: &str) {
        if self.contains(&format!("{prefix}.builtin.tags")) {
            self.click(&format!("{prefix}.properties.section"));
        }
    }

    /// Hides the rows that `0.27.5` hides by default. The keyboard reaches the toggle, so the
    /// focus stays on it.
    pub(super) fn collapse_hidden_properties(&self, prefix: &str) {
        let hidden_row = format!("{prefix}.builtin.docPrimaryMode");
        if !self.contains(&hidden_row) {
            return;
        }
        let more = format!("{prefix}.custom.more");
        for _ in 0..64 {
            if self.is_highlighted(&more) {
                break;
            }
            self.key("tab");
        }
        assert!(self.is_highlighted(&more), "{more}");
        self.key("enter");
        assert!(!self.contains(&hidden_row), "{hidden_row}");
    }
}

#[test]
fn properties_show_hidden_rows_until_collapsed_and_list_backlinks_before_outgoing_links() {
    const HIDDEN: [&str; 6] = [
        "docPrimaryMode",
        "journal",
        "template",
        "createdBy",
        "edgelessTheme",
        "pageWidth",
    ];
    for dialog in [false, true] {
        let (prefix, app) = properties(dialog);
        let id = |suffix: &str| format!("{prefix}.{suffix}");
        let shown = |rows: &[&str]| rows.iter().all(|row| app.contains(&id(row)));
        let hidden_rows = HIDDEN.map(|row| format!("builtin.{row}"));
        let hidden_rows = hidden_rows.iter().map(String::as_str).collect::<Vec<_>>();
        // (step, hidden rows, `Tags` and the toggle, `Add property`)
        for (step, hidden_shown, section_shown, add_shown) in [
            (None, true, true, true),
            (Some("custom.more"), false, true, false),
            (Some("custom.more"), true, true, true),
            (Some("properties.section"), false, false, false),
            (Some("properties.section"), true, true, true),
        ] {
            if let Some(step) = step {
                app.click(&id(step));
            }
            let label = format!("{prefix} after {step:?}");
            assert_eq!(shown(&hidden_rows), hidden_shown, "{label}");
            assert_eq!(
                shown(&["builtin.tags", "custom.more"]),
                section_shown,
                "{label}"
            );
            assert_eq!(app.contains(&id("custom.add")), add_shown, "{label}");
            assert!(app.contains(&id("properties.section")), "{label}");
        }
        app.collapse_properties_section(prefix);
        let backlinks = app.bounds(&id("links.backlink"));
        let outgoing = app.bounds(&id("links.outgoing"));
        assert!(backlinks.y < outgoing.y, "{prefix}");
        let text = |suffix: &str| {
            app.update(|_, window, _| {
                window.frame_snapshot().elements[&id(suffix)]
                    .text
                    .as_deref()
                    .map(str::to_owned)
            })
        };
        assert_eq!(
            text("properties.section").as_deref(),
            Some("Workspace properties")
        );
        assert!(
            text("links.backlink").is_some_and(|label| label.starts_with("Backlinks · ")),
            "{prefix}"
        );
    }
}

#[test]
fn short_properties_views_let_the_audit_scroll_to_the_outgoing_links() {
    for dialog in [false, true] {
        let mut state =
            crate::DesktopAppState::seed_showcase(ui_tokens::ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane("doc-arch");
        state.inspector_tab = Some(crate::DocInspectorTab::Info);
        let app = Shell::with_size(1280, 720, state);
        let prefix = if dialog {
            app.open_page_information();
            "desktop.header.info"
        } else {
            "desktop.inspector"
        };
        let header = app.bounds(&format!("{prefix}.links.outgoing"));
        if !dialog {
            assert!(header.bottom() > 720.0, "{header:?}");
        }
        let violations = app.update(|_, window, _| {
            ui::audit_frame_snapshot(window.frame_snapshot())
                .into_iter()
                .filter(|violation| violation.rule == "parent-clip-fault")
                .filter(|violation| violation.element_id.starts_with(prefix))
                .map(|violation| format!("{violation:?}"))
                .collect::<Vec<_>>()
        });
        assert!(violations.is_empty(), "{prefix}: {violations:#?}");
    }
}
