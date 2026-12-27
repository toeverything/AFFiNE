//! Sheet body dispatch for [`MobileSheet`] variants.

use ui::{
    Context, Direction, Div, FocusHandle, InteractiveElement, ParentElement, Styled, Window, div,
    px,
};
use ui_i18n::Locale;

use crate::state::{MobileAppState, MobileSheet};

use super::{A11yBoundsMap, MobilePalette, MobileShellView};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_sheet_content(
    state: &mut MobileAppState,
    sheet_kind: MobileSheet,
    contributed_view: Option<ui::AnyElement>,
    overlay_safe: ui_kit::LogicalEdges<ui::Pixels>,
    viewport_h: f32,
    compact: bool,
    now_ms: f64,
    accepts_input: bool,
    text_focus: (&FocusHandle, bool),
    contrib_focus: &FocusHandle,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> Div {
    let mut content = div().w_full().flex().flex_col().gap(px(10.0));

    match sheet_kind {
        MobileSheet::LocationAndTrail => {
            content = super::location_trail::append_location_and_trail_content(
                content,
                state,
                compact,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            );
        }
        MobileSheet::WorkspaceSelector => {
            content = content.child(
                super::workspace_selector::render_workspace_selector_content(
                    state,
                    compact,
                    accepts_input,
                    palette,
                    dir,
                    locale,
                    a11y_bounds,
                    cx,
                ),
            );
        }
        MobileSheet::ExplorerDocActions | MobileSheet::ExplorerMenu => {
            use super::explorer_cards::{docs_menu_actions, menu_actions, render_menu};
            let env = super::explorer_rows::ExplorerEnv {
                palette,
                dir,
                locale,
                a11y_bounds,
            };
            content = content.child(if sheet_kind == MobileSheet::ExplorerMenu {
                render_menu(
                    &docs_menu_actions(locale),
                    MobileShellView::perform_docs_menu_action,
                    env,
                    accepts_input,
                    cx,
                )
            } else {
                render_menu(
                    &menu_actions(state),
                    MobileShellView::perform_explorer_menu_action,
                    env,
                    accepts_input,
                    cx,
                )
            });
        }
        MobileSheet::DocActions => {
            content = content.child(super::sheet_actions::render_doc_actions_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Export => {
            content = content.child(super::native_export::render_sheet(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::ConfirmDeleteDoc | MobileSheet::ConfirmTrashDoc => {
            content = content.child(super::sheet_actions::render_confirm_delete_content(
                state,
                sheet_kind == MobileSheet::ConfirmTrashDoc,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Toc => {
            let toc_viewport = if state.sheet_extent.viewport > 0.0 {
                state.sheet_extent.viewport
            } else {
                viewport_h
            };
            content = content.child(super::toc_sheet::render_toc_content(
                state,
                toc_viewport,
                accepts_input,
                palette,
                dir,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::JournalConflicts => {
            content = content.child(super::journal_conflicts::render_journal_conflicts_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::JournalConflictOps => {
            content = content.child(
                super::journal_conflicts::render_journal_conflict_ops_content(
                    state,
                    accepts_input,
                    palette,
                    dir,
                    locale,
                    a11y_bounds,
                    cx,
                ),
            );
        }
        MobileSheet::AppearancePicker
        | MobileSheet::FontStylePicker
        | MobileSheet::LanguagePicker => {
            if let Some(kind) = sheet_kind.setting_picker() {
                content = content.child(super::settings::render_setting_picker_content(
                    state,
                    kind,
                    accepts_input,
                    palette,
                    dir,
                    a11y_bounds,
                    cx,
                ));
            }
        }
        MobileSheet::Experimental => {
            content = content.child(super::experimental_sheet::render_experimental_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::DocInfo => {
            let horizontal = overlay_safe.inline_start
                + overlay_safe.inline_end
                + px(2.0 * super::sheet_motion::sheet_content_padding(viewport_h));
            let content_width = f32::from(window.viewport_size().width - horizontal);
            content = content.child(super::doc_info_sheet::render_doc_info_content(
                state,
                (viewport_h, content_width),
                accepts_input,
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            ));
        }
        MobileSheet::JournalActivity => {
            content = content.child(
                super::journal_activity_sheet::render_journal_activity_content(
                    state,
                    viewport_h,
                    accepts_input,
                    palette,
                    dir,
                    locale,
                    a11y_bounds,
                    cx,
                ),
            );
        }
        MobileSheet::SignIn => {
            content = content.child(super::sign_in_sheet::render_sign_in_content(
                state,
                compact,
                now_ms,
                accepts_input,
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            ));
        }
        MobileSheet::AddServer => {
            content = content.child(super::workspace_selector::render_add_server_content(
                state,
                accepts_input,
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            ));
        }
        MobileSheet::Account => {
            content = content.child(super::cloud_sheets::render_account_content(
                state,
                compact,
                viewport_h,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::ConfirmSignOut => {
            content = content.child(super::cloud_sheets::render_confirm_sign_out_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::EnableCloud => {
            content = content.child(super::cloud_sheets::render_enable_cloud_content(
                state,
                compact,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Members => {
            content = content.child(super::members_sheet::render_members_content(
                state,
                accepts_input,
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            ));
        }
        MobileSheet::InviteAccept => {
            content = content.child(super::members_sheet::render_invite_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Share => {
            content = content.child(super::share_sheet::render_share_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::History => {
            content = content.child(super::history_sheet::render_history_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Comments => {
            content = content.child(super::comments_sheet::render_comments_content(
                state,
                accepts_input,
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            ));
        }
        MobileSheet::Notifications => {
            content = content.child(super::notifications_sheet::render_notifications_content(
                state,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        MobileSheet::Contributed => {
            if let Some(view) = contributed_view {
                content = content.child(div().w_full().track_focus(contrib_focus).child(view));
            }
        }
        MobileSheet::None => {}
    }

    content
}
