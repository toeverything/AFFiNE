//! What the Journal tab of the right sidebar shows under its month calendar: the journals that
//! share the selected date, and the documents created or updated on that date.

use std::{cell::Cell, ops::Range, rc::Rc};

use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    AnyElement, App, Div, ElementId, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::ThemeMode;

use super::{DAY_MS, conflict::conflict_menu, iso_date, parse_day, tz::LocalZone};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette,
    doc_store::DesktopDocStore,
    open_mode::{OpenMode, is_middle_click, link_open_mode, open_route},
    split_view::DesktopRoute,
    theme_color, theme_tokens_for,
    views_extra::{
        PaneLocation,
        docs_explorer::{TrashPrompt, render_trash_prompt},
        normalize_timestamp,
    },
    workbench::{DesktopShellView, page_header::doc_icon::DocFallbackIcon},
};

/// `MAX_CONFLICT_COUNT` of the web panel: more journals of one date fold under a toggle.
const MAX_CONFLICTS: usize = 5;
/// The gap between two document rows.
const ROW_GAP: f32 = 4.0;
/// The distance from the top of one document row to the top of the next: the fixed 30 px row
/// and the gap below it.
const ROW_PITCH: f32 = 30.0 + ROW_GAP;
/// A list of at most this many rows mounts all of them.
const MOUNT_ALL: usize = 24;
/// The rows that a long list mounts above and below the viewport.
const OVERSCAN_ROWS: usize = 4;

type DayIndex = Box<[(i64, Rc<[String]>)]>;

/// The documents outside Trash by local calendar day: the journals of each date, and the
/// documents created or updated on each day.
pub(super) struct Activity {
    /// The workspace and metadata revision that the index comes from. The revision advances on
    /// each change to a journal date, to Trash, to the document list, and to an updated time.
    key: (String, u64),
    created: DayIndex,
    updated: DayIndex,
    journals: DayIndex,
}

/// Groups `(id, time, day)` entries by day. Each day lists its documents oldest first, and IDs
/// break ties.
fn by_day(mut entries: Vec<(String, i64, i64)>) -> DayIndex {
    affine_client::sort_slice_by(&mut entries, |(a, a_ms, a_day), (b, b_ms, b_day)| {
        (a_day, a_ms, a).cmp(&(b_day, b_ms, b))
    });
    let mut days = Vec::new();
    let mut entries = entries.into_iter().peekable();
    while let Some((id, _, day)) = entries.next() {
        let mut ids = vec![id];
        while let Some((id, ..)) = entries.next_if(|entry| entry.2 == day) {
            ids.push(id);
        }
        days.push((day, ids.into()));
    }
    days.into_boxed_slice()
}

fn documents_on(days: &[(i64, Rc<[String]>)], day: i64) -> &[String] {
    days.binary_search_by_key(&day, |(key, _)| *key)
        .map_or(&[][..], |index| days[index].1.as_ref())
}

impl Activity {
    fn key(store: &DesktopDocStore) -> (String, u64) {
        (store.active_workspace().id.clone(), store.derived.meta_rev)
    }

    /// Read the index of `store`. `offset` gives the minutes that the local calendar runs ahead
    /// of UTC at a time.
    pub(super) fn read(store: &DesktopDocStore, offset: impl Fn(i64) -> i32) -> Self {
        let views = store.views();
        let created_at = store.visible_created_dates();
        let local_day = |ms: i64| {
            ms.saturating_add(i64::from(offset(ms)) * 60_000)
                .div_euclid(DAY_MS)
        };
        let (mut created, mut updated, mut journals) = (
            Vec::with_capacity(views.visible.len()),
            Vec::with_capacity(views.visible.len()),
            Vec::with_capacity(views.journals.len()),
        );
        for id in views.visible.iter() {
            let Some(entry) = store.get_doc(id) else {
                continue;
            };
            if let Some(day) = entry.meta.journal_date.as_deref().and_then(parse_day) {
                journals.push((id.clone(), 0, day));
            }
            if let Some(&ms) = created_at.get(id.as_str()) {
                created.push((id.clone(), ms, local_day(ms)));
            }
            if let Some(ms) = normalize_timestamp(entry.meta.updated_at_ms) {
                updated.push((id.clone(), ms, local_day(ms)));
            }
        }
        Self {
            key: Self::key(store),
            created: by_day(created),
            updated: by_day(updated),
            journals: by_day(journals),
        }
    }

    /// The index of the pane, read again only when the workspace or its metadata changed.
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
    fn on(&self, field: Field, day: i64) -> &[String] {
        let days = match field {
            Field::Created => &self.created,
            Field::Updated => &self.updated,
        };
        documents_on(days, day)
    }

    /// The journals of `day` in ID order.
    fn journals_on(&self, day: i64) -> &[String] {
        documents_on(&self.journals, day)
    }

    pub(super) fn has_journal(&self, day: i64) -> bool {
        !self.journals_on(day).is_empty()
    }

    pub(super) fn has_activity(&self, day: i64) -> bool {
        !self.on(Field::Created, day).is_empty() || !self.on(Field::Updated, day).is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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

/// The one scroll container of the Journal tab, which moves the calendar with the lists. The
/// viewport and the list tops come from the last frame that laid them out.
pub(super) struct JournalScroll {
    offset: f32,
    viewport: f32,
    /// The tops of the conflict list and of the activity list in content coordinates.
    tops: [f32; 2],
    /// The date and the tab that the activity list shows.
    shown: Option<(i64, Field)>,
}

impl JournalScroll {
    pub(super) fn keyed(key: ElementId, window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state(key, app, |window, _| Self {
            offset: 0.0,
            viewport: window.viewport_size().height.into(),
            tops: [0.0; 2],
            shown: None,
        })
    }

    /// Record the date and the tab of the activity list. When they change, an offset below the
    /// top of the list moves back to that top, so the new list starts in the viewport.
    fn show(&mut self, day: i64, field: Field) {
        if self.shown.is_some_and(|shown| shown != (day, field)) {
            self.offset = self.offset.min(self.tops[1]);
        }
        self.shown = Some((day, field));
    }
}

/// The scroll container of the Journal tab around `content`.
pub(super) fn scroll_view(
    id: ElementId,
    scroll: &Entity<JournalScroll>,
    content: impl IntoElement,
    app: &App,
) -> impl IntoElement {
    let offset = scroll.read(app).offset;
    let limit = Rc::new(Cell::new(0.0_f32));
    let wheel_limit = Rc::clone(&limit);
    let measured = scroll.clone();
    let measure = canvas(
        move |bounds, window, app| {
            let viewport: f32 = window.content_mask().bounds.size.height.into();
            let max = (f32::from(bounds.size.height) - viewport).max(0.0);
            limit.set(max);
            let state = measured.read(app);
            if state.offset > max || state.viewport != viewport {
                window.defer(app, move |_, app| {
                    measured.update(app, |state, cx| {
                        state.offset = state.offset.min(max);
                        state.viewport = viewport;
                        cx.notify();
                    });
                });
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();
    let wheel = scroll.clone();
    div()
        .id(id)
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .relative()
        .overflow_hidden()
        .on_scroll(move |event, _, app| {
            wheel.update(app, |state, cx| {
                let (_, dy) = wheel_delta(event, 0.0);
                let mut axis = ScrollAxis::new(state.offset, wheel_limit.get());
                if axis.apply(dy) {
                    state.offset = axis.offset;
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        })
        .child(
            div()
                .relative()
                .top(px(-offset))
                .flex_shrink(0.0)
                .w_full()
                .child(content)
                .child(measure),
        )
}

/// The rows of a list of `count` rows at `top` that a viewport of `height` at `offset` shows,
/// with `OVERSCAN_ROWS` more on each side. A viewport below the end shows the last rows.
fn visible_rows(count: usize, top: f32, offset: f32, height: f32) -> Range<usize> {
    if count <= MOUNT_ALL {
        return 0..count;
    }
    // The casts take NaN and negative values to zero.
    let first = ((offset - top) / ROW_PITCH).floor() as usize;
    let end = ((offset + height - top) / ROW_PITCH).ceil() as usize;
    let shown = end.saturating_sub(first).max(1);
    let first = first.min(count.saturating_sub(shown));
    first.saturating_sub(OVERSCAN_ROWS)
        ..first
            .saturating_add(shown)
            .saturating_add(OVERSCAN_ROWS)
            .min(count)
}

/// The space of `rows` rows that a list does not mount, less the list gap beside it.
fn spacer(rows: usize) -> Option<Div> {
    (rows > 0).then(|| {
        div()
            .flex_shrink(0.0)
            .h(px(rows as f32 * ROW_PITCH - ROW_GAP))
    })
}

/// Records the top of list `list` (`0` for the conflicts, `1` for the activity) in content
/// coordinates.
fn list_top(scroll: &Entity<JournalScroll>, list: usize, offset: f32) -> impl IntoElement {
    let scroll = scroll.clone();
    canvas(
        move |bounds, window, app| {
            let viewport_top = f32::from(window.content_mask().bounds.origin.y);
            let top = f32::from(bounds.origin.y) - viewport_top + offset;
            if (scroll.read(app).tops[list] - top).abs() > 0.5 {
                window.defer(app, move |_, app| {
                    scroll.update(app, |state, cx| {
                        state.tops[list] = top;
                        cx.notify();
                    });
                });
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

pub(super) fn journal_panel(
    day: i64,
    activity: &Activity,
    shell: &Entity<DesktopShellView>,
    location: &PaneLocation,
    scroll: &Entity<JournalScroll>,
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
    let (field, show_all_conflicts) = {
        let panel = state.read(app);
        (panel.field, panel.show_all_conflicts)
    };
    scroll.update(app, |scroll, _| scroll.show(day, field));
    let JournalScroll {
        offset,
        viewport,
        tops: [conflicts_top, items_top],
        ..
    } = *scroll.read(app);
    let view = shell.read(app);
    let theme = view.state.theme;
    let locale = view.state.locale();
    let journals = activity.journals_on(day);
    let current = view
        .state
        .split
        .active()
        .active_route()
        .doc_id()
        .map(str::to_owned);
    let mut root = div().flex().flex_col().gap(px(16.0)).w_full();
    if journals.len() > 1 {
        let shown = if show_all_conflicts {
            journals.len()
        } else {
            journals.len().min(MAX_CONFLICTS)
        };
        let more = journals.len() - shown;
        let rows = visible_rows(shown, conflicts_top, offset, viewport);
        let mut block = div()
            .snapshot(
                ui::snap_id!("desktop.inspector.journal.conflict"),
                Some(ui::snap_id!("desktop.inspector")),
            )
            .flex()
            .flex_col()
            .gap(px(ROW_GAP))
            .children(spacer(rows.start));
        let date = iso_date(day);
        for id in &journals[rows.clone()] {
            block = block.child(
                doc_item(
                    id,
                    "conflict.item",
                    current.as_deref() == Some(id.as_str()),
                    (shell, location),
                    palette,
                    app,
                )
                .child(duplicate_tag(theme, Key::ShellJournalDuplicated.t(locale)))
                .child(conflict_menu(
                    (id, &date),
                    (shell, location),
                    &prompt,
                    palette,
                    window,
                    app,
                )),
            );
        }
        block = block.children(spacer(shown - rows.end));
        if more > 0 {
            block = block.child(
                div()
                    .id("journal-conflict-more")
                    .snapshot(
                        ui::snap_id!("desktop.inspector.journal.conflict.more"),
                        Some(ui::snap_id!("desktop.inspector.journal.conflict")),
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
                    .child(affine_i18n::shell_journal_more_articles(
                        locale,
                        more as u64,
                    ))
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
        root = root.child(
            div()
                .relative()
                .child(block)
                .child(list_top(scroll, 0, offset)),
        );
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
                Some(ui::snap_id!("desktop.inspector")),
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
        Field::Created => created,
        Field::Updated => updated,
    };
    let rows = visible_rows(list.len(), items_top, offset, viewport);
    let mut items = div()
        .flex()
        .flex_col()
        .gap(px(ROW_GAP))
        .children(spacer(rows.start));
    if list.is_empty() {
        items = items.child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.inspector.journal.activity.empty"),
                    Some(ui::snap_id!("desktop.inspector")),
                )
                .flex()
                .justify_center()
                .px(px(24.0))
                .py(px(32.0))
                .text_size(px(15.0))
                .line_height(px(24.0))
                .text_color(palette.text_secondary)
                .child(match field {
                    Field::Created => Key::ShellJournalCreatedEmpty.t(locale),
                    Field::Updated => Key::ShellJournalUpdatedEmpty.t(locale),
                }),
        );
    }
    for id in &list[rows.clone()] {
        items = items.child(doc_item(
            id,
            "activity",
            false,
            (shell, location),
            palette,
            app,
        ));
    }
    items = items.children(spacer(list.len() - rows.end));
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
                    .child(tab(
                        Field::Created,
                        Key::ShellJournalCreated.t(locale),
                        created.len(),
                    ))
                    .child(tab(
                        Field::Updated,
                        Key::ShellJournalUpdated.t(locale),
                        updated.len(),
                    )),
            )
            .child(
                div()
                    .relative()
                    .child(items)
                    .child(list_top(scroll, 1, offset)),
            ),
    );
    root = root.child(super::template_setting::render_journal_template_setting(
        shell, location, palette, window, app,
    ));
    if let Some(prompt) =
        render_trash_prompt(&prompt, shell, (palette, theme), window, app, |_, _| {})
    {
        root = root.child(prompt);
    }
    root
}

/// The `PageItem` row of the web panel, a `WorkbenchLink`: a click opens the document as
/// `link_open_mode` tells, and a middle click in a background tab.
fn doc_item(
    id: &str,
    kind: &str,
    current: bool,
    (shell, location): (&Entity<DesktopShellView>, &PaneLocation),
    palette: DesktopPalette,
    app: &App,
) -> ui::Stateful<Div> {
    let state = &shell.read(app).state;
    let icon = state.store.get_doc(id).map_or(DOC_ICON_SVG, |entry| {
        DocFallbackIcon::from_doc(&entry.meta, &state.today_date).icon_svg()
    });
    let title = state.route_title(&DesktopRoute::Doc(id.to_owned()));
    let open = {
        let shell = shell.clone();
        let location = location.clone();
        let route = DesktopRoute::Doc(id.to_owned());
        move |mode: OpenMode, app: &mut App| {
            shell.update(app, |shell, cx| {
                let Some(pane) = location.pane_index(shell) else {
                    return;
                };
                shell.state.split.focus_pane(pane);
                open_route(shell, &route, mode, cx);
                cx.notify();
            });
        }
    };
    let open = Rc::new(open);
    let aux_open = Rc::clone(&open);
    let label = if current {
        palette.accent
    } else {
        palette.text_primary
    };
    let mut row = div()
        .id(SharedString::from(format!("journal-{kind}-{id}")))
        .snapshot(
            ui::snap_id!("desktop.inspector.journal.{kind}.{id}"),
            Some(ui::snap_id!("desktop.inspector")),
        )
        .snapshot_text(title.clone())
        .flex()
        .items_center()
        .gap(px(8.0))
        .flex_shrink(0.0)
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
        .on_click(move |event, window, app| open(link_open_mode(event, window), app));
    row.interactivity().on_aux_click(move |event, _, app| {
        if is_middle_click(event) {
            app.stop_propagation();
            aux_open(OpenMode::NewTab, app);
        }
    });
    row
}

/// The red `Duplicated` tag beside each journal of a date that has more than one.
pub(crate) fn duplicate_tag(theme: ThemeMode, label: &str) -> AnyElement {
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
        .child(label.to_owned())
        .into_any_element()
}

/// The calendar dots of one date: a journal exists (blue), and a document was created or
/// updated (red). The selected date shows none.
pub(super) fn date_dots(
    day: i64,
    (journal, activity): (bool, bool),
    selected: bool,
    theme: ThemeMode,
) -> Div {
    let tokens = theme_tokens_for(theme);
    let dot = |kind: &str, token: &str| {
        div()
            .snapshot(
                ui::snap_id!("desktop.inspector.journal.dot.{kind}.{}", iso_date(day)),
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

    use ui::{
        Modifiers, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px,
    };

    use super::{Activity, Field, JournalScroll, MOUNT_ALL, ROW_PITCH, by_day, visible_rows};
    use crate::{DesktopAppState, split_view::DesktopRoute};

    #[test]
    fn a_thousand_documents_of_one_day_mount_rows_near_the_viewport_and_follow_scroll_and_trash() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.navigate_active_pane(DesktopRoute::AllDocs);
        // Noon UTC stays on the same local day in each zone within 11 hours of UTC.
        let noon = super::parse_day("2026-12-02").unwrap() * super::DAY_MS + 43_200_000;
        let ids: Vec<String> = (0..1_000)
            .map(|n| {
                (state.store).create_doc(format!("Note {n:04}"), DocMode::Page, None, noon + n)
            })
            .collect();
        let shell = super::super::tests::TestShell::open(state, 1280);
        shell.click("desktop.topbar.inspector_toggle");
        shell.click("desktop.inspector.tab.journal");
        let row = |id: &str| format!("desktop.inspector.journal.activity.{id}");
        let mounted = || {
            let frame = shell.frame();
            let count = |prefix: &str| {
                (frame.elements.values())
                    .filter(|el| el.local_id().starts_with(prefix))
                    .count()
            };
            let rows: Vec<usize> = ids
                .iter()
                .enumerate()
                .filter_map(|(index, id)| frame.elements.contains_key(&row(id)).then_some(index))
                .collect();
            let all_rows = count("desktop.inspector.journal.activity.");
            let days = count("desktop.inspector.journal.day.");
            (frame, rows, all_rows, days)
        };
        // The list starts below the calendar, so the calendar days and the rows share the
        // viewport.
        let (frame, rows, all_rows, days) = mounted();
        assert_eq!(rows.first(), Some(&0), "{rows:?}");
        assert!(all_rows + days <= 68, "{all_rows} rows and {days} days");
        let first = frame.elements[&row(&ids[0])].bounds;
        shell
            .window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(first.x + 10.0), px(first.y + 10.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-2_000.0))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        // A viewport full of rows mounts them and the overscan rows on each side.
        let (_, rows, all_rows, _) = mounted();
        assert!(all_rows <= 40, "{all_rows} rows");
        assert!(rows.first().is_some_and(|&first| first >= 30), "{rows:?}");
        assert!(
            rows.windows(2).all(|pair| pair[1] == pair[0] + 1),
            "{rows:?}"
        );

        let trashed = ids[rows[rows.len() / 2]].clone();
        shell.state(|state| assert!(state.store.trash_doc(&trashed, noon + 2_000)));
        assert!(!shell.frame().elements.contains_key(&row(&trashed)));
        let journal = ids[rows[0]].clone();
        assert!(
            !shell
                .frame()
                .elements
                .contains_key("desktop.inspector.journal.conflict")
        );
        shell.state(|state| {
            state
                .store
                .docs
                .get_mut(&journal)
                .unwrap()
                .meta
                .journal_date = Some("2026-12-02".into());
            state.store.touch_meta();
        });
        let item = format!("desktop.inspector.journal.conflict.item.{journal}");
        assert!(shell.frame().elements.contains_key(&item));
    }

    #[test]
    fn a_new_date_or_tab_moves_an_offset_inside_the_list_back_to_its_top() {
        let mut scroll = JournalScroll {
            offset: 2_000.0,
            viewport: 600.0,
            tops: [0.0, 350.0],
            shown: None,
        };
        // (offset before, date, tab, offset after)
        let steps = [
            (2_000.0, 1, Field::Created, 2_000.0),
            (2_000.0, 1, Field::Created, 2_000.0),
            (2_000.0, 1, Field::Updated, 350.0),
            (100.0, 2, Field::Updated, 100.0),
            (900.0, 2, Field::Updated, 900.0),
            (900.0, 3, Field::Updated, 350.0),
        ];
        for (before, day, field, after) in steps {
            scroll.offset = before;
            scroll.show(day, field);
            assert_eq!(scroll.offset, after, "{day} {field:?}");
        }
    }

    #[test]
    fn documents_of_one_day_list_oldest_first_with_ids_breaking_ties() {
        let day = 20_000;
        let ms = |minutes: i64| day * super::DAY_MS + minutes * 60_000;
        let entry = |id: &str, minutes, day| (id.to_owned(), ms(minutes), day);
        let days = by_day(vec![
            entry("doc-late", 30, day),
            entry("doc-b", 10, day),
            entry("doc-other-day", 0, day + 1),
            entry("doc-a", 10, day),
        ]);
        assert_eq!(
            super::documents_on(&days, day),
            ["doc-a", "doc-b", "doc-late"]
        );
        assert_eq!(super::documents_on(&days, day + 1), ["doc-other-day"]);
        assert_eq!(days.len(), 2);
    }

    #[test]
    fn visible_rows_cover_the_viewport_with_overscan_and_mount_short_lists_whole() {
        let rows = |count, top, offset| visible_rows(count, top, offset, 10.0 * ROW_PITCH);
        // (row count, list top, offset, mounted rows)
        let cases = [
            (0, 0.0, 0.0, 0..0),
            (MOUNT_ALL, 300.0, 5_000.0, 0..MOUNT_ALL),
            (1_000, 300.0, 0.0, 0..6),
            (1_000, 300.0, 300.0 + 100.0 * ROW_PITCH, 96..114),
            (1_000, 300.0, 300.0 + 100.5 * ROW_PITCH, 96..115),
            (1_000, 300.0, 1.0e6, 985..1_000),
            (1_000, 300.0, f32::NAN, 0..5),
        ];
        for (count, top, offset, expected) in cases {
            assert_eq!(
                rows(count, top, offset),
                expected,
                "{count} rows at {offset}"
            );
        }
    }

    #[test]
    fn activity_index_follows_journal_dates_trash_and_times_of_each_revision() {
        let zone = super::LocalZone::from_tz(Some("UTC"));
        let read =
            |state: &DesktopAppState| Activity::read(&state.store, |ms| zone.offset_minutes(ms));
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
        let day = super::parse_day("2026-12-05").unwrap();
        let ms = day * super::DAY_MS + 3_600_000;
        let id = state.store.create_doc("Note", DocMode::Page, None, ms);
        let before = Activity::key(&state.store);
        let activity = read(&state);
        assert!(activity.on(Field::Created, day).contains(&id));
        assert!(!activity.journals_on(day + 1).contains(&id));

        state.store.docs.get_mut(&id).unwrap().meta.journal_date = Some("2026-12-06".into());
        state.store.touch_meta();
        let journal = Activity::key(&state.store);
        assert_ne!(journal, before);
        let activity = read(&state);
        assert!(activity.journals_on(day + 1).contains(&id));
        assert!(activity.has_journal(day + 1));

        assert!(state.store.trash_doc(&id, ms + 1));
        assert_ne!(Activity::key(&state.store), journal);
        let activity = read(&state);
        assert!(!activity.journals_on(day + 1).contains(&id));
        for field in [Field::Created, Field::Updated] {
            assert!(!activity.on(field, day).contains(&id));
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
            let earlier_zone = super::LocalZone::from_tz(Some(earlier));
            let activity = Activity::read(&state.store, |ms| earlier_zone.offset_minutes(ms));
            assert!(
                activity.on(Field::Created, other).contains(&id),
                "{tz} in {earlier}"
            );
        }
    }

    #[test]
    fn activity_read_matches_directory_query_and_reuses_created_dates_across_meta_revs() {
        use std::{collections::HashMap, sync::Arc};

        use affine_store::directory::{DocId, DocQuery};

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09");
        state.store.switch_workspace(1);
        let day0 = super::parse_day("2026-12-07").unwrap();
        let day1 = super::parse_day("2026-12-08").unwrap();
        let day2 = super::parse_day("2026-12-09").unwrap();
        let noon = |day: i64| day * super::DAY_MS + 43_200_000;

        let d1 = state
            .store
            .create_doc("First", DocMode::Page, None, noon(day0) + 10);
        let d2 = state
            .store
            .create_doc("Second", DocMode::Edgeless, None, noon(day0) + 10);
        let d3 = state
            .store
            .create_doc("Journal", DocMode::Page, None, noon(day1) + 5);
        let trashed = state
            .store
            .create_doc("Trashed", DocMode::Page, None, noon(day2));
        state.store.docs.get_mut(&d2).unwrap().meta.updated_at_ms = noon(day2) + 50;
        state.store.docs.get_mut(&d3).unwrap().meta.journal_date = Some("2026-12-08".into());
        assert!(state.store.trash_doc(&trashed, noon(day2) + 100));
        state.store.touch_meta();

        let zone = super::LocalZone::from_tz(Some("UTC"));
        let offset = |ms: i64| zone.offset_minutes(ms);
        let actual = Activity::read(&state.store, offset);

        // Reference computation matching the legacy `directory.query_docs` implementation.
        let ref_created_at: HashMap<DocId, i64> = state
            .store
            .directory
            .query_docs(&DocQuery::default(), None)
            .unwrap()
            .entries
            .into_iter()
            .filter_map(|e| Some((e.id, super::normalize_timestamp(e.create_date_ms)?)))
            .collect();
        let local_day = |ms: i64| {
            ms.saturating_add(i64::from(offset(ms)) * 60_000)
                .div_euclid(super::DAY_MS)
        };
        let (mut ref_created, mut ref_updated, mut ref_journals) =
            (Vec::new(), Vec::new(), Vec::new());
        for entry in state.store.docs.values().filter(|e| !e.meta.trashed) {
            let id = &entry.meta.id;
            if let Some(day) = entry
                .meta
                .journal_date
                .as_deref()
                .and_then(super::parse_day)
            {
                ref_journals.push((id.clone(), 0, day));
            }
            if let Some(&ms) = DocId::new(id.as_str())
                .ok()
                .and_then(|doc| ref_created_at.get(&doc))
            {
                ref_created.push((id.clone(), ms, local_day(ms)));
            }
            if let Some(ms) = super::normalize_timestamp(entry.meta.updated_at_ms) {
                ref_updated.push((id.clone(), ms, local_day(ms)));
            }
        }
        assert_eq!(actual.created, by_day(ref_created));
        assert_eq!(actual.updated, by_day(ref_updated));
        assert_eq!(actual.journals, by_day(ref_journals));

        // Meta-only edits reuse the cached created_dates map by pointer without rescanning root.
        let cached_before = state.store.visible_created_dates();
        state.store.docs.get_mut(&d1).unwrap().meta.journal_date = Some("2026-12-09".into());
        state.store.touch_meta();
        let updated = Activity::read(&state.store, offset);
        let cached_after = state.store.visible_created_dates();
        assert!(Arc::ptr_eq(&cached_before, &cached_after));
        assert_eq!(updated.journals_on(day2), &[d1]);

        // Creating a new doc advances root revision and invalidates cached created_dates.
        let d4 = state
            .store
            .create_doc("Fourth", DocMode::Page, None, noon(day2) + 200);
        let cached_new = state.store.visible_created_dates();
        assert!(!Arc::ptr_eq(&cached_before, &cached_new));
        let refreshed = Activity::read(&state.store, offset);
        assert!(refreshed.on(Field::Created, day2).contains(&d4));
    }

    #[test]
    fn in_place_directory_replacement_with_matching_root_revision_invalidates_created_dates() {
        use std::sync::Arc;

        use affine_store::{
            directory::{CreateDocId, CreateDocRequest, DocId, WorkspaceDirectory},
            workspace_db::WorkspaceDb,
        };

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09");
        state.store.switch_workspace(1);
        let workspace_id = state.store.active_workspace().id.clone();
        let day = super::parse_day("2026-12-09").unwrap();
        let noon = day * super::DAY_MS + 43_200_000;
        let zone = super::LocalZone::from_tz(Some("UTC"));
        let offset = |ms: i64| zone.offset_minutes(ms);

        // Snapshot a root with one page and reopen via `from_root_update_v1` so `revision() == 1`.
        let seed_id = state
            .store
            .create_doc("Seed", DocMode::Page, None, noon + 1);
        let base_update = state
            .store
            .directory
            .db()
            .root()
            .encode_update_v1()
            .unwrap();
        let base_db = WorkspaceDb::from_root_update_v1(
            &workspace_id,
            affine_store::LOCAL_USER_ID,
            10,
            &base_update,
            &[],
        )
        .unwrap();
        assert_eq!(base_db.root().revision(), 1);
        state.store.directory = WorkspaceDirectory::new(base_db);
        state.store.load_navigation();
        state.store.touch_meta();

        let mut prev_cached = state.store.visible_created_dates();
        assert!(prev_cached.contains_key(&seed_id));

        // Build a replacement directory from a v1 snapshot containing an extra page (same
        // workspace_id and `root.revision() == 1`), and verify both invalidation entry points.
        for (idx, (doc_id, use_folders_changed)) in
            [("remote-doc-nav", false), ("remote-doc-folder", true)]
                .into_iter()
                .enumerate()
        {
            let created_ms = noon + 100 + idx as i64;
            let mut source_dir = WorkspaceDirectory::new(
                WorkspaceDb::from_root_update_v1(
                    &workspace_id,
                    affine_store::LOCAL_USER_ID,
                    20 + idx as u64,
                    &base_update,
                    &[],
                )
                .unwrap(),
            );
            source_dir
                .create_doc(CreateDocRequest {
                    id: CreateDocId::explicit(DocId::new(doc_id).unwrap()),
                    title: format!("Remote {idx}"),
                    mode: DocMode::Page,
                    now_ms: created_ms,
                })
                .unwrap();
            let next_update = source_dir.db().root().encode_update_v1().unwrap();
            let replacement = WorkspaceDirectory::new(
                WorkspaceDb::from_root_update_v1(
                    &workspace_id,
                    affine_store::LOCAL_USER_ID,
                    30 + idx as u64,
                    &next_update,
                    &[],
                )
                .unwrap(),
            );
            assert_eq!(replacement.db().root().revision(), 1);

            let template_doc =
                state
                    .store
                    .create_doc(format!("Remote {idx}"), DocMode::Page, None, created_ms);
            let mut entry = state.store.docs.remove(&template_doc).unwrap();
            entry.meta.id = doc_id.to_owned();
            state.store.docs.insert(doc_id.to_owned(), entry);

            // Swap `store.directory` in place while `derived.created_dates` is still cached at
            // `(workspace_id, 1)`, then verify the invalidation entry point clears it.
            state.store.directory = replacement;
            assert!(Arc::ptr_eq(
                &prev_cached,
                &state.store.visible_created_dates()
            ));
            if use_folders_changed {
                state.store.folders_changed();
            } else {
                state.store.load_navigation();
                state.store.touch_meta();
            }

            let next_cached = state.store.visible_created_dates();
            assert!(
                !Arc::ptr_eq(&prev_cached, &next_cached),
                "cache must invalidate on {doc_id}"
            );
            let activity = Activity::read(&state.store, offset);
            assert!(
                activity
                    .on(Field::Created, day)
                    .iter()
                    .any(|id| id == doc_id),
                "Activity::read must include {doc_id}"
            );
            prev_cached = next_cached;
        }
    }
}
