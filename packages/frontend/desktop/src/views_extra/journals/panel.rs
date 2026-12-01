//! What the Journal tab of the right sidebar shows under its month calendar: the journals that
//! share the selected date, and the documents created or updated on that date.

use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use affine_store::directory::{DocId, DocMode, DocQuery};
use ui::{
    AnyElement, App, ClickEvent, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::ThemeMode;

use super::{DAY_MS, iso_date, tz::LocalZone};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, JOURNAL_ICON_SVG,
    TRASH_ICON_SVG,
    doc_store::DesktopDocStore,
    split_view::DesktopRoute,
    theme_color, theme_tokens_for,
    views_extra::{
        PaneLocation,
        docs_explorer::{TrashPrompt, open_in_new_tab, render_trash_prompt},
        normalize_timestamp,
    },
    workbench::DesktopShellView,
};

/// `MAX_CONFLICT_COUNT` of the web panel: more journals of one date fold under a toggle.
const MAX_CONFLICTS: usize = 5;

/// Created and updated times of the documents outside Trash, with their local calendar days.
pub(super) struct Activity {
    /// The workspace and metadata revision that the times come from.
    key: (String, u64),
    created: Vec<(String, i64, i64)>,
    updated: Vec<(String, i64, i64)>,
    /// Days on which a document was created or updated, for the second calendar dot.
    pub(super) dates: BTreeSet<String>,
}

impl Activity {
    fn key(store: &DesktopDocStore) -> (String, u64) {
        (store.active_workspace().id.clone(), store.derived.meta_rev)
    }

    /// Read the times of `store`. `offset` gives the minutes that the local calendar runs ahead
    /// of UTC at a time.
    pub(super) fn read(store: &DesktopDocStore, offset: impl Fn(i64) -> i32) -> Self {
        let created_at: HashMap<DocId, i64> = store
            .directory
            .query_docs(&DocQuery::default(), None)
            .map(|page| {
                page.entries
                    .into_iter()
                    .filter_map(|entry| {
                        Some((entry.id, normalize_timestamp(entry.create_date_ms)?))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let day = |ms: i64| {
            ms.saturating_add(i64::from(offset(ms)) * 60_000)
                .div_euclid(DAY_MS)
        };
        let mut activity = Self {
            key: Self::key(store),
            created: Vec::new(),
            updated: Vec::new(),
            dates: BTreeSet::new(),
        };
        for entry in store.docs.values().filter(|entry| !entry.meta.trashed) {
            let id = &entry.meta.id;
            if let Some(&ms) = DocId::new(id.as_str())
                .ok()
                .and_then(|doc| created_at.get(&doc))
            {
                activity.created.push((id.clone(), ms, day(ms)));
            }
            if let Some(ms) = normalize_timestamp(entry.meta.updated_at_ms) {
                activity.updated.push((id.clone(), ms, day(ms)));
            }
        }
        activity.dates = activity
            .created
            .iter()
            .chain(&activity.updated)
            .map(|&(_, _, day)| iso_date(day))
            .collect();
        activity
    }

    /// The activity of the pane, read again only when the workspace or its metadata changed.
    pub(super) fn cached(
        location: &PaneLocation,
        shell: &Entity<DesktopShellView>,
        window: &mut Window,
        app: &mut App,
    ) -> Rc<Self> {
        let state = panel_state(location, window, app);
        let store = &shell.read(app).state.store;
        if let Some(activity) = state
            .read(app)
            .activity
            .clone()
            .filter(|activity| activity.key == Self::key(store))
        {
            return activity;
        }
        let activity = Rc::new({
            let zone = LocalZone::system();
            Self::read(store, |ms| zone.offset_minutes(ms))
        });
        state.update(app, |state, _| state.activity = Some(activity.clone()));
        activity
    }

    /// Documents of `field` on `day`, oldest first.
    fn on(&self, field: Field, day: i64) -> Vec<String> {
        let list = match field {
            Field::Created => &self.created,
            Field::Updated => &self.updated,
        };
        let mut docs: Vec<_> = list.iter().filter(|entry| entry.2 == day).collect();
        docs.sort_by(|(a, a_ms, _), (b, b_ms, _)| a_ms.cmp(b_ms).then_with(|| a.cmp(b)));
        docs.into_iter().map(|(id, ..)| id.clone()).collect()
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Field {
    #[default]
    Created,
    Updated,
}

#[derive(Default)]
struct PanelState {
    field: Field,
    show_all_conflicts: bool,
    activity: Option<Rc<Activity>>,
}

fn panel_state(location: &PaneLocation, window: &mut Window, app: &mut App) -> Entity<PanelState> {
    window.use_keyed_state(
        location.tab_key("desktop.inspector.journal.panel"),
        app,
        |_, _| PanelState::default(),
    )
}

pub(super) fn journal_panel(
    day: i64,
    activity: &Activity,
    shell: &Entity<DesktopShellView>,
    location: &PaneLocation,
    palette: DesktopPalette,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let state = panel_state(location, window, app);
    let prompt = TrashPrompt::keyed(
        location.tab_key("desktop.inspector.journal.trash_prompt"),
        window,
        app,
    );
    let view = shell.read(app);
    let theme = view.state.theme;
    let date = iso_date(day);
    let journals: Vec<String> = view
        .state
        .store
        .docs
        .values()
        .filter(|entry| !entry.meta.trashed && entry.meta.journal_date.as_deref() == Some(&date))
        .map(|entry| entry.meta.id.clone())
        .collect();
    let current = view
        .state
        .split
        .active()
        .active_route()
        .doc_id()
        .map(str::to_owned);
    let panel = state.read(app);
    let field = panel.field;
    let mut root = div().flex().flex_col().gap(px(16.0)).w_full();
    if journals.len() > 1 {
        let writable = !view.state.store.is_readonly_sqlite();
        let shown = if panel.show_all_conflicts {
            journals.len()
        } else {
            MAX_CONFLICTS
        };
        let more = journals.len().saturating_sub(shown);
        let mut block = div()
            .snapshot(
                "desktop.inspector.journal.conflict",
                Some("desktop.inspector"),
            )
            .flex()
            .flex_col()
            .gap(px(4.0));
        for id in journals.iter().take(shown) {
            let trash = div()
                .id(SharedString::from(format!("journal-conflict-trash-{id}")))
                .snapshot(
                    ui::snap_id!("desktop.inspector.journal.conflict.trash.{id}"),
                    Some("desktop.inspector.journal.conflict"),
                )
                .size(px(24.0))
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .map(|button| {
                    if writable {
                        let ids = vec![id.clone()];
                        let prompt = prompt.clone();
                        button
                            .cursor_pointer()
                            .hover(move |style| style.bg(palette.hover_color))
                            .on_click(move |_, window, app| {
                                app.stop_propagation();
                                TrashPrompt::open(&prompt, ids.clone(), None, window, app);
                            })
                    } else {
                        button.opacity(0.55)
                    }
                })
                .child(
                    svg()
                        .data(TRASH_ICON_SVG)
                        .size(px(16.0))
                        .text_color(palette.text_secondary),
                );
            block = block.child(
                doc_item(
                    id,
                    "conflict.item",
                    current.as_deref() == Some(id.as_str()),
                    (shell, location),
                    palette,
                    app,
                )
                .child(duplicate_tag(theme))
                .child(trash),
            );
        }
        if more > 0 {
            block = block.child(
                div()
                    .id("journal-conflict-more")
                    .snapshot(
                        "desktop.inspector.journal.conflict.more",
                        Some("desktop.inspector.journal.conflict"),
                    )
                    .flex()
                    .items_center()
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_size(px(14.0))
                    .text_color(palette.text_secondary)
                    .hover(move |style| style.bg(palette.hover_color))
                    .child(format!("{more} more articles"))
                    .on_click({
                        let state = state.clone();
                        move |_, _, app| {
                            state.update(app, |state, cx| {
                                state.show_all_conflicts = true;
                                cx.notify();
                            });
                        }
                    }),
            );
        }
        root = root.child(block);
    }

    let created = activity.on(Field::Created, day);
    let updated = activity.on(Field::Updated, day);
    let tokens = theme_tokens_for(theme);
    let selected_bg = theme_color(
        tokens,
        "--affine-background-tertiary-color",
        tokens.background_secondary,
    );
    let tab = |target: Field, label: &str, count: usize| {
        let active = field == target;
        let name = match target {
            Field::Created => "created",
            Field::Updated => "updated",
        };
        let state = state.clone();
        div()
            .id(SharedString::from(format!("journal-tab-{name}")))
            .snapshot(
                ui::snap_id!("desktop.inspector.journal.tab.{name}"),
                Some("desktop.inspector"),
            )
            .flex_1()
            .min_w_0()
            .h(px(28.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .rounded(px(8.0))
            .cursor_pointer()
            .text_size(px(14.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if active {
                palette.text_primary
            } else {
                palette.text_secondary
            })
            .bg(if active {
                selected_bg
            } else {
                ui::transparent_black()
            })
            .hover(move |style| {
                if active {
                    style
                } else {
                    style.bg(palette.hover_color)
                }
            })
            .child(label.to_owned())
            .child(if count > 99 {
                "99+".to_string()
            } else {
                count.to_string()
            })
            .on_click(move |_, _, app| {
                state.update(app, |state, cx| {
                    state.field = target;
                    cx.notify();
                });
            })
    };
    let list = match field {
        Field::Created => &created,
        Field::Updated => &updated,
    };
    let mut items = div().flex().flex_col().gap(px(4.0));
    if list.is_empty() {
        items = items.child(
            div()
                .snapshot(
                    "desktop.inspector.journal.activity.empty",
                    Some("desktop.inspector"),
                )
                .flex()
                .justify_center()
                .px(px(24.0))
                .py(px(32.0))
                .text_size(px(15.0))
                .line_height(px(24.0))
                .text_color(palette.text_secondary)
                .child(match field {
                    Field::Created => "You haven't created anything yet",
                    Field::Updated => "You haven't updated anything yet",
                }),
        );
    }
    for id in list {
        items = items.child(doc_item(
            id,
            "activity",
            false,
            (shell, location),
            palette,
            app,
        ));
    }
    root = root.child(
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(tab(Field::Created, "Created", created.len()))
                    .child(tab(Field::Updated, "Updated", updated.len())),
            )
            .child(items),
    );
    if let Some(prompt) =
        render_trash_prompt(&prompt, shell, (palette, theme), window, app, |_, _| {})
    {
        root = root.child(prompt);
    }
    root
}

/// The `PageItem` row of the web panel: opens the document in the active pane, or in a new tab
/// with `Cmd/Ctrl`.
fn doc_item(
    id: &str,
    kind: &str,
    current: bool,
    (shell, location): (&Entity<DesktopShellView>, &PaneLocation),
    palette: DesktopPalette,
    app: &App,
) -> ui::Stateful<Div> {
    let state = &shell.read(app).state;
    let icon = match state.store.get_doc(id).map(|entry| &entry.meta) {
        Some(meta) if meta.journal_date.is_some() => JOURNAL_ICON_SVG,
        Some(meta) if meta.default_mode == DocMode::Edgeless => EDGELESS_ICON_SVG,
        _ => DOC_ICON_SVG,
    };
    let title = state.route_title(&DesktopRoute::Doc(id.to_owned()));
    let open = {
        let shell = shell.clone();
        let location = location.clone();
        let id = id.to_owned();
        move |event: &ClickEvent, _: &mut Window, app: &mut App| {
            let modifiers = event.modifiers();
            shell.update(app, |shell, cx| {
                let Some(pane) = location.pane_index(shell) else {
                    return;
                };
                shell.sync_editors(cx);
                shell.state.split.focus_pane(pane);
                if modifiers.platform || modifiers.control {
                    open_in_new_tab(shell, &id);
                } else {
                    shell.state.open_doc_in_active_pane(&id);
                }
                cx.notify();
            });
        }
    };
    let label = if current {
        palette.accent
    } else {
        palette.text_primary
    };
    div()
        .id(SharedString::from(format!("journal-{kind}-{id}")))
        .snapshot(
            ui::snap_id!("desktop.inspector.journal.{kind}.{id}"),
            Some("desktop.inspector"),
        )
        .snapshot_text(title.clone())
        .flex()
        .items_center()
        .gap(px(8.0))
        .h(px(30.0))
        .px(px(4.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .bg(if current {
            palette.hover_color
        } else {
            ui::transparent_black()
        })
        .hover(move |style| style.bg(palette.hover_color))
        .child(
            svg()
                .data(icon)
                .size(px(20.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(label)
                .child(title),
        )
        .on_click(open)
}

/// The red `Duplicated` tag beside each journal of a date that has more than one.
fn duplicate_tag(theme: ThemeMode) -> AnyElement {
    let tokens = theme_tokens_for(theme);
    div()
        .flex_shrink(0.0)
        .px(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(theme_color(
            tokens,
            "--affine-v2-database-border",
            tokens.border,
        ))
        .bg(theme_color(
            tokens,
            "--affine-v2-layer-background-error",
            tokens.background_secondary,
        ))
        .text_color(theme_color(
            tokens,
            "--affine-v2-toast-iconState-error",
            tokens.primary,
        ))
        .text_size(px(12.0))
        .line_height(px(20.0))
        .child("Duplicated")
        .into_any_element()
}

/// The calendar dots of one date: a journal exists (blue), and a document was created or
/// updated (red). The selected date shows none.
pub(super) fn date_dots(
    date: &str,
    (journal, activity): (bool, bool),
    selected: bool,
    theme: ThemeMode,
) -> Div {
    let tokens = theme_tokens_for(theme);
    let dot = |kind: &str, token: &str| {
        div()
            .snapshot(
                ui::snap_id!("desktop.inspector.journal.dot.{kind}.{date}"),
                None,
            )
            .size(px(4.0))
            .rounded(px(2.0))
            .bg(theme_color(tokens, token, tokens.primary))
    };
    div()
        .flex()
        .justify_center()
        .gap(px(4.0))
        .h(px(4.0))
        .when(!selected && journal, |dots| {
            dots.child(dot("journal", "--affine-v2-calendar-blue"))
        })
        .when(!selected && activity, |dots| {
            dots.child(dot("activity", "--affine-v2-calendar-red"))
        })
}

#[cfg(test)]
mod tests {
    use affine_store::directory::DocMode;
    use ui_tokens::ThemeMode;

    use super::{Activity, Field};
    use crate::DesktopAppState;

    #[test]
    fn documents_of_one_day_list_oldest_first_with_ids_breaking_ties() {
        let day = 20_000;
        let ms = |minutes: i64| day * super::DAY_MS + minutes * 60_000;
        let entry = |id: &str, minutes| (id.to_owned(), ms(minutes), day);
        let entries = vec![
            entry("doc-late", 30),
            entry("doc-b", 10),
            entry("doc-a", 10),
            entry("doc-other-day", 0),
        ];
        let mut activity = Activity {
            key: (String::new(), 0),
            created: entries.clone(),
            updated: entries,
            dates: Default::default(),
        };
        activity.created[3].2 = day + 1;
        activity.updated[3].2 = day + 1;
        for field in [Field::Created, Field::Updated] {
            assert_eq!(activity.on(field, day), ["doc-a", "doc-b", "doc-late"]);
        }
    }

    #[test]
    fn activity_days_follow_the_local_calendar_across_utc_midnight() {
        // (zone, UTC time in ms, local day with the document, a zone that puts it on the day
        // before)
        let cases = [
            // 2026-12-05 00:30 in Tokyo is 2026-12-04 15:30 UTC.
            ("Asia/Tokyo", 1_796_398_200_000, 20_792, "UTC"),
            // 2026-07-15 00:30 and 2026-07-01 00:30 under daylight saving time of `Jn` rules
            // are 23:30 on the day before under standard time alone.
            ("EST5EDT,J60/2,J300/2", 1_784_089_800_000, 20_649, "EST5"),
            ("EST5EDT,J60/2,J305/2", 1_782_880_200_000, 20_635, "EST5"),
        ];
        for (tz, ms, day, earlier) in cases {
            let other = day - 1;
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
            let id = state.store.create_doc("Late note", DocMode::Page, None, ms);
            let zone = super::LocalZone::from_tz(Some(tz));
            let activity = Activity::read(&state.store, |ms| zone.offset_minutes(ms));
            for field in [Field::Created, Field::Updated] {
                assert!(activity.on(field, day).contains(&id), "{tz}");
                assert!(!activity.on(field, other).contains(&id), "{tz}");
            }
            assert!(activity.dates.contains(&super::iso_date(day)), "{tz}");
            assert!(!activity.dates.contains(&super::iso_date(other)), "{tz}");
            let earlier_zone = super::LocalZone::from_tz(Some(earlier));
            let activity = Activity::read(&state.store, |ms| earlier_zone.offset_minutes(ms));
            assert!(
                activity.on(Field::Created, other).contains(&id),
                "{tz} in {earlier}"
            );
        }
    }
}
