//! Contributed settings section mounting, per-open-cycle caching, and in-modal navigation.

use std::{cell::RefCell, rc::Rc};

use ui::{App, Div, Entity, InteractiveElement, ParentElement, Styled, Window, div};

use super::{
    MODAL_ID, Page, SettingsModal,
    controls::{FocusStops, focus_bounds_probe, section},
    navigation,
};
use crate::{
    DesktopModal, SettingsFocusStop, SettingsNavigationTarget, SettingsSectionAnchor,
    SettingsSectionContext,
};

impl SettingsModal {
    /// Render all visible contributed sections anchored at `anchor`, caching each constructed
    /// view for the active Settings open cycle and account/session identity.
    pub(super) fn contributed_settings_sections(
        &self,
        anchor: SettingsSectionAnchor,
        selection: &Entity<Page>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        if self
            .shell
            .read(app)
            .contributions
            .settings_sections
            .iter()
            .all(|(_, entry_anchor, _, _)| *entry_anchor != anchor)
        {
            return Vec::new();
        }
        let (open_gen, scope, theme, locale, server_features, entries) = {
            let view = self.shell.read(app);
            let entries: Vec<_> = view
                .contributions
                .settings_sections
                .iter()
                .filter(|(_, entry_anchor, _, _)| *entry_anchor == anchor)
                .map(|(reg_gen, _, section_def, cached)| {
                    (
                        *reg_gen,
                        section_def.clone(),
                        cached.as_ref().map(|entry| entry.cache_key()),
                        cached
                            .as_ref()
                            .map(|entry| (entry.view.clone(), entry.focus_stops.clone())),
                    )
                })
                .collect();
            (
                view.state.settings_open_gen,
                view.settings_section_scope(anchor),
                view.contributions.theme.clone(),
                view.contributions.locale.clone(),
                view.contributions.account_server_features.clone(),
                entries,
            )
        };
        let expected_account = scope.account().cloned();
        let expected_epoch = scope.session_epoch();
        let shell_weak = self.shell.downgrade();
        let selection_for_nav = selection.clone();
        let nav_account = expected_account.clone();
        let navigate: Rc<dyn Fn(SettingsNavigationTarget, &mut Window, &mut App)> =
            Rc::new(move |target, _window, app| match target {
                SettingsNavigationTarget::Billing => {
                    let allowed = shell_weak.upgrade().is_some_and(|shell| {
                        let view = shell.read(app);
                        if view.state.modal != Some(DesktopModal::Settings)
                            || view.state.settings_open_gen != open_gen
                            || view.account_billing_key().is_none()
                        {
                            return false;
                        }
                        let current = view.settings_section_scope(anchor);
                        current.account() == nav_account.as_ref()
                            && current.session_epoch() == expected_epoch
                    });
                    if allowed {
                        navigation::select(&selection_for_nav, Page::Billing, app);
                    }
                }
            });
        let expected_key = (open_gen, expected_account.clone(), expected_epoch);
        let mut rendered = Vec::new();
        for (reg_gen, section_def, cached_key, cached_view) in entries {
            if !self.shell.read(app).contributions.has_settings_section(
                reg_gen,
                anchor,
                section_def.id,
            ) {
                continue;
            }
            if !section_def.shows(&scope, app) {
                if cached_view.is_some() {
                    self.shell.update(app, |view, _| {
                        view.contributions.clear_settings_section_view(
                            reg_gen,
                            anchor,
                            section_def.id,
                        );
                    });
                }
                continue;
            }
            let (view, focus_stops) = if let Some(cached) =
                cached_view.filter(|_| cached_key.as_ref() == Some(&expected_key))
            {
                cached
            } else {
                let focus_stops: Rc<RefCell<Vec<SettingsFocusStop>>> =
                    Rc::new(RefCell::new(Vec::new()));
                let stops_for_cb = focus_stops.clone();
                let set_focus_stops: Rc<dyn Fn(&[SettingsFocusStop])> = Rc::new(move |items| {
                    if let Ok(mut list) = stops_for_cb.try_borrow_mut() {
                        list.clear();
                        for item in items {
                            if !list
                                .iter()
                                .any(|existing| existing.handle() == item.handle())
                            {
                                list.push(item.clone());
                            }
                        }
                    }
                });
                let ctx = SettingsSectionContext {
                    account: expected_account.clone(),
                    theme: theme.clone(),
                    locale: locale.clone(),
                    server_features: server_features.clone(),
                    navigate: navigate.clone(),
                    set_focus_stops,
                };
                let built = (section_def.build)(ctx, window, app);
                let (batch_valid, still_registered, fresh_scope) = {
                    let shell = self.shell.read(app);
                    let modal_ok = shell.state.modal == Some(DesktopModal::Settings)
                        && shell.state.settings_open_gen == open_gen;
                    let fresh_scope = shell.settings_section_scope(anchor);
                    let identity_ok = fresh_scope.account() == expected_account.as_ref()
                        && fresh_scope.session_epoch() == expected_epoch;
                    let still_registered =
                        shell
                            .contributions
                            .has_settings_section(reg_gen, anchor, section_def.id);
                    (modal_ok && identity_ok, still_registered, fresh_scope)
                };
                if !batch_valid {
                    rendered.clear();
                    break;
                }
                if !still_registered || !section_def.shows(&fresh_scope, app) {
                    continue;
                }
                self.shell.update(app, |shell, _| {
                    shell.contributions.store_settings_section_view(
                        reg_gen,
                        anchor,
                        section_def.id,
                        open_gen,
                        expected_account.clone(),
                        expected_epoch,
                        built.clone(),
                        focus_stops.clone(),
                    );
                });
                (built, focus_stops)
            };
            rendered.push((reg_gen, section_def.id, view, focus_stops));
        }
        let shell = self.shell.read(app);
        rendered
            .into_iter()
            .filter(|(reg_gen, id, _, _)| {
                shell
                    .contributions
                    .has_settings_section(*reg_gen, anchor, id)
            })
            .map(|(_, id, view, focus_stops)| {
                let bounds = stops.push_dynamic(focus_stops);
                section(
                    None,
                    [div()
                        .relative()
                        .w_full()
                        .snapshot(ui::snap_id!("{id}"), Some(ui::snap_id!("{MODAL_ID}")))
                        .child(view)
                        .child(focus_bounds_probe(bounds))],
                    self.palette,
                )
            })
            .collect()
    }
}
