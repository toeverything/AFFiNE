//! Cached Home document list and viewport geometry shared by `views::tabs` and `a11y`.

use std::sync::Arc;

use crate::{
    state::{MobileAppState, cached},
    strings::MobileLocale,
};

/// Header (`56`) plus tab bar (`64`) heights around the Home scroll viewport.
const CHROME_H: f32 = 56.0 + 64.0;
/// `text_size(12.0)` section label (`19.0`) plus `gap(6.0)` above the section body.
const SECTION_HEADER_H: f32 = 25.0;
/// Top and bottom `1.0` borders around `recent_list`.
const LIST_BORDER_H: f32 = 2.0;
/// Maximum number of favorite cards rendered on Home.
const HOME_FAVORITES: usize = 2;

/// One recent-document row on Home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HomeDocRow {
    pub id: String,
    pub title: String,
    pub body_preview: String,
}

/// Cached favorites and non-trashed recent documents of the active workspace.
#[derive(Debug, Default)]
pub(crate) struct HomeModel {
    pub favorites: Vec<(String, String)>,
    pub recent: Vec<HomeDocRow>,
}

pub(crate) struct HomeKey {
    workspace_id: String,
    locale: MobileLocale,
    docs_rev: u64,
}

impl HomeKey {
    fn matches(&self, state: &MobileAppState) -> bool {
        let ws = state.active_workspace();
        self.docs_rev == ws.docs_revision()
            && self.locale == state.locale()
            && self.workspace_id == ws.scope.workspace_id
    }
}

/// Cached Home favorites and document rows; rebuilt only when documents, workspace, or locale change.
pub(crate) fn home_model(state: &MobileAppState) -> Arc<HomeModel> {
    let ws = state.active_workspace();
    let locale = state.locale();
    let docs_rev = ws.docs_revision();
    cached(
        &ws.derived.home,
        ws.derived.home_builds(),
        |key| key.matches(state),
        || {
            let mut favorites = Vec::with_capacity(HOME_FAVORITES);
            let mut recent = Vec::new();
            for doc in ws.docs() {
                if doc.trashed {
                    continue;
                }
                let title = doc.display_title(locale);
                if doc.is_favorite && favorites.len() < HOME_FAVORITES {
                    favorites.push((doc.id.clone(), title.clone()));
                }
                recent.push(HomeDocRow {
                    id: doc.id.clone(),
                    title,
                    body_preview: doc.body_preview.clone(),
                });
            }
            let key = HomeKey {
                workspace_id: ws.scope.workspace_id.clone(),
                locale,
                docs_rev,
            };
            (key, HomeModel { favorites, recent })
        },
    )
}

/// Content geometry of the Home scroll viewport for `effective_h` and document counts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HomeGeometry {
    pub compact: bool,
    pub tight_portrait: bool,
    pub row_h: f32,
    pub fav_card_h: f32,
    pub pad: f32,
    pub gap: f32,
    pub avail_h: f32,
    pub shown_docs: usize,
    pub list_top: f32,
    pub overscan_px: f32,
    pub max_scroll: f32,
}

impl HomeGeometry {
    pub(crate) fn new(effective_h: f32, has_favorites: bool, doc_count: usize) -> Self {
        let compact = effective_h < 460.0;
        let tight_portrait = !compact && effective_h < 620.0;
        let row_h = if compact {
            46.0
        } else if tight_portrait {
            78.0
        } else {
            84.0
        };
        let fav_card_h = if compact { 64.0 } else { 87.0 };
        let avail_h = (effective_h - CHROME_H).max(44.0);
        let pad = if compact || tight_portrait {
            10.0
        } else {
            16.0
        };
        let gap = if tight_portrait { 8.0 } else { 14.0 };
        let fav_h = SECTION_HEADER_H + if has_favorites { fav_card_h } else { 0.0 };
        let shown_docs = if compact { doc_count.min(2) } else { doc_count };
        let recent_h = SECTION_HEADER_H + (shown_docs as f32) * row_h + LIST_BORDER_H;
        let content_h = if compact {
            pad * 2.0 + fav_h.max(recent_h)
        } else {
            pad * 2.0 + fav_h + gap + recent_h
        };
        let list_top = if compact {
            pad + SECTION_HEADER_H + 1.0
        } else {
            pad + fav_h + gap + SECTION_HEADER_H + 1.0
        };
        Self {
            compact,
            tight_portrait,
            row_h,
            fav_card_h,
            pad,
            gap,
            avail_h,
            shown_docs,
            list_top,
            overscan_px: 2.0 * row_h,
            max_scroll: (content_h - avail_h).max(0.0),
        }
    }
}

/// Clamp `scroll_y` into `0.0..=max_scroll`, resetting non-finite values to `0.0`.
pub(crate) fn clamp_scroll(scroll_y: f32, max_scroll: f32) -> f32 {
    if scroll_y.is_finite() {
        scroll_y.clamp(0.0, max_scroll.max(0.0))
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::{HomeGeometry, clamp_scroll};
    use crate::explorer_model::row_window_overscan;

    #[test]
    fn home_window_mounts_only_visible_rows_and_clamps_non_finite_or_overshot_scroll() {
        // (doc_count, viewport_h, scroll_y, expected_range, expected_clamped)
        let cases = [
            (0usize, 844.0_f32, 0.0_f32, 0..0, 0.0_f32),
            (3, 844.0, 0.0, 0..3, 0.0),
            (3, 844.0, 20_000.0, 0..3, 0.0),
            (3, 844.0, f32::NAN, 0..3, 0.0),
            (1_000, 844.0, 0.0, 0..9, 0.0),
            (1_000, 844.0, 20_000.0, 234..247, 20_000.0),
            (1_000, 844.0, 1.0e9, 989..1_000, 83_461.0),
            (1_000, 390.0, 20_000.0, 0..2, 0.0),
        ];
        for (count, vp_h, raw_scroll, expected_range, expected_scroll) in cases {
            let g = HomeGeometry::new(vp_h, true, count);
            let clamped = clamp_scroll(raw_scroll, g.max_scroll);
            assert_eq!(clamped, expected_scroll, "count={count} vp_h={vp_h}");
            let win = row_window_overscan(
                g.shown_docs,
                g.row_h,
                g.list_top,
                clamped,
                g.avail_h,
                g.overscan_px,
            );
            assert_eq!(
                win.visible_range, expected_range,
                "count={count} vp_h={vp_h}"
            );
            assert_eq!(
                win.leading_spacer
                    + (win.visible_range.len() as f32) * g.row_h
                    + win.trailing_spacer,
                (g.shown_docs as f32) * g.row_h
            );
        }
    }
}
