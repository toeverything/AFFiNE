//! The document header and embedded editor.

use affine_i18n::Key;
use playground::{PlaygroundTheme, PlaygroundView};
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    StyleRefinement, Styled, canvas, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    contributions::{
        DocScope, HeaderAction, HeaderActionSurface, KeyboardToolbarAction, MobileEditorAction,
    },
    state::{MobileAppState, MobileBackCoordinator, MobileSheet, PageLoad, avatar_initials},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    a11y_bounds_probe_border,
    journal_date_strip::render_journal_date_strip,
    page_immersive::{PAGE_SHARE_ID, PageChrome},
    row_dir,
};

/// Height of the page header row.
pub(super) const PAGE_HEADER_H: f32 = 52.0;

#[allow(clippy::too_many_arguments)]
pub(super) fn render_page(
    state: &mut MobileAppState,
    doc_id: &str,
    header_actions: &[HeaderAction],
    keyboard_toolbar_actions: &[KeyboardToolbarAction],
    editor_actions: &[MobileEditorAction],
    visible_edgeless_selection_actions: &[usize],
    scope: Option<&DocScope>,
    keyboard_bottom_inset: f32,
    (viewport_w, viewport_h): (f32, f32),
    chrome: PageChrome,
    editor_entity: Option<ui::Entity<playground::PlaygroundView>>,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let compact_h = viewport_h < 420.0;
    let font_scale = state.font_scale.max(0.5);
    let doc = state.doc_by_id(doc_id);
    let ws_id = state.active_workspace_id();
    let writable = state.can_write_doc(ws_id, doc_id);
    let in_trash = doc.is_some_and(|doc| doc.trashed);
    let scroll_y = editor_entity
        .as_ref()
        .map_or(0.0, |editor| editor.read(cx).scroll_offset());
    let title = doc
        .filter(|_| state.page_header_shows_title(doc_id, scroll_y))
        .map(|doc| doc.display_title(state.locale()));

    let header = row_dir(dir)
        .id("mobile.page.header")
        .snapshot(
            ui::snap_id!("mobile.page.header"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .w_full()
        .h(px(PAGE_HEADER_H))
        .flex_shrink(0.0)
        // `mobile-detail-page` `header`: `layer/background/primary`, as the page below it, and
        // no line between them (`mainContainer` never sets the attributes that show its top border).
        .bg(palette.bg_primary)
        .ps(px(8.0), dir)
        .pe(px(8.0), dir)
        .justify_between()
        .child(
            // `NavigationBackButton`: a 24 px icon with 10 px padding, no label.
            div()
                .id("mobile.page.back_btn")
                .snapshot(
                    ui::snap_id!("mobile.page.back_btn"),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
                .relative()
                .size(px(44.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| {
                    let t = this.now_ms(cx);
                    MobileBackCoordinator::handle_back(&mut this.state, t);
                    cx.notify();
                }))
                .child(a11y_bounds_probe(
                    "mobile.page.back_btn",
                    a11y_bounds.clone(),
                ))
                .child(
                    svg()
                        .data(icons::ARROW_LEFT_SMALL.svg.as_bytes())
                        .mirror_in_rtl(true)
                        .size(px(24.0))
                        .text_color(palette.icon_primary),
                ),
        )
        .relative()
        // The title centers on the whole header (`PageHeader` `content.center`) and leaves
        // 100 px on each side to the buttons (`headerContent`, `calc(100% - 200px)`).
        .child(
            div()
                .absolute()
                .top_0()
                .bottom(px(0.0))
                .inset_s(px(100.0), dir)
                .inset_e(px(100.0), dir)
                .flex()
                .items_center()
                .justify_center()
                .text_align(ui::TextAlign::Center)
                .text_size(px(15.0 * font_scale))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .truncate()
                .children(title.map(|title| {
                    div()
                        .id("mobile.page.header_title")
                        .snapshot(
                            ui::snap_id!("mobile.page.header_title"),
                            Some(ui::snap_id!("mobile.shell.root")),
                        )
                        .truncate()
                        .child(title)
                })),
        )
        .child({
            let mut trailing = row_dir(dir).flex_shrink(0.0).gap(px(4.0));
            let editor = editor_entity.as_ref().map(|entity| entity.read(cx));
            let live = editor.and_then(PlaygroundView::embedded_presence);
            let count = live.map_or(state.cloud.page_collaborators.len(), |peers| peers.len());
            if count > 0 {
                let theme = editor.map_or_else(
                    || match palette.mode {
                        ui_tokens::ThemeMode::Light => PlaygroundTheme::Light,
                        ui_tokens::ThemeMode::Dark => PlaygroundTheme::Dark,
                    },
                    PlaygroundView::theme,
                );
                let mut pill = row_dir(dir)
                    .id("mobile.page.collaborators")
                    .snapshot(
                        ui::snap_id!("mobile.page.collaborators"),
                        Some(ui::snap_id!("mobile.shell.root")),
                    )
                    .h(px(30.0))
                    .px(px(5.0))
                    .rounded(px(15.0))
                    .bg(palette.bg_pill)
                    .border_1()
                    .border_color(palette.border)
                    .gap(px(3.0))
                    .child(a11y_bounds_probe(
                        "mobile.page.collaborators",
                        a11y_bounds.clone(),
                    ));
                let peers = live
                    .into_iter()
                    .flatten()
                    .map(|(id, payload)| {
                        let name = payload.user.name.trim();
                        let initials = if name.is_empty() {
                            avatar_initials(&format!("Peer {id}"))
                        } else {
                            avatar_initials(name)
                        };
                        (*id, payload.color.as_str(), initials)
                    })
                    .chain(
                        state
                            .cloud
                            .page_collaborators
                            .iter()
                            .filter(|_| live.is_none())
                            .map(|peer| {
                                (peer.client_id, peer.color.as_str(), peer.initials.clone())
                            }),
                    );
                for (id, color, initials) in peers.take(2) {
                    let bg = PlaygroundView::resolve_presence_color(theme, id, color)
                        .unwrap_or(palette.accent);
                    pill = pill.child(
                        div()
                            .snapshot(
                                ui::snap_id!("mobile.page.collaborators.avatar.{id}"),
                                Some(ui::snap_id!("mobile.page.collaborators")),
                            )
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(11.0))
                            .bg(bg)
                            .border_1()
                            .border_color(palette.bg_surface)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.0))
                            .font_weight(ui::FontWeight::SEMIBOLD)
                            .text_color(PlaygroundView::presence_initial_color(bg, palette.bg_pill))
                            .child(initials),
                    );
                }
                if count > 2 {
                    pill = pill.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(palette.text_secondary)
                            .child(format!("+{}", count - 2)),
                    );
                }
                trailing = trailing.child(pill);
            }
            if !in_trash && state.page_toggles_readonly(doc_id) {
                // `readonly-toggle-button`: shows the mode the page is in, a tap flips it.
                let icon = if state.page_readonly(doc_id) {
                    icons::VIEW
                } else {
                    icons::EDIT
                };
                trailing = trailing.child(
                    div()
                        .id("mobile.page.readonly_toggle")
                        .snapshot(
                            ui::snap_id!("mobile.page.readonly_toggle"),
                            Some(ui::snap_id!("mobile.shell.root")),
                        )
                        .relative()
                        .w(px(44.0))
                        .h(px(44.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.toggle_page_readonly();
                            cx.notify();
                        }))
                        .child(a11y_bounds_probe(
                            "mobile.page.readonly_toggle",
                            a11y_bounds.clone(),
                        ))
                        .child(
                            svg()
                                .data(icon.svg.as_bytes())
                                .size(px(24.0))
                                .text_color(palette.icon_primary),
                        ),
                );
            }
            if !writable && doc.is_some() && !in_trash {
                trailing = trailing.child(
                    div()
                        .id("mobile.page.readonly_status")
                        .relative()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(4.0))
                        .bg(palette.bg_pill)
                        .text_color(palette.text_secondary)
                        .text_size(px(12.0))
                        .child(a11y_bounds_probe(
                            "mobile.page.readonly_status",
                            a11y_bounds.clone(),
                        ))
                        .child(Key::MobileShellReadonlyToggleReadOnly.t(locale)),
                );
            }
            if state.page_shows_share(doc_id) {
                let share_doc = doc_id.to_string();
                trailing = trailing.child(
                    div()
                        .id(PAGE_SHARE_ID)
                        .snapshot(
                            ui::snap_id!("{PAGE_SHARE_ID}"),
                            Some(ui::snap_id!("mobile.shell.root")),
                        )
                        .relative()
                        .w(px(44.0))
                        .h(px(44.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.state.page_shows_share(&share_doc) {
                                this.open_share_action(&share_doc, cx);
                            }
                            cx.notify();
                        }))
                        .child(a11y_bounds_probe(PAGE_SHARE_ID, a11y_bounds.clone()))
                        .child(
                            svg()
                                .data(icons::SHARE_IOS.svg.as_bytes())
                                .size(px(24.0))
                                .text_color(palette.icon_primary),
                        ),
                );
            }
            if !in_trash
                && !header_actions.is_empty()
                && let Some(scope) = scope
            {
                for action in header_actions {
                    if action.surface != HeaderActionSurface::Page || !action.shows(scope, cx) {
                        continue;
                    }
                    let action_id = action.id;
                    let action_doc = doc_id.to_string();
                    trailing = trailing.child(
                        div()
                            .id(action_id)
                            .snapshot(
                                ui::snap_id!("{action_id}"),
                                Some(ui::snap_id!("mobile.shell.root")),
                            )
                            .relative()
                            .w(px(44.0))
                            .h(px(44.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_header_action(
                                    HeaderActionSurface::Page,
                                    action_id,
                                    &action_doc,
                                    cx,
                                );
                            }))
                            .child(a11y_bounds_probe(action_id, a11y_bounds.clone()))
                            .child(
                                svg()
                                    .data(action.icon.svg.as_bytes())
                                    .size(px(24.0))
                                    .text_color(palette.icon_primary),
                            ),
                    );
                }
            }
            if !in_trash {
                trailing = trailing.child(
                    div()
                        .id("mobile.page.more_btn")
                        .snapshot(
                            ui::snap_id!("mobile.page.more_btn"),
                            Some(ui::snap_id!("mobile.shell.root")),
                        )
                        .relative()
                        .w(px(44.0))
                        .h(px(44.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let t = this.now_ms(cx);
                            this.state.open_sheet_from(
                                MobileSheet::DocActions,
                                Some("mobile.page.more_btn"),
                                t,
                            );
                            cx.notify();
                        }))
                        .child(a11y_bounds_probe(
                            "mobile.page.more_btn",
                            a11y_bounds.clone(),
                        ))
                        .child(
                            svg()
                                .data(icons::MORE_HORIZONTAL.svg.as_bytes())
                                .size(px(24.0))
                                .text_color(palette.icon_primary),
                        ),
                );
            }
            trailing
        });

    let mut page_col = div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .children((!chrome.hidden).then_some(header));
    if !in_trash
        && !chrome.hidden
        && let Some(strip) = render_journal_date_strip(
            state,
            doc_id,
            viewport_h,
            palette,
            dir,
            locale,
            a11y_bounds,
            cx,
        )
    {
        page_col = page_col.child(strip);
    }

    let mut chrome_strip = div()
        .w_full()
        .flex_shrink(0.0)
        .px(px(if compact_h { 8.0 } else { 16.0 }))
        .pt(px(if compact_h { 4.0 } else { 10.0 }))
        .pb(px(if compact_h { 2.0 } else { 8.0 }))
        .flex()
        .flex_col()
        .gap(px(if compact_h { 6.0 } else { 8.0 }));

    if doc.is_none() {
        let not_found_body = div()
            .id("mobile.page.not_found")
            .snapshot(
                ui::snap_id!("mobile.page.not_found"),
                Some(ui::snap_id!("mobile.shell.root")),
            )
            .flex_1()
            .min_h(px(0.0))
            .p(px(24.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(18.0 * font_scale))
                    .text_color(palette.text_primary)
                    .child(Key::MobileShellDocNotFoundTitle.t(locale)),
            )
            .child(
                div()
                    .text_size(px(13.0 * font_scale))
                    .text_color(palette.text_secondary)
                    .child(Key::MobileShellDocNotFoundBody.t(locale)),
            )
            .child(
                div()
                    .id("mobile.page.not_found_back_btn")
                    .snapshot(
                        ui::snap_id!("mobile.page.not_found_back_btn"),
                        Some(ui::snap_id!("mobile.shell.root")),
                    )
                    .relative()
                    .h(px(44.0))
                    .min_w(px(120.0))
                    .px(px(16.0))
                    .rounded(px(10.0))
                    .bg(palette.button_primary)
                    .text_color(ui::white())
                    .text_size(px(14.0 * font_scale))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let t = this.now_ms(cx);
                        MobileBackCoordinator::handle_back(&mut this.state, t);
                        cx.notify();
                    }))
                    .child(a11y_bounds_probe(
                        "mobile.page.not_found_back_btn",
                        a11y_bounds.clone(),
                    ))
                    .child(Key::MobileShellBackLabel.t(locale)),
            );
        return page_col.child(not_found_body);
    }

    if in_trash {
        let scoped = crate::encode_scoped_doc_target(ws_id, doc_id);
        let restore_ws = ws_id.to_string();
        let restore_doc_id = doc_id.to_string();
        let restore_id = format!("mobile.page.trash_restore_btn.{scoped}");
        let delete_ws = ws_id.to_string();
        let delete_doc_id = doc_id.to_string();
        let delete_id = format!("mobile.page.trash_delete_btn.{scoped}");
        let delete_trigger = delete_id.clone();

        let restore_btn = div()
            .id(restore_id.clone())
            .snapshot(
                ui::snap_id!("{restore_id}"),
                Some(ui::snap_id!("mobile.shell.root")),
            )
            .relative()
            .h(px(44.0))
            .min_w(px(64.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(palette.bg_surface)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0 * font_scale))
            .text_color(palette.text_primary)
            .on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                if this.state.can_write_doc(&restore_ws, &restore_doc_id) {
                    this.restore_doc_action(&restore_ws, &restore_doc_id, t);
                }
                cx.notify();
            }))
            .child(a11y_bounds_probe_border(
                restore_id,
                a11y_bounds.clone(),
                1.0,
            ))
            .child(Key::MobileShellRestoreDocLabel.t(locale));

        let delete_btn = div()
            .id(delete_id.clone())
            .snapshot(
                ui::snap_id!("{delete_id}"),
                Some(ui::snap_id!("mobile.shell.root")),
            )
            .relative()
            .h(px(44.0))
            .min_w(px(88.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(palette.danger)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0 * font_scale))
            .text_color(ui::white())
            .on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.request_delete_doc_scoped(
                    &delete_ws,
                    &delete_doc_id,
                    Some(&delete_trigger),
                    t,
                );
                cx.notify();
            }))
            .child(a11y_bounds_probe(delete_id, a11y_bounds.clone()))
            .child(Key::MobileShellDeletePermanentlyLabel.t(locale));

        let actions = row_dir(dir)
            .gap(px(8.0))
            .children(writable.then_some(restore_btn))
            .children(writable.then_some(delete_btn));
        let badge = div()
            .text_size(px(12.0 * font_scale))
            .text_color(palette.danger)
            .align_start_for(dir)
            .child(Key::MobileShellInTrashBadge.t(locale));
        let banner = if viewport_w >= 360.0 {
            row_dir(dir)
                .id("mobile.page.trash_banner")
                .snapshot(
                    ui::snap_id!("mobile.page.trash_banner"),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
                .w_full()
                .p(px(if compact_h { 6.0 } else { 10.0 }))
                .rounded(px(10.0))
                .bg(palette.danger_soft)
                .justify_between()
                .gap(px(8.0))
                .child(badge)
                .child(actions)
                .into_any_element()
        } else {
            div()
                .id("mobile.page.trash_banner")
                .snapshot(
                    ui::snap_id!("mobile.page.trash_banner"),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
                .w_full()
                .p(px(if compact_h { 6.0 } else { 10.0 }))
                .rounded(px(10.0))
                .bg(palette.danger_soft)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(badge)
                .child(actions)
                .into_any_element()
        };
        chrome_strip = chrome_strip.child(banner);
    }

    let mut editor_host = div()
        .id("mobile.page.editor_host")
        .relative()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .overflow_hidden();
    if chrome.immersive {
        editor_host = super::page_immersive::immersive_canvas_taps(editor_host, cx);
    }
    if let Some(editor) = editor_entity {
        let editor_probe = editor.clone();
        // Record host geometry during prepaint before the cached editor prepaints so layout
        // changes apply on the same frame while steady shell repaints reuse the editor subtree.
        editor_host = editor_host
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let redraw = editor_probe.update(cx, |view, cx| {
                            view.set_embedded_rect(
                                bounds.origin.x.into(),
                                bounds.origin.y.into(),
                                bounds.size.width.into(),
                                bounds.size.height.into(),
                            );
                            let changed = view.refresh_embedded_ime_overlap(window, cx);
                            if changed {
                                cx.notify();
                            }
                            changed
                        });
                        if redraw {
                            window.request_animation_frame();
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(editor.cached(StyleRefinement::default().size_full()));
    } else {
        editor_host = editor_host.child(page_placeholder(state, doc_id, palette, locale));
    }
    if !in_trash
        && !state.page_readonly(doc_id)
        && state.page_session.keyboard_toolbar_visible
        && !keyboard_toolbar_actions.is_empty()
        && let Some(scope) = scope
        && let Some(bar) = super::page_contrib_bar::render_keyboard_toolbar_contrib_bar(
            doc_id,
            keyboard_toolbar_actions,
            scope,
            keyboard_bottom_inset,
            palette,
            dir,
            a11y_bounds,
            cx,
        )
    {
        editor_host = editor_host.child(bar);
    }
    if let Some(bar) = super::page_contrib_bar::render_edgeless_selection_contrib_bar(
        editor_actions,
        visible_edgeless_selection_actions,
        palette,
        dir,
        locale,
        a11y_bounds,
        cx,
    ) {
        editor_host = editor_host.child(bar);
    }

    page_col
        .children(in_trash.then_some(chrome_strip))
        .child(editor_host)
}

/// The place of the editor while `doc_id` has no content to show. It takes no input. A page
/// that the store is still reading stays blank.
fn page_placeholder(
    state: &MobileAppState,
    doc_id: &str,
    palette: MobilePalette,
    locale: Locale,
) -> impl IntoElement {
    let ws = state.active_workspace();
    // Content that no editor accepts is damaged.
    let damaged = ws.doc_crdt_revision(doc_id).map(|_| PageLoad::Failed);
    let (title, body) = match ws.page_load(doc_id).or(damaged) {
        None => (None, None),
        Some(PageLoad::Loading) => (None, Some(Key::MobileCollabReaderLoading)),
        Some(PageLoad::Missing) => (
            Some(Key::MobileShellDocNotFoundTitle),
            Some(Key::MobileShellDocNotFoundBody),
        ),
        Some(PageLoad::Failed) => (
            Some(Key::MobileCollabReaderUnavailableTitle),
            Some(Key::MobileCollabReaderUnavailableBody),
        ),
    };
    let font_scale = state.font_scale.max(0.5);
    div()
        .id("mobile.page.placeholder")
        .snapshot(
            ui::snap_id!("mobile.page.placeholder"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .flex_1()
        .min_h(px(0.0))
        .p(px(24.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .children(title.map(|title| {
            div()
                .text_size(px(18.0 * font_scale))
                .text_color(palette.text_primary)
                .child(title.t(locale))
        }))
        .children(body.map(|body| {
            div()
                .text_size(px(13.0 * font_scale))
                .text_color(palette.text_secondary)
                .child(body.t(locale))
        }))
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::Duration,
    };

    use affine_client::{DirectKind, Origin};
    use playground::overlays::{ActiveSelection, OverlayEvent};
    use ui::{
        Application, Bounds, Edges, HeadlessPlatform, HeadlessWindow, WindowBounds, WindowHandle,
        WindowInsets, WindowOptions, point, prelude::*, px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{Locale, MobileShellView, seed_showcase_state, state::MobileSheet};

    struct PageHost {
        app: ui::ApplicationHandle,
        platform: Rc<HeadlessPlatform>,
        headless: HeadlessWindow,
        window: WindowHandle<MobileShellView>,
        editor_notifies: Rc<Cell<usize>>,
        _editor_sub: Option<ui::Subscription>,
    }

    impl PageHost {
        fn open(doc_id: &str, origin: Origin, scale: f32, insets: Option<WindowInsets>) -> Self {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
            state.open_doc(doc_id, origin);
            let platform = HeadlessPlatform::new(390, 844, scale);
            let handle: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::default();
            let handle_out = handle.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_mobile_fonts(cx).expect("register mobile fonts");
                let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..WindowOptions::default()
                };
                let win = cx
                    .open_window(options, move |_, cx| {
                        cx.new(|cx| {
                            let mut shell = MobileShellView::new(state, cx);
                            if let Some(insets) = insets {
                                shell.set_insets_override(Some(insets));
                            }
                            shell
                        })
                    })
                    .expect("open headless window");
                *handle_out.borrow_mut() = Some(win);
            });
            let window = handle.borrow_mut().take().expect("window handle");
            let headless = platform
                .windows()
                .into_iter()
                .next()
                .expect("headless window");
            // Frame 1 creates and renders the embedded editor; settle any initial observer notify.
            headless.request_frame();
            platform.run_until_parked();
            headless.request_frame();
            platform.run_until_parked();

            let editor_notifies = Rc::new(Cell::new(0usize));
            let notifies_obs = editor_notifies.clone();
            let editor_sub = app
                .update(|cx| {
                    window.update(cx, |shell, _, cx| {
                        let editor = shell.page_editor().expect("page editor").clone();
                        cx.observe(&editor, move |_, _, _| {
                            notifies_obs.set(notifies_obs.get() + 1);
                        })
                    })
                })
                .expect("observe page editor");
            Self {
                app,
                platform,
                headless,
                window,
                editor_notifies,
                _editor_sub: Some(editor_sub),
            }
        }

        fn update_shell<R>(
            &self,
            f: impl FnOnce(
                &mut MobileShellView,
                &mut ui::Window,
                &mut ui::Context<MobileShellView>,
            ) -> R,
        ) -> R {
            self.app
                .update(|cx| self.window.update(cx, f).expect("update shell"))
        }

        fn frame(&self) {
            self.headless.request_frame();
            self.platform.run_until_parked();
        }

        fn reset_stats(&self) {
            self.editor_notifies.set(0);
            self.update_shell(|_, window, _| window.reset_layout_stats());
        }

        fn stats(&self) -> ui::LayoutStats {
            self.update_shell(|_, window, _| window.layout_stats())
        }

        fn editor_geometry(&self) -> (f32, f32, f32, f32, f32) {
            self.update_shell(|shell, window, cx| {
                let editor = shell.page_editor().expect("page editor").read(cx);
                let (origin, rect_size) = editor.canvas_rect(window);
                let title_world_y = editor
                    .flow_layout()
                    .and_then(|layout| layout.blocks.iter().find(|b| b.is_title_block).map(|b| b.y))
                    .expect("title block in flow layout");
                let a11y_title_y = shell
                    .published_a11y_tree()
                    .nodes
                    .get("mobile.page.title")
                    .expect("mobile.page.title a11y node")
                    .bounds
                    .y;
                (
                    f32::from(origin.x),
                    f32::from(origin.y),
                    f32::from(rect_size.width),
                    f32::from(rect_size.height),
                    a11y_title_y - (f32::from(origin.y) + title_world_y),
                )
            })
        }
    }

    mod memory_peer {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../client/tests/support/document_peer.rs"
        ));
    }

    #[test]
    fn page_header_shows_live_editor_presence() {
        use std::sync::Arc;

        use blocksuite_playground_doc::awareness::{
            AwarenessPayload, TextRangePoint, TextSelectionState,
        };

        let host = PageHost::open(
            "doc-arch",
            Origin::Direct(affine_client::DirectKind::Home),
            2.0,
            None,
        );
        host.update_shell(|shell, _, cx| {
            use crate::state::MobileAccountInfo;
            use affine_client::{AccountAccess, HostKind, WorkspaceSession, doc_sync::SyncWake};
            use affine_store::{AccountScope, CanonicalOrigin};

            let url = "https://cloud.example.com";
            let account = AccountScope {
                origin: CanonicalOrigin::parse(url).unwrap(),
                user_id: "local-writer".into(),
            };
            let mut session = WorkspaceSession::new(
                shell.state.active_workspace_id(),
                &account.user_id,
                13,
                HostKind::Native,
                "server",
                url,
                0,
            )
            .unwrap();
            session
                .bind_document_peer(Box::new(memory_peer::MemoryDocumentPeer::default()))
                .unwrap();
            shell.state.cloud.accounts.insert(
                account.clone(),
                MobileAccountInfo {
                    scope: account,
                    display_name: "Local writer".into(),
                    email: "writer@example.com".into(),
                    server_id: "server".into(),
                    plan_label: String::new(),
                    access: AccountAccess::Active,
                },
            );
            shell.set_editor_awareness_workspace(Some((
                session.awareness_workspace().unwrap(),
                SyncWake::default(),
            )));
            cx.notify();
        });
        host.frame();
        host.update_shell(|shell, _, cx| {
            let editor = shell.page_editor().unwrap().clone();
            editor.update(cx, |view, cx| {
                let mut peer = AwarenessPayload::new("Ada", "var(--affine-multi-players-purple)");
                peer.set_text_selection(
                    "doc-arch",
                    TextSelectionState::range(
                        TextRangePoint {
                            block_id: "b-arch-1".into(),
                            index: 3,
                            length: 0,
                        },
                        None,
                        false,
                    ),
                )
                .unwrap();
                let mut peers = Some(Arc::from([(31, peer)]));
                view.set_embedded_awareness(
                    "doc-arch",
                    "",
                    90,
                    |_| {},
                    async move || match peers.take() {
                        Some(next) => next,
                        None => std::future::pending().await,
                    },
                    cx,
                );
            });
        });
        host.platform.run_until_parked();
        host.frame();
        host.update_shell(|_, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("mobile.page.collaborators")
            );
        });

        host.update_shell(|shell, _, cx| {
            let editor = shell.page_editor().unwrap().clone();
            editor.update(cx, |view, cx| view.clear_embedded_awareness(cx));
        });
        host.frame();
        host.update_shell(|_, window, _| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("mobile.page.collaborators")
            );
        });
    }

    #[test]
    fn cached_editor_skips_rerender_on_shell_repaints_and_sheet_animation() {
        let host = PageHost::open("doc-journal", Origin::Journal, 1.0, None);

        // Non-occluding shell repaints must reuse the cached PlaygroundView every frame.
        for (label, mutate) in [
            (
                "header collaborator badge update",
                (|shell: &mut MobileShellView| {
                    shell
                        .state
                        .cloud
                        .upsert_collaborator_badge(1, "Ada", "#2563eb");
                }) as fn(&mut MobileShellView),
            ),
            ("journal week strip shift", |shell: &mut MobileShellView| {
                shell.state.shift_journal_strip(1);
            }),
            ("steady shell notify", |_shell: &mut MobileShellView| {}),
        ] {
            host.reset_stats();
            host.update_shell(|shell, _, cx| {
                mutate(shell);
                cx.notify();
            });
            host.frame();
            let stats = host.stats();
            assert_eq!(
                stats.views_built, 1,
                "{label}: only MobileShellView should rebuild (0 PlaygroundView rebuilds)"
            );
            assert_eq!(
                stats.views_reused, 1,
                "{label}: cached PlaygroundView must be reused"
            );
            assert_eq!(
                host.editor_notifies.get(),
                0,
                "{label}: editor must receive zero spurious notifications"
            );
        }

        // Opening an occluding MobileSheet transitions `reachable_mask` once under
        // `cfg(any(test, feature = "harness"))` (`retained.rs:835`); in release/non-harness builds
        // `reachable_mask_changed` is always false, and all subsequent animation frames reuse
        // the cached editor in both builds.
        host.update_shell(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            shell.state.open_sheet(MobileSheet::DocActions, now);
            cx.notify();
        });
        host.frame();
        // Second frame after the `.occlude()` transition settles `reachable_mask` under test.
        host.platform.advance_clock(Duration::from_millis(16));
        host.frame();
        for step in 0..4 {
            host.reset_stats();
            host.platform.advance_clock(Duration::from_millis(16));
            host.update_shell(|_, _, cx| cx.notify());
            host.frame();
            let stats = host.stats();
            assert_eq!(
                stats.views_built, 1,
                "sheet animation frame {step}: only MobileShellView should rebuild"
            );
            assert_eq!(
                stats.views_reused, 1,
                "sheet animation frame {step}: cached PlaygroundView must stay reused"
            );
            assert_eq!(host.editor_notifies.get(), 0, "sheet frame {step}");
        }
    }

    #[test]
    fn cached_editor_tracks_dynamic_host_bounds_and_keyboard_on_frame_one() {
        let journal = PageHost::open("doc-journal", Origin::Journal, 1.0, None);
        let (_, base_y, base_w, base_h, base_err) = journal.editor_geometry();
        assert!(
            base_y > 100.0,
            "journal header + week strip must push origin below 0: {base_y}"
        );
        assert!(
            base_err.abs() <= 0.01,
            "initial a11y title alignment err={base_err}"
        );

        // 1. Expand and collapse `journal_date_strip`: exact 0px sync on frame 1.
        journal.update_shell(|shell, _, cx| {
            assert!(shell.state.toggle_journal_calendar());
            cx.notify();
        });
        journal.frame();
        let (_, expanded_y, expanded_w, expanded_h, expanded_err) = journal.editor_geometry();
        let delta_y = expanded_y - base_y;
        assert!(
            delta_y > 100.0,
            "expanded calendar must shift origin down on frame 1: {delta_y}"
        );
        assert_eq!(expanded_w, base_w);
        assert!(
            ((base_h - expanded_h) - delta_y).abs() <= 1.0,
            "editor height must shrink by strip expansion on frame 1"
        );
        assert!(
            expanded_err.abs() <= 0.01,
            "expanded calendar a11y title bounds err={expanded_err}"
        );

        journal.update_shell(|shell, _, cx| {
            assert!(shell.state.toggle_journal_calendar());
            cx.notify();
        });
        journal.frame();
        let (_, collapsed_y, _, collapsed_h, collapsed_err) = journal.editor_geometry();
        assert_eq!(
            collapsed_y, base_y,
            "collapsed calendar restores origin on frame 1"
        );
        assert_eq!(
            collapsed_h, base_h,
            "collapsed calendar restores height on frame 1"
        );
        assert!(collapsed_err.abs() <= 0.01);

        // 2. Toggle `trash_banner` on a standard page: exact 0px sync on frame 1, no (0,0) jump.
        let page = PageHost::open("doc-arch", Origin::Direct(DirectKind::AllDocs), 1.0, None);
        let (_, normal_y, _, normal_h, normal_err) = page.editor_geometry();
        assert_eq!(normal_y, 52.0, "header height is 52px");
        assert!(normal_err.abs() <= 0.01);

        page.update_shell(|shell, _, cx| {
            shell
                .state
                .active_workspace_mut()
                .doc_mut("doc-arch")
                .expect("doc-arch")
                .trashed = true;
            cx.notify();
        });
        page.frame();
        let (_, trashed_y, _, trashed_h, trashed_err) = page.editor_geometry();
        assert!(
            trashed_y > normal_y + 40.0,
            "trash banner must shift editor origin down on frame 1: {trashed_y}"
        );
        assert!(((normal_h - trashed_h) - (trashed_y - normal_y)).abs() <= 1.0);
        assert!(
            trashed_err.abs() <= 0.01,
            "trashed a11y title err={trashed_err}"
        );

        page.update_shell(|shell, _, cx| {
            shell
                .state
                .active_workspace_mut()
                .doc_mut("doc-arch")
                .expect("doc-arch")
                .trashed = false;
            cx.notify();
        });
        page.frame();
        let (_, restored_y, _, restored_h, restored_err) = page.editor_geometry();
        assert_eq!(restored_y, normal_y);
        assert_eq!(restored_h, normal_h);
        assert!(restored_err.abs() <= 0.01);

        // 3. Software keyboard `insets_override` continuous ramp 100 -> 250 -> 300px -> steady.
        page.update_shell(|shell, window, cx| {
            let editor = shell.page_editor().expect("page editor").clone();
            editor.update(cx, |pv, cx| {
                pv.dispatch_overlay(
                    OverlayEvent::SetSelection(Some(ActiveSelection::caret("b-arch-1", 0))),
                    window,
                    cx,
                );
            });
            cx.notify();
        });
        page.frame();

        for (kb_height, label) in [
            (100.0, "keyboard 100px"),
            (250.0, "keyboard 250px"),
            (300.0, "keyboard 300px"),
        ] {
            page.reset_stats();
            page.update_shell(|shell, _, cx| {
                shell.set_insets_override(Some(WindowInsets {
                    ime: Edges {
                        bottom: px(kb_height),
                        ..Edges::default()
                    },
                    ..WindowInsets::default()
                }));
                cx.notify();
            });
            page.frame();
            let (_, oy, _, _, a11y_err) = page.editor_geometry();
            assert_eq!(oy, 52.0, "{label}: no (0,0) origin jump");
            assert!(a11y_err.abs() <= 0.01, "{label}: a11y title err={a11y_err}");
            assert!(
                page.stats().views_built >= 2,
                "{label}: keyboard height change must refresh cached editor on frame 1"
            );
        }

        // Steady frames at 300px: `sync_host_keyboard` triggers zero notifications immediately,
        // and once the prior transition's in-draw dirty entry drains, every steady shell repaint
        // reuses the cached editor.
        page.reset_stats();
        page.update_shell(|_, _, cx| cx.notify());
        page.frame();
        assert_eq!(
            page.editor_notifies.get(),
            0,
            "first steady 300px frame must emit zero editor notifications"
        );
        for steady in 0..3 {
            page.reset_stats();
            page.update_shell(|_, _, cx| cx.notify());
            page.frame();
            assert_eq!(
                page.editor_notifies.get(),
                0,
                "steady 300px frame {steady}: zero editor notifications"
            );
            assert_eq!(
                page.stats().views_built,
                1,
                "steady 300px frame {steady}: only MobileShellView rebuilds"
            );
            assert_eq!(
                page.stats().views_reused,
                1,
                "steady 300px frame {steady}: cached PlaygroundView reused"
            );
        }
    }

    #[test]
    fn cached_editor_fractional_logical_height_has_zero_notify_loop() {
        // Choose `safe_area.top` so `editor_host` height is `692.75px` (and device-pixel-snapped
        // fractional logical heights on `2.625x`, `2.75x`, `3x`, plus exact `692.75px` on `4x`).
        let safe_top = 844.0 - 52.0 - crate::state::TAB_BAR_HEIGHT - 692.75;
        let expected_origin_y = safe_top + 52.0;
        let fractional_insets = WindowInsets {
            safe_area: Edges {
                top: px(safe_top),
                ..Edges::default()
            },
            ..WindowInsets::default()
        };
        for scale in [2.625, 2.75, 3.0, 4.0] {
            let host = PageHost::open(
                "doc-arch",
                Origin::Direct(DirectKind::AllDocs),
                scale,
                Some(fractional_insets.clone()),
            );
            let (_, oy, _, ch, a11y_err) = host.editor_geometry();
            let device_px = 1.0 / scale;
            assert!(
                (oy - expected_origin_y).abs() <= device_px + 0.01,
                "scale={scale}: origin must stay within 1 device px of {expected_origin_y}, got {oy}"
            );
            assert_eq!(
                ch, 692.0,
                "scale={scale}: floored canvas_rect height for fractional 692.xx host must be 692.0"
            );
            assert!(a11y_err.abs() <= 0.01, "scale={scale}: a11y err={a11y_err}");

            host.reset_stats();
            for frame_idx in 0..6 {
                host.frame();
                assert_eq!(
                    host.editor_notifies.get(),
                    0,
                    "scale={scale} frame {frame_idx}: fractional height must not trigger notify loop"
                );
            }
            let idle_stats = host.stats();
            assert_eq!(
                idle_stats.views_built, 0,
                "scale={scale}: idle frames at 692.75px must build zero views"
            );

            // Shell repaint at fractional height must still hit cached PlaygroundView.
            host.reset_stats();
            host.update_shell(|_, _, cx| cx.notify());
            host.frame();
            let repaint_stats = host.stats();
            assert_eq!(repaint_stats.views_built, 1, "scale={scale}: shell only");
            assert_eq!(
                repaint_stats.views_reused, 1,
                "scale={scale}: editor cached"
            );
            assert_eq!(
                host.editor_notifies.get(),
                0,
                "scale={scale}: zero editor notifies"
            );
        }
    }

    #[test]
    fn long_doc_page_keeps_trash_banner_and_not_found_states() {
        use crate::{MobileDocBlock, state::PAGE_TITLE_SCROLL_Y};

        let page = PageHost::open("doc-arch", Origin::Direct(DirectKind::AllDocs), 1.0, None);
        let (_, normal_y, _, normal_h, _) = page.editor_geometry();
        page.update_shell(|shell, _, cx| {
            let doc = shell
                .state
                .active_workspace_mut()
                .doc_mut("doc-arch")
                .expect("doc-arch");
            doc.blocks = (0..120)
                .map(|i| MobileDocBlock::Paragraph {
                    id: format!("p{i}"),
                    text: format!("Line {i}"),
                })
                .collect();
            cx.notify();
        });
        page.frame();

        // (trashed, editor y shifted by the trash banner)
        for (trashed, banner) in [(false, false), (true, true), (false, false)] {
            page.update_shell(|shell, _, cx| {
                shell
                    .state
                    .active_workspace_mut()
                    .doc_mut("doc-arch")
                    .expect("doc-arch")
                    .trashed = trashed;
                cx.notify();
            });
            page.frame();
            let (_, y, _, h, err) = page.editor_geometry();
            if banner {
                assert!(y > normal_y + 40.0, "trashed={trashed}: banner y={y}");
                assert!(((normal_h - h) - (y - normal_y)).abs() <= 1.0);
            } else {
                assert_eq!((y, h), (normal_y, normal_h), "trashed={trashed}");
            }
            assert!(err.abs() <= 0.01, "trashed={trashed}: a11y title err={err}");
            page.update_shell(|shell, _, _| {
                assert_eq!(
                    shell
                        .state
                        .doc_by_id("doc-arch")
                        .expect("doc-arch")
                        .blocks
                        .len(),
                    120
                );
                for (scroll, shows) in [(0.0, false), (PAGE_TITLE_SCROLL_Y, true)] {
                    assert_eq!(
                        shell.state.page_header_shows_title("doc-arch", scroll),
                        shows,
                        "trashed={trashed} scroll={scroll}"
                    );
                }
            });
        }

        page.update_shell(|shell, _, cx| {
            shell
                .state
                .active_workspace_mut()
                .docs_mut()
                .retain(|doc| doc.id != "doc-arch");
            cx.notify();
        });
        page.frame();
        page.update_shell(|shell, _, _| {
            assert!(
                shell
                    .published_a11y_tree()
                    .nodes
                    .contains_key("mobile.page.not_found_back_btn"),
                "a removed doc renders the not-found page"
            );
        });
    }
}
