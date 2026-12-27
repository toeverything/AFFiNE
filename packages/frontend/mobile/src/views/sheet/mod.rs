//! Closed-form animated mobile bottom sheets (`Location & Trail`,
//! `WorkspaceSelector`, `Experimental`, `DocActions` and its `Doc Info`, `Table of contents`,
//! and journal conflict sheets) with closing-transition content retention and input release.

mod content;
mod location_trail;

use ui::{Context, Direction, FocusHandle, Window};
use ui_i18n::Locale;

use crate::{
    contributions::ContributedPresentation,
    state::{MobileAppState, MobileSheet},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, cloud_sheets,
    comments_sheet, doc_info_sheet, experimental_sheet, explorer_cards, explorer_rows,
    history_sheet, journal_activity_sheet, journal_conflicts, members_sheet, native_export,
    notifications_sheet, row_dir, settings, share_sheet, sheet_actions, sheet_motion,
    sign_in_sheet, toc_sheet, workspace_selector,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_active_sheet(
    state: &mut MobileAppState,
    sheet_kind: MobileSheet,
    contributed_title: Option<&'static str>,
    contributed_view: Option<ui::AnyElement>,
    contributed_presentation: ContributedPresentation,
    overlay_safe: ui_kit::LogicalEdges<ui::Pixels>,
    viewport_h: f32,
    (safe_bottom, ime_bottom): (f32, f32),
    now_ms: f64,
    progress: f32,
    accepts_input: bool,
    text_focus: (&FocusHandle, bool),
    contrib_focus: &FocusHandle,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    if sheet_kind == MobileSheet::Contributed {
        match contributed_presentation {
            ContributedPresentation::FullScreen => {
                return super::sheet_motion::render_fullscreen_overlay(
                    contributed_view,
                    overlay_safe,
                    accepts_input,
                    contrib_focus,
                    palette.bg_canvas,
                    dir,
                    a11y_bounds,
                    cx,
                );
            }
            ContributedPresentation::BottomDock { captures_input } => {
                return super::sheet_motion::render_bottom_dock(
                    contributed_view,
                    progress,
                    accepts_input,
                    captures_input,
                    contrib_focus,
                    a11y_bounds,
                    cx,
                );
            }
            ContributedPresentation::BottomSheet => {}
        }
    }
    let dark = state.resolved_theme() == ui_tokens::ThemeMode::Dark;
    let panel_bg = if dark {
        palette.bg_canvas
    } else {
        palette.bg_elevated
    };
    let palette = if dark {
        MobilePalette {
            bg_canvas: palette.bg_surface,
            ..palette
        }
    } else {
        palette
    };
    let palette = if matches!(
        sheet_kind,
        MobileSheet::DocActions | MobileSheet::Export | MobileSheet::Toc | MobileSheet::DocInfo
    ) {
        let theme = state.resolved_theme();
        MobilePalette {
            accent: ui::rgba(ui_tokens::tokens::theme(theme).link.to_u32()).into(),
            danger: if sheet_kind == MobileSheet::DocActions && theme == ui_tokens::ThemeMode::Light
            {
                palette.danger.blend(palette.text_primary.opacity(0.12))
            } else {
                palette.danger
            },
            ..palette
        }
    } else {
        palette
    };
    let compact = viewport_h < 460.0;

    let content = content::render_sheet_content(
        state,
        sheet_kind,
        contributed_view,
        overlay_safe,
        viewport_h,
        compact,
        now_ms,
        accepts_input,
        text_focus,
        contrib_focus,
        palette,
        dir,
        locale,
        a11y_bounds,
        window,
        cx,
    );

    super::sheet_motion::render_sheet_frame(
        state,
        sheet_kind,
        contributed_title,
        viewport_h,
        overlay_safe.top.into(),
        // A panel sits on the keyboard while it shows, and `Export` also clears the bottom safe
        // area: the larger of the two, as `WindowInsets::effective` takes it.
        if sheet_kind == MobileSheet::Export {
            safe_bottom
        } else {
            0.0
        }
        .max(ime_bottom),
        ime_bottom > 0.0,
        progress,
        accepts_input,
        palette,
        panel_bg,
        dir,
        locale,
        a11y_bounds,
        content,
        cx,
    )
}
