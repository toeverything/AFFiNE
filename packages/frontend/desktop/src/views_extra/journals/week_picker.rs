use affine_i18n::Key;
use ui::{
    App, ClickEvent, Context, Div, ElementId, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, SnapshotId, Stateful, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, px, svg,
};
use ui_tokens::icons;

use super::{
    PaneLocation, date_label, day_button, iso_date, journal_action, parse_day, week_start, weekday,
};
use crate::{
    DesktopFlexExt, DesktopPalette, locale_format::journal_week_weekday_label,
    workbench::DesktopShellView,
};

impl DesktopShellView {
    /// Estimated outer width of the journal `Today` button for topbar layout budgeting.
    pub(crate) fn journal_today_width(
        locale: ui_i18n::Locale,
        compact: bool,
        placeholder: bool,
    ) -> f32 {
        let pad = 2.0 * today_horizontal_pad(compact, placeholder);
        let text_width: f32 = Key::ShellJournalToday
            .t(locale)
            .chars()
            .map(|ch| if ch.is_ascii() { 7.0 } else { 13.0 })
            .sum();
        (text_width + pad + 4.0)
            .ceil()
            .max(if compact { 44.0 } else { 52.0 })
    }

    pub(crate) fn journal_week_picker(
        pane_idx: usize,
        width: f32,
        split_visible: bool,
        palette: DesktopPalette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .min_w_0()
            .flex()
            .items_center()
            .justify_center()
            // In split view, keep equal gaps after the layout snap and clear the 15 px indicator center.
            .when(split_visible, |el| el.pt(px(2.0)))
            .overflow_hidden()
            .child(ui::ViewElement::new(WeekPickerView {
                pane_idx,
                width,
                split_visible,
                palette,
                shell: cx.entity(),
            }))
    }

    pub(crate) fn journal_today_button(
        &self,
        pane_idx: usize,
        compact: bool,
        placeholder: bool,
        palette: DesktopPalette,
        cx: &Context<Self>,
    ) -> ui::AnyElement {
        let Some(location) = PaneLocation::read(self, pane_idx) else {
            return div().into_any_element();
        };

        let label = Key::ShellJournalToday.t(self.state.locale());
        let enabled = placeholder
            || self.can_create_doc_in_workspace()
            || self.state.journal_doc_id(&self.state.today_date).is_some();
        let tokens = crate::theme_tokens_for(self.state.theme);
        let bg = crate::theme_color(
            tokens,
            "--affine-v2-button-secondary",
            tokens.background_primary,
        );
        let border = crate::theme_color(
            tokens,
            "--affine-v2-layer-insideBorder-blackBorder",
            tokens.border,
        );
        let horizontal_pad = today_horizontal_pad(compact, placeholder);
        let button = div()
            .id(("calendar-week-today", pane_idx))
            .snapshot(
                if pane_idx == 0 {
                    ui::snap_id!("desktop.topbar.today")
                } else {
                    ui::snap_id!("desktop.pane.{pane_idx}.topbar.today")
                },
                None,
            )
            .snapshot_text(label)
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .justify_center()
            .h(px(if placeholder { 28.0 } else { 32.0 }))
            .px(px(horizontal_pad))
            .rounded(px(8.0))
            .bg(bg)
            .border_1()
            .border_color(border)
            .text_size(px(12.0))
            .line_height(px(20.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_primary)
            .child(label);
        if enabled {
            let shell = cx.entity();
            button
                .tab_stop(true)
                .cursor_pointer()
                .hover(move |style| style.bg(bg.blend(palette.hover_overlay)))
                .focus_visible(move |style| style.border_color(palette.accent))
                .block_mouse_except_scroll()
                .on_click({
                    let shell = shell.clone();
                    let location = location.clone();
                    move |_, _, app| {
                        shell.update(app, |shell, cx| {
                            if let Some(pane) = location.pane_index(shell) {
                                shell.sync_editors(cx);
                                shell.state.split.focus_pane(pane);
                                if placeholder {
                                    let today = shell.state.today_date.clone();
                                    shell.state.select_journal_date(&today);
                                } else if shell.can_create_doc_in_workspace()
                                    || shell
                                        .state
                                        .journal_doc_id(&shell.state.today_date)
                                        .is_some()
                                {
                                    shell.state.replace_with_today_journal();
                                }
                                cx.notify();
                            }
                        });
                    }
                })
                .into_any_element()
        } else {
            button.opacity(0.5).into_any_element()
        }
    }
}

fn today_horizontal_pad(compact: bool, placeholder: bool) -> f32 {
    match (compact, placeholder) {
        (true, _) => 4.0,
        (_, true) => 12.0,
        _ => 8.0,
    }
}

struct WeekPickerView {
    pane_idx: usize,
    width: f32,
    split_visible: bool,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

impl RenderOnce for WeekPickerView {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell = self.shell.read(app);
        let runtime_prefix = if self.pane_idx == 0 {
            String::from("journal-week-topbar")
        } else {
            format!("journal-week-pane-{}-topbar", self.pane_idx)
        };
        let Some(location) = PaneLocation::read(shell, self.pane_idx) else {
            return div().into_any_element();
        };
        let pane = &shell.state.split.panes[self.pane_idx];
        let Some(today) = parse_day(&shell.state.today_date) else {
            return div().into_any_element();
        };
        let selected = parse_day(shell.state.journal_date(pane)).unwrap_or(today);
        let key: SharedString = format!(
            "{}.{selected}.{}",
            location.key(&runtime_prefix),
            pane.journal_week_reset_rev
        )
        .into();
        let cursor = window.use_keyed_state(key, app, |_, _| selected);
        let day = *cursor.read(app);
        let shell = self.shell.read(app);
        let palette = self.palette;
        let locale = shell.state.locale();
        let tokens = crate::theme_tokens_for(shell.state.theme);
        let icon_color =
            crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_secondary);
        let picker_width = self.width.clamp(0.0, 800.0);
        let gap = if picker_width >= 160.0 { 4.0 } else { 2.0 };
        // Web shows the arrows as 24 px plain icon buttons (20 px icon + 2 px padding).
        // Only a picker too narrow for them and one day cell scales them down.
        let arrow_width = if picker_width >= 48.0 + 2.0 * gap + 30.0 {
            24.0
        } else {
            ((picker_width - 2.0 * gap - 20.0) / 2.0)
                .floor()
                .clamp(14.0, 24.0)
        };
        let icon_size = if arrow_width >= 24.0 { 20.0 } else { 16.0 };
        let content_width = (picker_width - 2.0 * arrow_width - 2.0 * gap).max(0.0);
        let count = ((content_width / (30.0 + gap)).floor() as i64).clamp(1, 7);
        let dense = content_width < 300.0;
        let cell_width = ((content_width - (count - 1) as f32 * gap) / count as f32)
            .floor()
            .clamp(1.0, 130.0);
        let cell_px = if cell_width >= 30.0 { 4.0 } else { 0.0 };
        let start = week_start(day);
        let first = (day - count / 2).clamp(start, start + 7 - count);
        let browse_step = |direction: i64| {
            if count == 7 {
                day + 7 * direction
            } else if direction < 0 && first == start {
                start - count + count / 2
            } else if direction > 0 && first + count == start + 7 {
                start + 7 + count / 2
            } else {
                (day + count * direction).clamp(start, start + 6)
            }
        };
        let select = |target| {
            journal_action(&self.shell, &location, move |state| {
                state.select_journal_date(&iso_date(target))
            })
        };
        let browse = |target| {
            let cursor = cursor.clone();
            move |_: &ClickEvent, _: &mut Window, app: &mut App| {
                cursor.update(app, |cursor, cx| {
                    *cursor = target;
                    cx.notify();
                });
            }
        };
        let week_arrow = |id: ElementId, snapshot: SnapshotId, icon: icons::IconDef| {
            div()
                .id(id)
                .snapshot(snapshot, None)
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .w(px(arrow_width))
                .h(px(24.0))
                .rounded(px(4.0))
                .tab_stop(true)
                .cursor_pointer()
                .hover(move |style| style.bg(palette.hover_overlay))
                .focus_visible(move |style| style.border_1().border_color(palette.accent))
                .child(
                    svg()
                        .data(icon.svg.as_bytes())
                        .size(px(icon_size))
                        .text_color(icon_color),
                )
        };
        div()
            .id(("calendar-week", self.pane_idx))
            .snapshot(
                if self.pane_idx == 0 {
                    ui::snap_id!("desktop.topbar.journal_week")
                } else {
                    ui::snap_id!("desktop.pane.{}.topbar.journal_week", self.pane_idx)
                },
                None,
            )
            .flex()
            .items_center()
            .gap(px(gap))
            .child(
                week_arrow(
                    "calendar-back".into(),
                    if self.pane_idx == 0 {
                        ui::snap_id!("desktop.topbar.journal_previous")
                    } else {
                        ui::snap_id!("desktop.pane.{}.topbar.journal_previous", self.pane_idx)
                    },
                    icons::ARROW_LEFT_SMALL,
                )
                .block_mouse_except_scroll()
                .on_click(browse(browse_step(-1))),
            )
            .children((first..first + count).map(|target| {
                let label = journal_week_weekday_label(locale, weekday(target), dense);
                week_day_button(
                    if self.pane_idx == 0 {
                        ui::snap_id!("desktop.topbar.day.{}", iso_date(target))
                    } else {
                        ui::snap_id!(
                            "desktop.pane.{}.topbar.day.{}",
                            self.pane_idx,
                            iso_date(target)
                        )
                    },
                    target,
                    selected,
                    today,
                    label,
                    cell_width,
                    cell_px,
                    self.split_visible,
                    palette,
                )
                .block_mouse_except_scroll()
                .on_click(select(target))
            }))
            .child(
                week_arrow(
                    "calendar-forward".into(),
                    if self.pane_idx == 0 {
                        ui::snap_id!("desktop.topbar.journal_next")
                    } else {
                        ui::snap_id!("desktop.pane.{}.topbar.journal_next", self.pane_idx)
                    },
                    icons::ARROW_RIGHT_SMALL,
                )
                .block_mouse_except_scroll()
                .on_click(browse(browse_step(1))),
            )
            .into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn week_day_button(
    snapshot: SnapshotId,
    day: i64,
    selected: i64,
    today: i64,
    weekday_label: &'static str,
    width: f32,
    horizontal_pad: f32,
    split_visible: bool,
    palette: DesktopPalette,
) -> Stateful<Div> {
    let date = date_label(day);
    let (week_color, date_color) = if day == selected {
        (ui::white(), ui::white())
    } else if day == today {
        (palette.accent, palette.accent)
    } else {
        (palette.text_secondary, palette.text_primary)
    };
    let (cell_h, pad_top, date_h) = if split_visible {
        (36.0, 1.0, 18.0)
    } else {
        (39.0, 2.0, 20.0)
    };
    day_button(snapshot, day, selected, today, true, palette)
        .snapshot_text(format!("{weekday_label} {date}"))
        .flex_shrink(0.0)
        .w(px(width))
        .h(px(cell_h))
        .pt(px(pad_top))
        .pb(px(1.0))
        .px(px(horizontal_pad))
        .rounded(px(4.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .child(
            div()
                .h(px(16.0))
                .line_height(px(16.0))
                .text_color(week_color)
                .child(weekday_label),
        )
        .child(
            div()
                .h(px(date_h))
                .line_height(px(date_h))
                .text_color(date_color)
                .child(date),
        )
}

#[cfg(test)]
mod tests {
    use ui::{PlatformWindow, px, size};
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, split_view::DesktopRoute, views_extra::journals::tests::TestShell,
    };

    const TODAY: &str = "2026-12-02";

    #[test]
    fn journal_week_bar_expands_up_to_800px_switches_dense_weekdays_and_places_today_button() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        state.store.set_doc_is_template("doc-journal-today", true);
        state.navigate_active_pane(DesktopRoute::Doc("doc-journal-today".into()));
        let shell = TestShell::open(state, 1600);
        let wide = shell.frame();
        let week = wide.elements["desktop.topbar.journal_week"].bounds;
        let template = wide.elements["desktop.topbar.template_badge"].bounds;
        let today = wide.elements["desktop.topbar.today"].bounds;
        let more = wide.elements["desktop.topbar.more"].bounds;
        assert!(
            week.width > 500.0 && week.width <= 800.0,
            "wide week bar should expand up to 800 px, got {week:?}"
        );
        assert_eq!(week.height, 39.0);
        assert_eq!(today.height, 32.0);
        assert!(week.right() <= template.x + 0.5);
        assert!(template.right() <= today.x + 0.5);
        assert!(today.right() <= more.x + 0.5);
        assert_eq!(
            wide.elements["desktop.topbar.day.2026-12-02"]
                .text
                .as_deref(),
            Some("Wed 2")
        );

        // Narrowing the pane below 300 px of week content switches to one-letter weekday labels.
        let mut window = shell.window.clone();
        PlatformWindow::resize(&mut window, size(px(480.0), px(800.0)));
        let narrow = shell.frame();
        assert_eq!(
            narrow.elements["desktop.topbar.day.2026-12-02"]
                .text
                .as_deref(),
            Some("W 2")
        );

        // On the Journals placeholder route, Today hides on today and shows on other dates.
        let mut placeholder_state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        placeholder_state.store.docs.remove("doc-journal-today");
        placeholder_state.select_journal_date(TODAY);
        let placeholder_shell = TestShell::open(placeholder_state, 1280);
        let on_today = placeholder_shell.frame();
        let placeholder_week = on_today.elements["desktop.topbar.journal_week"].bounds;
        assert!(
            placeholder_week.width > 700.0 && placeholder_week.width <= 800.0,
            "placeholder week bar should expand up to 800 px, got {placeholder_week:?}"
        );
        assert!(!on_today.elements.contains_key("desktop.topbar.today"));

        placeholder_shell.click("desktop.topbar.day.2026-12-01");
        let on_yesterday = placeholder_shell.frame();
        let placeholder_today = &on_yesterday.elements["desktop.topbar.today"];
        assert!(placeholder_today.interactive);
        assert_eq!(placeholder_today.bounds.height, 28.0);
        assert_eq!(placeholder_today.text.as_deref(), Some("Today"));
        let yesterday_week = on_yesterday.elements["desktop.topbar.journal_week"].bounds;
        let today_center = placeholder_week.x + placeholder_week.width * 0.5;
        let yesterday_center = yesterday_week.x + yesterday_week.width * 0.5;
        assert!(
            (today_center - yesterday_center).abs() <= 0.5,
            "wide placeholder week bar shifted horizontally: {placeholder_week:?} vs {yesterday_week:?}"
        );
        assert!(
            yesterday_week.right() <= placeholder_today.bounds.x + 0.5,
            "placeholder week bar overlapped Today: {yesterday_week:?} vs {:?}",
            placeholder_today.bounds
        );
    }

    #[test]
    fn journal_doc_header_reserves_collaborator_width_without_clipping_arrows() {
        use std::sync::Arc;

        use blocksuite_playground_doc::awareness::AwarenessPayload;

        use crate::editor_host::tests::open_test_shell;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        state.navigate_active_pane(DesktopRoute::Doc("doc-journal-today".into()));
        let (platform, app, window, headless) = open_test_shell(state, 900, 800);
        headless.request_frame();
        platform.run_until_parked();

        app.update(|app| {
            window
                .update(app, |shell, _, cx| {
                    let pane = &shell.state.split.panes[0];
                    let doc = pane.active_route().doc_id().unwrap();
                    let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                    let remotes: Vec<_> = [
                        (31_u64, "Ada", "#7a5af8"),
                        (32, "Bo", "#176b98"),
                        (33, "Cora", "#e05252"),
                        (34, "Dev", "#2e9e5b"),
                        (35, "Emi", "#d97706"),
                    ]
                    .into_iter()
                    .map(|(id, name, color)| (id, AwarenessPayload::new(name, color)))
                    .collect();
                    let mut remotes = Some(Arc::from(remotes));
                    editor.update(cx, |view, cx| {
                        view.set_embedded_awareness(
                            doc,
                            "",
                            90,
                            |_| {},
                            async move || match remotes.take() {
                                Some(next) => next,
                                None => std::future::pending().await,
                            },
                            cx,
                        );
                    });
                    cx.notify();
                })
                .unwrap();
        });
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();

        let frame = app.update(|app| {
            window
                .update(app, |_, window, _| window.frame_snapshot().clone())
                .unwrap()
        });
        let prev = &frame.elements["desktop.topbar.journal_previous"];
        let next = &frame.elements["desktop.topbar.journal_next"];
        let collab = &frame.elements["desktop.shell.collaborators"];
        assert!(prev.bounds.x >= prev.content_mask.x - 0.5, "{prev:?}");
        assert!(
            next.bounds.right() <= next.content_mask.right() + 0.5,
            "{next:?}"
        );
        assert!(
            next.bounds.right() <= collab.bounds.x + 0.5,
            "week bar overlapped collaborators: {next:?} vs {collab:?}"
        );
    }

    #[test]
    fn clicking_today_resets_browsed_week_bar_when_already_on_today() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        state.navigate_active_pane(DesktopRoute::Doc("doc-journal-today".into()));
        let shell = TestShell::open(state, 1280);

        let initial = shell.frame();
        assert!(
            initial
                .elements
                .contains_key("desktop.topbar.day.2026-12-02")
        );
        assert!(
            !initial
                .elements
                .contains_key("desktop.topbar.day.2026-11-25")
        );

        // Browse to the previous week while remaining on Today's journal doc.
        shell.click("desktop.topbar.journal_previous");
        let browsed = shell.frame();
        assert!(
            browsed
                .elements
                .contains_key("desktop.topbar.day.2026-11-25")
        );
        assert!(
            !browsed
                .elements
                .contains_key("desktop.topbar.day.2026-12-02")
        );

        // Clicking Today must snap the week bar back to Today's week.
        shell.click("desktop.topbar.today");
        let reset = shell.frame();
        assert!(
            reset.elements.contains_key("desktop.topbar.day.2026-12-02"),
            "week bar stayed on browsed week after clicking Today"
        );
        assert!(!reset.elements.contains_key("desktop.topbar.day.2026-11-25"));

        // Placeholder route on Today: browsing away and re-selecting Today resets the week bar too.
        let mut placeholder_state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        placeholder_state.store.docs.remove("doc-journal-today");
        placeholder_state.select_journal_date(TODAY);
        let placeholder_shell = TestShell::open(placeholder_state, 1280);
        placeholder_shell.click("desktop.topbar.journal_previous");
        let placeholder_browsed = placeholder_shell.frame();
        assert!(
            placeholder_browsed
                .elements
                .contains_key("desktop.topbar.day.2026-11-25")
        );
        assert!(
            !placeholder_browsed
                .elements
                .contains_key("desktop.topbar.day.2026-12-02")
        );

        placeholder_shell.click("desktop.sidebar.journals");
        let placeholder_reset = placeholder_shell.frame();
        assert!(
            placeholder_reset
                .elements
                .contains_key("desktop.topbar.day.2026-12-02"),
            "placeholder week bar stayed on browsed week after re-opening Journals on Today"
        );
        assert!(
            !placeholder_reset
                .elements
                .contains_key("desktop.topbar.day.2026-11-25")
        );
    }

    #[test]
    fn clicking_today_in_one_split_pane_preserves_other_pane_browsed_week() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        state.navigate_active_pane(DesktopRoute::Doc("doc-journal-today".into()));
        state.open_doc_in_split("doc-journal-today");
        let shell = TestShell::open(state, 1600);

        let initial = shell.frame();
        assert!(
            initial
                .elements
                .contains_key("desktop.topbar.day.2026-12-02")
        );
        assert!(
            initial
                .elements
                .contains_key("desktop.pane.1.topbar.day.2026-12-02")
        );

        // Browse both panes to the previous week.
        shell.click("desktop.topbar.journal_previous");
        shell.click("desktop.pane.1.topbar.journal_previous");
        let both_browsed = shell.frame();
        assert!(
            both_browsed
                .elements
                .contains_key("desktop.topbar.day.2026-11-25")
        );
        assert!(
            both_browsed
                .elements
                .contains_key("desktop.pane.1.topbar.day.2026-11-25")
        );

        // Clicking Today in Pane 0 resets Pane 0 only; Pane 1 keeps its browsed week.
        shell.click("desktop.topbar.today");
        let after_pane0_today = shell.frame();
        assert!(
            after_pane0_today
                .elements
                .contains_key("desktop.topbar.day.2026-12-02"),
            "pane 0 should snap back to Today's week"
        );
        assert!(
            after_pane0_today
                .elements
                .contains_key("desktop.pane.1.topbar.day.2026-11-25"),
            "pane 1 browsed week must not be reset when pane 0 clicks Today"
        );
        assert!(
            !after_pane0_today
                .elements
                .contains_key("desktop.pane.1.topbar.day.2026-12-02")
        );
    }

    #[test]
    fn cloud_viewer_today_button_blocks_creation_but_opens_existing_today_journal() {
        use std::sync::{Arc, Mutex};

        use affine_client::{
            HostKind, WorkspaceSession, auth::AccountAccess, remote::RemoteWorkspace,
        };
        use affine_store::{AccountScope, CanonicalOrigin};

        let bind_cloud_viewer = |shell: &TestShell| {
            shell.app.update(|cx| {
                shell
                    .handle
                    .update(cx, |view, _, _| {
                        let ws_id = view.state.store.active_workspace().id.clone();
                        let scope = AccountScope {
                            origin: CanonicalOrigin::parse("https://example.com").expect("origin"),
                            user_id: "viewer-user".into(),
                        };
                        let remote_id = "remote-ws-viewer".to_owned();
                        let session = WorkspaceSession::new(
                            &remote_id,
                            "viewer-user",
                            1,
                            HostKind::Native,
                            "srv",
                            "https://example.com",
                            100,
                        )
                        .expect("session");
                        view.cloud.active_scope = Some(scope.clone());
                        view.cloud
                            .access
                            .insert(scope.clone(), AccountAccess::Active);
                        view.cloud
                            .accounts
                            .entry(scope.clone())
                            .or_default()
                            .workspaces
                            .push(RemoteWorkspace {
                                id: remote_id.clone(),
                                name: "Team Cloud".into(),
                                read_only: true,
                            });
                        view.cloud
                            .mounted_keys
                            .insert((scope.clone(), remote_id.clone()), ws_id.clone());
                        view.cloud.binding = Some(crate::cloud::CloudBinding {
                            scope,
                            remote_id,
                            shell_id: ws_id,
                            session: Arc::new(Mutex::new(session)),
                            editor_updates: Default::default(),
                            doc_id: None,
                            collaborators: Vec::new(),
                            #[cfg(target_arch = "wasm32")]
                            web_root_revision: None,
                            #[cfg(target_arch = "wasm32")]
                            web_doc_revisions: Default::default(),
                        });
                        assert!(view.is_cloud_workspace_readonly());
                        assert!(!view.can_create_doc_in_workspace());
                    })
                    .expect("bind cloud viewer");
            });
        };

        // 1. Cloud viewer without today's journal: Today button is disabled and creates no doc.
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        assert!(state.trash_doc("doc-journal-today"));
        assert!(state.journal_doc_id(TODAY).is_none());
        let yesterday = "2026-12-01";
        let yesterday_id = state.create_journal(yesterday);
        assert!(!yesterday_id.is_empty());
        state.navigate_active_pane(DesktopRoute::Doc(yesterday_id.clone()));
        let count_before = state.store.docs.len();

        let shell = TestShell::open(state, 1280);
        bind_cloud_viewer(&shell);
        assert!(
            !shell.frame().elements["desktop.topbar.today"].interactive,
            "cloud viewer without today's journal must disable topbar Today button"
        );
        shell.state(|state| {
            assert_eq!(state.store.docs.len(), count_before);
            assert_eq!(
                state.split.active().active_route(),
                &DesktopRoute::Doc(yesterday_id.clone())
            );
        });

        // 2. Cloud viewer when today's journal already exists: Today button is enabled
        //    and opens the existing today journal without creating any new doc.
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        let yesterday_id = state.create_journal(yesterday);
        assert!(!yesterday_id.is_empty());
        state.navigate_active_pane(DesktopRoute::Doc(yesterday_id));
        let count_before = state.store.docs.len();

        let shell = TestShell::open(state, 1280);
        bind_cloud_viewer(&shell);
        assert!(
            shell.frame().elements["desktop.topbar.today"].interactive,
            "cloud viewer with an existing today journal must keep Today button enabled"
        );
        shell.click("desktop.topbar.today");
        shell.state(|state| {
            assert_eq!(state.store.docs.len(), count_before);
            assert_eq!(
                state.split.active().active_route(),
                &DesktopRoute::Doc("doc-journal-today".into())
            );
        });
    }
}
