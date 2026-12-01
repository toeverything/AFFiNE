//! Native `General -> Backup` settings page for listing, restoring, and permanently deleting
//! archived local workspaces.

use std::{cell::Cell, rc::Rc};

use ui::prelude::FluentBuilder as _;
use ui::{
    App, Div, ElementId, Entity, EntityId, FocusHandle, FontWeight, Hsla, InteractiveElement,
    MouseButton, ParentElement, SharedString, Stateful, StatefulInteractiveElement as _, Styled,
    WeakEntity, Window, div, px, svg,
};
use ui_tokens::icons;

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, focus_stop_named, section},
    i18n::{BackupStrings, backup_strings},
    workspace_profile::workspace_avatar_for_id,
};
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    cloud::view::action_button,
    confirm_modal::ConfirmFocus,
    doc_store::{ArchivedWorkspace, WorkspaceArchivePort},
    views_extra::LocalZone,
    workbench::DesktopShellView,
};

const PREFIX: &str = "desktop.settings.backup";
const PAGE_SIZE: usize = 6;

#[derive(Default)]
pub(super) struct BackupPanelState {
    shell_id: Option<EntityId>,
    visit_token: Option<u64>,
    archive_revision: Option<u64>,
    loaded: bool,
    loading: bool,
    items: Vec<ArchivedWorkspace>,
    list_error: Option<String>,
    action_error: Option<String>,
    notice: Option<String>,
    restoring_id: Option<String>,
    deleting_id: Option<String>,
    page: usize,
    list_request: u64,
    mutation_request: u64,
    visit: Option<WeakEntity<super::billing_page::BillingVisit>>,
    local_zone: Option<LocalZone>,
}

impl BackupPanelState {
    pub(super) fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state("desktop.settings.backup.state", app, |_, _| Self {
            local_zone: Some(LocalZone::system()),
            ..Self::default()
        })
    }

    fn is_busy(&self) -> bool {
        self.loading || self.restoring_id.is_some() || self.deleting_id.is_some()
    }

    fn clamp_page(&mut self) {
        self.page = self
            .page
            .min(self.items.len().div_ceil(PAGE_SIZE).max(1) - 1);
    }
}

struct ButtonUi<'a> {
    palette: DesktopPalette,
    stops: &'a mut FocusStops,
    window: &'a mut Window,
    app: &'a mut App,
}

pub(super) struct BackupDeletePrompt {
    pub(super) open: bool,
    pub(super) target: Option<ArchivedWorkspace>,
    pub(super) deleting: bool,
    pub(super) needs_focus: Cell<bool>,
    pub(super) focus: FocusHandle,
    pub(super) buttons: ConfirmFocus,
    pub(super) opener: Option<FocusHandle>,
}

impl BackupDeletePrompt {
    pub(super) fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state("desktop.settings.backup.delete_prompt", app, |_, cx| Self {
            open: false,
            target: None,
            deleting: false,
            needs_focus: Cell::new(false),
            focus: cx.focus_handle(),
            buttons: ConfirmFocus::new(cx),
            opener: None,
        })
    }

    fn open_with(
        prompt: &Entity<Self>,
        target: ArchivedWorkspace,
        opener: FocusHandle,
        window: &mut Window,
        app: &mut App,
    ) {
        let initial = prompt.update(app, |state, cx| {
            state.open = true;
            state.target = Some(target);
            state.deleting = false;
            state.needs_focus.set(true);
            state.opener = Some(opener);
            cx.notify();
            state.buttons.initial(true).clone()
        });
        window.focus(&initial, app);
    }

    pub(super) fn close(prompt: &Entity<Self>, window: &mut Window, app: &mut App) {
        if !prompt.read(app).deleting {
            Self::force_close(prompt, window, app);
        }
    }

    fn force_close(prompt: &Entity<Self>, window: &mut Window, app: &mut App) {
        let opener = prompt.update(app, |state, cx| {
            state.open = false;
            state.target = None;
            state.deleting = false;
            state.needs_focus.set(false);
            cx.notify();
            state.opener.take()
        });
        if let Some(handle) = opener {
            window.focus(&handle, app);
        }
    }
}

pub(super) fn archive_port(
    shell: &Entity<DesktopShellView>,
    app: &App,
) -> Option<Rc<dyn WorkspaceArchivePort>> {
    shell.read(app).state().store.archive_port()
}

pub(super) fn is_visible(shell: &Entity<DesktopShellView>, app: &App) -> bool {
    !cfg!(target_arch = "wasm32")
        && !shell.read(app).state().web_chrome
        && archive_port(shell, app).is_some()
}

fn format_archived_at(ms: i64, zone: Option<&LocalZone>) -> String {
    BackupStrings::format_archived_at_with_offset(ms, zone.map_or(0, |z| z.offset_minutes(ms)))
}

fn sanitize_archive_error(raw: &str) -> String {
    BackupStrings::sanitize_error(raw)
}

pub(super) fn display_name(item: &ArchivedWorkspace, b: &BackupStrings) -> String {
    match item.name.trim() {
        "" => b.untitled.to_owned(),
        name => name.to_owned(),
    }
}

fn row(gap: f32) -> Div {
    div().flex().items_center().gap(px(gap))
}

fn message_row(id: ui::SnapshotId, text: String, size: f32, color: Hsla) -> Div {
    let line = if size >= 13.0 { 20.0 } else { 18.0 };
    div()
        .snapshot(id, Some(MODAL_ID))
        .snapshot_text(text.clone())
        .text_size(px(size))
        .line_height(px(line))
        .text_color(color)
        .child(text)
}

fn backup_button(
    ui: &mut ButtonUi<'_>,
    suffix: &str,
    label: &'static str,
    danger: bool,
    disabled: bool,
    action: impl Fn(&mut Window, &mut App, FocusHandle) + 'static,
) -> Stateful<Div> {
    let id: SharedString = format!("{PREFIX}.{suffix}").into();
    let mut button = action_button(id.clone(), label, ui.palette, false, disabled).flex_shrink(0.0);
    if danger && !disabled {
        button = button.text_color(ui.palette.danger);
    }
    if disabled {
        return button;
    }
    let stop = focus_stop_named(ElementId::Name(id), ui.stops, ui.window, ui.app);
    let focused = stop.handle.is_focused(ui.window) && ui.window.last_input_was_keyboard();
    let (down, click_h, key_h) = (
        stop.handle.clone(),
        stop.handle.clone(),
        stop.handle.clone(),
    );
    let action = Rc::new(action);
    let click = Rc::clone(&action);
    let key_stop = stop.clone();
    button
        .track_focus(&stop.handle)
        .snapshot_focused(stop.handle.is_focused(ui.window))
        .relative()
        .when(focused, |el| el.border_color(ui.palette.accent))
        .on_mouse_down(MouseButton::Left, move |_, w, a| w.focus(&down, a))
        .on_click(move |_, w, a| click(w, a, click_h.clone()))
        .on_key_down(move |event, w, a| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                key_stop.reveal(w);
                action(w, a, key_h.clone());
                w.prevent_default();
                a.stop_propagation();
            }
        })
        .child(stop.probe())
}

fn reload(
    b: &'static BackupStrings,
    state: &Entity<BackupPanelState>,
    shell: &Entity<DesktopShellView>,
    visit_token: Option<u64>,
    window: &mut Window,
    app: &mut App,
) {
    let Some(port) = archive_port(shell, app) else {
        return;
    };
    let port_rev = port.archive_revision();
    let shell_id = shell.entity_id();
    let request = state.update(app, |panel, cx| {
        if panel.shell_id != Some(shell_id) {
            *panel = BackupPanelState {
                shell_id: Some(shell_id),
                visit: panel.visit.clone(),
                local_zone: panel.local_zone.take(),
                list_request: panel.list_request,
                mutation_request: panel.mutation_request.wrapping_add(1),
                ..Default::default()
            };
        }
        if visit_token.is_some() {
            panel.visit_token = visit_token;
        }
        panel.archive_revision = Some(port_rev);
        panel.list_request = panel.list_request.wrapping_add(1);
        panel.loading = true;
        panel.list_error = None;
        cx.notify();
        panel.list_request
    });
    let target = state.downgrade();
    window
        .spawn(app, async move |cx| {
            let result = port.list_archived_workspaces().await;
            let _ = cx.update(|_, app| {
                let _ = target.update(app, |panel, cx| {
                    if panel.list_request != request || panel.shell_id != Some(shell_id) {
                        return;
                    }
                    panel.loading = false;
                    panel.loaded = true;
                    match result {
                        Ok(items) => {
                            panel.items = items;
                            panel.list_error = None;
                            panel.clamp_page();
                        }
                        Err(err) => {
                            let reason = sanitize_archive_error(&format!("{err:#}"));
                            panel.list_error = Some(b.list_failed.replace("{reason}", &reason));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
}

struct MutationMeta {
    b: &'static BackupStrings,
    deleting: bool,
    shell_id: EntityId,
    request: u64,
    archive_id: String,
    label: String,
}

fn begin_mutation(
    b: &'static BackupStrings,
    item: &ArchivedWorkspace,
    deleting: bool,
    state: &Entity<BackupPanelState>,
    shell: &Entity<DesktopShellView>,
    app: &mut App,
) -> Option<(MutationMeta, Rc<dyn WorkspaceArchivePort>)> {
    let port = archive_port(shell, app)?;
    let shell_id = shell.entity_id();
    let archive_id = item.archive_id.clone();
    let request = state.update(app, |panel, cx| {
        if panel.is_busy() || panel.shell_id != Some(shell_id) {
            return None;
        }
        panel.mutation_request = panel.mutation_request.wrapping_add(1);
        *(if deleting {
            &mut panel.deleting_id
        } else {
            &mut panel.restoring_id
        }) = Some(archive_id.clone());
        panel.action_error = None;
        panel.notice = None;
        cx.notify();
        Some(panel.mutation_request)
    })?;
    Some((
        MutationMeta {
            b,
            deleting,
            shell_id,
            request,
            archive_id,
            label: display_name(item, b),
        },
        port,
    ))
}

fn finish_mutation(
    m: MutationMeta,
    result: anyhow::Result<()>,
    target: &WeakEntity<BackupPanelState>,
    shell_weak: &WeakEntity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    let mut should_reload = false;
    let mut visit_entity = None;
    let _ = target.update(app, |panel, cx| {
        if panel.shell_id != Some(m.shell_id) || panel.mutation_request != m.request {
            return;
        }
        panel.restoring_id = None;
        panel.deleting_id = None;
        match result {
            Ok(()) => {
                panel.items.retain(|entry| entry.archive_id != m.archive_id);
                panel.clamp_page();
                let tpl = if m.deleting {
                    m.b.deleted_notice
                } else {
                    m.b.restored_notice
                };
                panel.notice = Some(tpl.replace("{name}", &m.label));
                panel.action_error = None;
                should_reload = true;
                visit_entity = panel.visit.as_ref().and_then(WeakEntity::upgrade);
            }
            Err(err) => {
                let tpl = if m.deleting {
                    m.b.delete_failed
                } else {
                    m.b.restore_failed
                };
                let reason = sanitize_archive_error(&format!("{err:#}"));
                panel.action_error = Some(tpl.replace("{reason}", &reason));
            }
        }
        cx.notify();
    });
    if should_reload && let (Some(panel), Some(shell)) = (target.upgrade(), shell_weak.upgrade()) {
        let visit_token = visit_entity.map(|visit| visit.read(app).page_view);
        reload(m.b, &panel, &shell, visit_token, window, app);
    }
}

fn start_restore(
    b: &'static BackupStrings,
    item: &ArchivedWorkspace,
    state: &Entity<BackupPanelState>,
    shell: &Entity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    let Some((meta, port)) = begin_mutation(b, item, false, state, shell, app) else {
        return;
    };
    let (target, shell_weak) = (state.downgrade(), shell.downgrade());
    window
        .spawn(app, async move |cx| {
            let result = port.restore_archived_workspace(&meta.archive_id).await;
            let _ = cx.update(|window, app| {
                let outcome = result.and_then(|r| {
                    let id = r.workspace.id.clone();
                    shell_weak.update(app, |shell, cx| {
                        if !shell.state.store.workspaces.iter().any(|ws| ws.id == id) {
                            shell.append_local_workspace(
                                r.workspace,
                                &r.docs,
                                &r.blobs,
                                r.restored_at_ms,
                                cx,
                            )?;
                        }
                        cx.notify();
                        anyhow::Ok(())
                    })?
                });
                finish_mutation(meta, outcome, &target, &shell_weak, window, app);
            });
        })
        .detach();
}

pub(super) fn confirm_permanent_delete(
    prompt: &Entity<BackupDeletePrompt>,
    state: &Entity<BackupPanelState>,
    shell: &Entity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    let Some(item) = prompt.read(app).target.clone() else {
        return;
    };
    if prompt.read(app).deleting {
        return;
    }
    let b = backup_strings(&shell.read(app).state().display_language);
    let Some((meta, port)) = begin_mutation(b, &item, true, state, shell, app) else {
        return;
    };
    prompt.update(app, |modal, cx| {
        modal.deleting = true;
        cx.notify();
    });
    let (prompt_weak, panel_weak, shell_weak) =
        (prompt.downgrade(), state.downgrade(), shell.downgrade());
    window
        .spawn(app, async move |cx| {
            let result = port
                .delete_archived_workspace_permanently(&meta.archive_id)
                .await;
            let _ = cx.update(|window, app| {
                if let Some(prompt) = prompt_weak.upgrade() {
                    BackupDeletePrompt::force_close(&prompt, window, app);
                }
                finish_mutation(meta, result, &panel_weak, &shell_weak, window, app);
            });
        })
        .detach();
}

fn page_step_button(
    ui: &mut ButtonUi<'_>,
    suffix: &str,
    label: &'static str,
    disabled: bool,
    state: &Entity<BackupPanelState>,
    forward: bool,
) -> Stateful<Div> {
    let s = state.downgrade();
    backup_button(ui, suffix, label, false, disabled, move |_, app, _| {
        let _ = s.update(app, |panel, cx| {
            if forward && (panel.page + 1) * PAGE_SIZE < panel.items.len() {
                panel.page += 1;
            } else if !forward {
                panel.page = panel.page.saturating_sub(1);
            }
            cx.notify();
        });
    })
}

impl SettingsModal {
    pub(super) fn backup_sections(
        &self,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let b = backup_strings(&self.shell.read(app).state().display_language);
        let shell_id = self.shell.entity_id();
        let state = BackupPanelState::keyed(window, app);
        let prompt = BackupDeletePrompt::keyed(window, app);
        let prompt_open = prompt.read(app).open;
        let visit_entity = super::billing_page::BillingVisit::keyed(window, app);
        let visit_token = visit_entity.read(app).page_view;
        if state.read(app).visit.is_none() {
            state.update(app, |panel, _| panel.visit = Some(visit_entity.downgrade()));
        }
        let port_rev = archive_port(&self.shell, app).map(|port| port.archive_revision());
        let needs_load = {
            let p = state.read(app);
            let shell_changed = p.shell_id != Some(shell_id);
            let dirty = p.visit_token != Some(visit_token)
                || (port_rev.is_some() && p.archive_revision != port_rev)
                || (!p.loaded && !p.loading && p.list_error.is_none());
            let idle_for_reload =
                p.restoring_id.is_none() && p.deleting_id.is_none() && !prompt_open;
            shell_changed || (idle_for_reload && dirty)
        };
        if needs_load && port_rev.is_some() {
            reload(b, &state, &self.shell, Some(visit_token), window, app);
        }
        let busy = state.read(app).is_busy() || prompt_open;
        let mut rows: Vec<Div> = Vec::new();
        if let Some(error) = state.read(app).list_error.clone() {
            let (rs, sh) = (state.downgrade(), self.shell.downgrade());
            let mut ui = ButtonUi {
                palette,
                stops,
                window,
                app,
            };
            let retry = backup_button(&mut ui, "retry", b.retry, false, busy, move |w, a, _| {
                if let (Some(rs), Some(sh)) = (rs.upgrade(), sh.upgrade()) {
                    reload(b, &rs, &sh, Some(visit_token), w, a);
                }
            });
            let msg = message_row(
                ui::snap_id!("{PREFIX}.list_error"),
                error,
                13.0,
                palette.danger,
            )
            .min_w_0()
            .flex_1();
            return vec![section(
                Some(b.section_title),
                [row(10.0).justify_between().child(msg).child(retry)],
                palette,
            )];
        }
        let (restoring_id, deleting_id, page, total, page_items) = {
            let panel = state.read(app);
            if let Some(error) = &panel.action_error {
                rows.push(message_row(
                    ui::snap_id!("{PREFIX}.error"),
                    error.clone(),
                    12.0,
                    palette.danger,
                ));
            } else if let Some(notice) = &panel.notice {
                rows.push(message_row(
                    ui::snap_id!("{PREFIX}.notice"),
                    notice.clone(),
                    12.0,
                    palette.text_secondary,
                ));
            }
            if panel.loading && !panel.loaded {
                rows.push(
                    message_row(
                        ui::snap_id!("{PREFIX}.loading"),
                        b.loading.to_owned(),
                        13.0,
                        palette.text_secondary,
                    )
                    .py(px(16.0)),
                );
                return vec![section(Some(b.section_title), rows, palette)];
            }
            if panel.items.is_empty() {
                rows.push(
                    div()
                        .snapshot(ui::snap_id!("{PREFIX}.empty"), Some(MODAL_ID))
                        .snapshot_text(b.empty)
                        .py(px(28.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(
                            svg()
                                .data(icons::FOLDER.svg.as_bytes())
                                .size(px(24.0))
                                .text_color(palette.text_muted),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(palette.text_secondary)
                                .child(b.empty),
                        ),
                );
                return vec![section(Some(b.section_title), rows, palette)];
            }
            let (start, end) = (
                (panel.page * PAGE_SIZE).min(panel.items.len()),
                ((panel.page + 1) * PAGE_SIZE).min(panel.items.len()),
            );
            let items = panel.items[start..end]
                .iter()
                .map(|item| {
                    (
                        item.clone(),
                        format_archived_at(item.archived_at_ms, panel.local_zone.as_ref()),
                    )
                })
                .collect::<Vec<_>>();
            (
                panel.restoring_id.clone(),
                panel.deleting_id.clone(),
                panel.page,
                panel.items.len(),
                items,
            )
        };
        let mut ui = ButtonUi {
            palette,
            stops,
            window,
            app,
        };
        for (index, (item, formatted_date)) in page_items.into_iter().enumerate() {
            let title = display_name(&item, b);
            let avatar_id = item
                .original_workspace_id
                .as_deref()
                .unwrap_or(&item.archive_id);
            let avatar =
                workspace_avatar_for_id(avatar_id, &title, None, ui.app).render(32.0, 4.0, palette);
            let docs = b.doc_count.replace("{n}", &item.doc_count.to_string());
            let date = b.archived_on.replace("{date}", &formatted_date);
            let subtitle = format!("{date} · {docs} · {}", item.formatted_size());
            let r_label = if restoring_id.as_deref() == Some(item.archive_id.as_str()) {
                b.restoring
            } else {
                b.restore
            };
            let d_label = if deleting_id.as_deref() == Some(item.archive_id.as_str()) {
                b.deleting
            } else {
                b.delete
            };
            let (ri, rs, sh) = (item.clone(), state.downgrade(), self.shell.downgrade());
            let restore_btn = backup_button(
                &mut ui,
                &format!("item.{index}.restore"),
                r_label,
                false,
                busy,
                move |w, a, _| {
                    if let (Some(rs), Some(sh)) = (rs.upgrade(), sh.upgrade()) {
                        start_restore(b, &ri, &rs, &sh, w, a);
                    }
                },
            );
            let (di, dp) = (item, prompt.downgrade());
            let delete_btn = backup_button(
                &mut ui,
                &format!("item.{index}.delete"),
                d_label,
                true,
                busy,
                move |w, a, opener| {
                    if let Some(dp) = dp.upgrade() {
                        BackupDeletePrompt::open_with(&dp, di.clone(), opener, w, a);
                    }
                },
            );
            let meta = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(title.clone()),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(palette.text_secondary)
                        .truncate()
                        .child(subtitle.clone()),
                );
            rows.push(
                row(12.0)
                    .snapshot(ui::snap_id!("{PREFIX}.item.{index}"), Some(MODAL_ID))
                    .snapshot_text(format!("{title}\n{subtitle}"))
                    .justify_between()
                    .min_h(px(52.0))
                    .py(px(6.0))
                    .child(row(12.0).flex_1().min_w_0().child(avatar).child(meta))
                    .child(
                        row(8.0)
                            .flex_shrink(0.0)
                            .child(restore_btn)
                            .child(delete_btn),
                    ),
            );
        }
        if total > PAGE_SIZE {
            let (start, end) = (page * PAGE_SIZE + 1, ((page + 1) * PAGE_SIZE).min(total));
            let range = b
                .page_range
                .replace("{start}", &start.to_string())
                .replace("{end}", &end.to_string())
                .replace("{total}", &total.to_string());
            rows.push(
                row(8.0)
                    .snapshot(ui::snap_id!("{PREFIX}.pagination"), Some(MODAL_ID))
                    .justify_between()
                    .pt(px(4.0))
                    .child(message_row(
                        ui::snap_id!("{PREFIX}.range"),
                        range,
                        12.0,
                        palette.text_secondary,
                    ))
                    .child(
                        row(8.0)
                            .child(page_step_button(
                                &mut ui,
                                "previous",
                                b.previous,
                                busy || page == 0,
                                &state,
                                false,
                            ))
                            .child(page_step_button(
                                &mut ui,
                                "next",
                                b.next,
                                busy || (page + 1) * PAGE_SIZE >= total,
                                &state,
                                true,
                            )),
                    ),
            );
        }
        vec![section(Some(b.section_title), rows, palette)]
    }
}
