//! Text routes that put a desktop shell into one state, for scripts and tools.
//!
//! A route is one of `page[:<doc>]`, `edgeless[:<doc>]`, `all-docs`, `journals`,
//! `trash`, `split`, `quick-search`, `peek:<doc>`, `settings[:<tab>]`,
//! `inspector:<tab>`, and `contrib:<nav_id>`. A route changes only the state, so the
//! next frame shows it.

use crate::{DesktopAppState, DesktopRoute, DocInspectorTab, DocViewMode};

/// The tabs of the settings dialog, by route name and element ID.
const SETTINGS_TABS: [(&str, &str); 14] = [
    ("appearance", "desktop.settings.appearance"),
    ("account", "desktop.settings.account"),
    ("editor", "desktop.settings.editor"),
    ("shortcuts", "desktop.settings.shortcuts"),
    ("backup", "desktop.settings.backup"),
    ("notifications", "desktop.settings.notifications"),
    ("preference", "desktop.settings.preference"),
    ("properties", "desktop.settings.properties"),
    ("members", "desktop.settings.members"),
    ("storage", "desktop.settings.storage"),
    ("billing", "desktop.settings.billing"),
    ("workspace-billing", "desktop.settings.workspace_billing"),
    ("license", "desktop.settings.license"),
    ("about", "desktop.settings.about"),
];

/// One parsed route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteSpec {
    /// A document in the active pane. Without an ID, the document of the active pane or
    /// else the first visible document.
    Doc {
        mode: DocViewMode,
        doc: Option<String>,
    },
    AllDocs,
    Journals,
    Trash,
    /// The document of the active pane beside itself in the other mode.
    Split,
    QuickSearch,
    Peek(String),
    /// The settings dialog, on a tab when one is given.
    Settings(Option<&'static str>),
    Inspector(DocInspectorTab),
    Contributed(String),
}

impl RouteSpec {
    /// Parses `spec`, or returns an error that lists the known routes.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let (name, arg) = match spec.split_once(':') {
            Some((name, arg)) => (name, Some(arg)),
            None => (spec, None),
        };
        let doc = |what: &str| match arg {
            Some(id) if !id.is_empty() => Ok(id.to_owned()),
            _ => Err(format!("route {what} needs an ID: {what}:<id>")),
        };
        Ok(match (name, arg) {
            ("page" | "edgeless", _) => Self::Doc {
                mode: if name == "page" {
                    DocViewMode::Page
                } else {
                    DocViewMode::Edgeless
                },
                doc: arg.filter(|id| !id.is_empty()).map(str::to_owned),
            },
            ("all-docs", None) => Self::AllDocs,
            ("journals", None) => Self::Journals,
            ("trash", None) => Self::Trash,
            ("split", None) => Self::Split,
            ("quick-search", None) => Self::QuickSearch,
            ("peek", _) => Self::Peek(doc("peek")?),
            ("contrib", _) => Self::Contributed(doc("contrib")?),
            ("settings", None) => Self::Settings(None),
            ("settings", Some(tab)) => {
                let known = SETTINGS_TABS.iter().find(|(name, _)| *name == tab);
                Self::Settings(Some(known.map(|(name, _)| *name).ok_or_else(|| {
                    let names: Vec<_> = SETTINGS_TABS.iter().map(|(name, _)| *name).collect();
                    format!("unknown settings tab {tab:?} ({})", names.join("|"))
                })?))
            }
            ("inspector", Some(tab)) => Self::Inspector(match tab {
                "comments" => DocInspectorTab::Comments,
                "outline" => DocInspectorTab::Outline,
                "info" => DocInspectorTab::Info,
                "frame" => DocInspectorTab::Frame,
                "journal" => DocInspectorTab::Journal,
                _ => {
                    return Err(format!(
                        "unknown inspector tab {tab:?} (comments|outline|info|frame|journal)"
                    ));
                }
            }),
            _ => {
                return Err(format!(
                    "unknown route {spec:?} (page[:<doc>]|edgeless[:<doc>]|all-docs|journals|\
                     trash|split|quick-search|peek:<doc>|settings[:<tab>]|inspector:<tab>|\
                     contrib:<nav_id>)"
                ));
            }
        })
    }

    /// Puts `state` into this route. A document that cannot open is an error.
    pub fn apply(&self, state: &mut DesktopAppState) -> Result<(), String> {
        let openable = |state: &DesktopAppState, id: &str| match state.is_openable_doc(id) {
            true => Ok(()),
            false => Err(format!("document {id:?} cannot open")),
        };
        match self {
            Self::Doc { mode, doc } => {
                let active = state.split.active().active_route().doc_id();
                let first = state
                    .store
                    .visible_docs()
                    .into_iter()
                    .next()
                    .map(|d| d.id.as_str());
                let id = doc
                    .as_deref()
                    .or(active)
                    .or(first)
                    .ok_or("the workspace has no document to open")?
                    .to_owned();
                openable(state, &id)?;
                state.open_doc_in_active_pane_with_mode(&id, Some(*mode));
            }
            Self::AllDocs => state.navigate_active_pane(DesktopRoute::AllDocs),
            Self::Journals => state.navigate_active_pane(DesktopRoute::Journals),
            Self::Trash => state.navigate_active_pane(DesktopRoute::Trash),
            Self::Split => state.open_split_edgeless_for_active_doc(),
            Self::QuickSearch => state.open_quick_search(),
            Self::Peek(id) => {
                openable(state, id)?;
                state.open_peek_view(id);
            }
            Self::Settings(Some("members")) => state.open_workspace_members(),
            Self::Settings(_) => state.open_settings(),
            Self::Inspector(tab) => state.inspector_tab = Some(*tab),
            Self::Contributed(id) => {
                state.navigate_active_pane(DesktopRoute::Contributed(id.clone()))
            }
        }
        Ok(())
    }

    /// The element to click once a frame shows the settings dialog, for a tab that the
    /// state cannot select.
    pub fn settings_tab_id(&self) -> Option<&'static str> {
        match self {
            Self::Settings(Some(tab)) if *tab != "members" => SETTINGS_TABS
                .iter()
                .find(|(name, _)| name == tab)
                .map(|(_, id)| *id),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui_tokens::ThemeMode;

    #[test]
    fn routes_parse_and_reject_unknown_names() {
        let cases = [
            (
                "page",
                Ok(RouteSpec::Doc {
                    mode: DocViewMode::Page,
                    doc: None,
                }),
            ),
            (
                "edgeless:doc-sync",
                Ok(RouteSpec::Doc {
                    mode: DocViewMode::Edgeless,
                    doc: Some("doc-sync".into()),
                }),
            ),
            ("all-docs", Ok(RouteSpec::AllDocs)),
            ("quick-search", Ok(RouteSpec::QuickSearch)),
            ("peek:doc-sync", Ok(RouteSpec::Peek("doc-sync".into()))),
            ("settings", Ok(RouteSpec::Settings(None))),
            ("settings:members", Ok(RouteSpec::Settings(Some("members")))),
            (
                "inspector:outline",
                Ok(RouteSpec::Inspector(DocInspectorTab::Outline)),
            ),
            (
                "contrib:contrib.nav",
                Ok(RouteSpec::Contributed("contrib.nav".into())),
            ),
            ("peek", Err("needs an ID")),
            ("settings:nope", Err("unknown settings tab")),
            ("inspector:nope", Err("unknown inspector tab")),
            ("trash:x", Err("unknown route")),
            ("teleport", Err("unknown route")),
        ];
        for (spec, expected) in cases {
            match (RouteSpec::parse(spec), expected) {
                (Ok(route), Ok(expected)) => assert_eq!(route, expected, "{spec}"),
                (Err(error), Err(part)) => assert!(error.contains(part), "{spec}: {error}"),
                (got, expected) => panic!("{spec}: {got:?}, expected {expected:?}"),
            }
        }
    }

    #[test]
    fn routes_apply_to_showcase_state() {
        let cases: [(&str, fn(&DesktopAppState) -> bool); 7] = [
            ("edgeless:doc-sync", |s| {
                s.split.active().active_route().doc_id() == Some("doc-sync")
            }),
            ("trash", |s| {
                *s.split.active().active_route() == DesktopRoute::Trash
            }),
            ("quick-search", |s| s.quick_search.open),
            ("peek:doc-sync", |s| s.peek_view.is_open()),
            ("settings:members", |s| {
                s.modal == Some(crate::DesktopModal::Settings) && s.settings_opens_members
            }),
            ("settings:about", |s| {
                s.modal == Some(crate::DesktopModal::Settings) && !s.settings_opens_members
            }),
            ("inspector:info", |s| {
                s.inspector_tab == Some(DocInspectorTab::Info)
            }),
        ];
        for (spec, check) in cases {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
            RouteSpec::parse(spec).unwrap().apply(&mut state).unwrap();
            assert!(check(&state), "{spec}");
        }
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        let error = RouteSpec::parse("peek:missing")
            .unwrap()
            .apply(&mut state)
            .unwrap_err();
        assert!(error.contains("cannot open"), "{error}");
        assert_eq!(
            RouteSpec::parse("settings:about")
                .unwrap()
                .settings_tab_id(),
            Some("desktop.settings.about")
        );
        assert_eq!(
            RouteSpec::parse("settings:members")
                .unwrap()
                .settings_tab_id(),
            None
        );
    }
}
