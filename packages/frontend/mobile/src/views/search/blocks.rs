//! The block hits of `Search`: the queries that go to the block search source of the host, and
//! one row for each block, with the title of its document above the highlighted snippet of the
//! block text.

use std::{cell::RefCell, rc::Rc, time::Duration};

use affine_client::{ClientError, DirectKind, Origin};
use ui::{
    Context, Direction, ElementId, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, svg,
};
use ui_tokens::icons;

use crate::state::{BlockRow, BlockSearch, MobileAppState};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    highlight::{render_highlighted_line, snippet_window_utf16},
    row_dir,
};

/// Height of one block row: the document title line and the snippet line.
pub(super) const BLOCK_ROW_H: f32 = 64.0;
/// The most UTF-16 units of a snippet line.
const SNIPPET_UTF16: usize = 44;

/// The pause after the last keystroke before a query goes to the source.
const QUERY_PAUSE: Duration = Duration::from_millis(120);

fn is_canceled_error(error: &ClientError) -> bool {
    matches!(error, ClientError::Host(message) if message == "block search canceled")
}

/// Send the query of the `Search` route to the block search source when it changed. The answer
/// applies only while the source, the workspace, and the query are still those it answers.
pub(super) fn query_search_blocks(state: &mut MobileAppState, cx: &mut Context<MobileShellView>) {
    let workspace = state.active_workspace().scope.workspace_id.clone();
    let blocks = &mut state.block_search;
    if state.search_query.trim().is_empty() {
        blocks.clear_answer();
        return;
    }
    let (Some(query), Some(search)) = (
        blocks.next_query(&workspace, &state.search_query),
        blocks.source.clone(),
    ) else {
        return;
    };
    let key = (workspace, query);
    let fact_workspace = crate::telemetry_hub::FactWorkspace::for_request(state.active_workspace());
    let blocks = &mut state.block_search;
    blocks.sent = Some(key.clone());
    blocks.sent_gen = blocks.sent_gen.wrapping_add(1);
    let sent_gen = blocks.sent_gen;
    let is_current = move |shell: &MobileShellView,
                           search: &BlockSearch,
                           key: &(String, String),
                           sent_gen: u64| {
        let blocks = &shell.state.block_search;
        blocks.sent_gen == sent_gen
            && blocks.sent.as_ref() == Some(key)
            && blocks
                .source
                .as_ref()
                .is_some_and(|active| Rc::ptr_eq(active, search))
    };
    let pause = cx.background_executor().timer(QUERY_PAUSE);
    cx.spawn(async move |view, cx| {
        pause.await;
        let sent = view.update(cx, |shell, _| {
            let current = is_current(shell, &search, &key, sent_gen);
            if current {
                let chars = key.1.chars().count();
                let ws = fact_workspace.as_ref();
                crate::telemetry_hub::search_sent(&shell.state, ws, chars, sent_gen);
            }
            current
        });
        if !sent.unwrap_or(false) {
            return;
        }
        let answer = search(key.1.clone()).await;
        let _ = view.update(cx, |shell, cx| {
            if !is_current(shell, &search, &key, sent_gen) {
                let ws = fact_workspace.as_ref();
                crate::telemetry_hub::search_answered(&shell.state, ws, sent_gen, "stale", 0);
                return;
            }
            let (outcome, hits) = match &answer {
                Ok(hits) => ("ok", hits.len()),
                Err(error) if is_canceled_error(error) => ("canceled", 0),
                Err(_) => ("failed", 0),
            };
            let ws = fact_workspace.as_ref();
            crate::telemetry_hub::search_answered(&shell.state, ws, sent_gen, outcome, hits);
            let blocks = &mut shell.state.block_search;
            match answer {
                Ok(hits) => {
                    let (workspace, query) = key;
                    blocks.apply_answer(workspace, query, hits);
                    cx.notify();
                }
                Err(error) if is_canceled_error(&error) => {
                    blocks.sent = None;
                    cx.notify();
                }
                Err(_) => {
                    // The hits of the last answer stay. `sent` stays on store/unload errors so a
                    // memory warning never triggers an immediate index rebuild on the next frame.
                }
            }
        });
    })
    .detach();
}

/// Cached display row for `Search` block hits, holding pre-windowed snippets and shared strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BlockSearchRow {
    row_id: String,
    doc_id: SharedString,
    block_id: SharedString,
    title: SharedString,
    text: String,
    spans: Vec<(usize, usize)>,
}

#[derive(Default)]
struct BlockSearchRowCache {
    cache_rev: Option<(u64, u64, u64, u64)>,
    len: usize,
    rows: Rc<[BlockSearchRow]>,
    builds: u64,
}

impl BlockSearchRowCache {
    fn resolve(&mut self, source: &[BlockRow]) -> Rc<[BlockSearchRow]> {
        let rev = source.first().map(|row| row.cache_rev);
        if rev.is_some() && self.cache_rev == rev && self.len == source.len() {
            return Rc::clone(&self.rows);
        }
        self.builds += 1;
        let built: Rc<[BlockSearchRow]> = source
            .iter()
            .map(|row| {
                let (text, spans) = snippet_window_utf16(&row.text, &row.spans, SNIPPET_UTF16);
                BlockSearchRow {
                    row_id: row.id.clone(),
                    doc_id: SharedString::from(row.doc_id.clone()),
                    block_id: SharedString::from(row.block_id.clone()),
                    title: SharedString::from(row.title.clone()),
                    text,
                    spans,
                }
            })
            .collect::<Vec<_>>()
            .into();
        self.cache_rev = rev;
        self.len = source.len();
        self.rows = Rc::clone(&built);
        built
    }
}

thread_local! {
    static BLOCK_SEARCH_ROW_CACHE: RefCell<BlockSearchRowCache> = RefCell::default();
}

#[inline]
fn block_row_element_id(idx: usize) -> ElementId {
    ("mobile.search.block", idx).into()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_block_list(
    rows: impl AsRef<[BlockRow]>,
    start_y: f32,
    scroll_y: f32,
    avail_h: f32,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let cached_rows =
        BLOCK_SEARCH_ROW_CACHE.with(|cache| cache.borrow_mut().resolve(rows.as_ref()));
    let mut list = div()
        .w_full()
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (idx, row) in cached_rows.iter().enumerate() {
        let row_y = start_y + idx as f32 * BLOCK_ROW_H;
        let in_view = row_y >= scroll_y - 0.5 && row_y + BLOCK_ROW_H <= scroll_y + avail_h - 12.0;
        let doc_id = row.doc_id.clone();
        let block_id = row.block_id.clone();
        let mut item = div()
            .id(block_row_element_id(idx))
            .relative()
            .w_full()
            .h(px(BLOCK_ROW_H))
            .flex_shrink(0.0)
            .px(px(12.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .overflow_hidden()
            .on_click(cx.listener(move |this, _, _, cx| {
                let origin = Origin::Direct(DirectKind::Search);
                this.state.open_doc_block(&doc_id, &block_id, origin);
                cx.notify();
            }))
            .child(a11y_bounds_probe(row.row_id.clone(), a11y_bounds.clone()))
            .child(
                row_dir(dir)
                    .w_full()
                    .gap(px(6.0))
                    .overflow_hidden()
                    .child(
                        svg()
                            .data(icons::PAGE.svg.as_bytes())
                            .w(px(14.0))
                            .h(px(14.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .align_start_for(dir)
                            .child(row.title.clone()),
                    ),
            )
            .child(render_highlighted_line(
                &row.text,
                &row.spans,
                14.0,
                palette.text_primary,
                palette.accent,
                palette.accent_soft,
                dir,
            ));
        if in_view {
            item = item.snapshot(
                ui::snap_id!("mobile.search.block.{}.{}", row.doc_id, row.block_id),
                Some(ui::snap_id!("mobile.shell.root")),
            );
        }
        if idx > 0 {
            item = item.border_t(px(1.0)).border_color(palette.border);
        }
        list = list.child(item);
    }
    list
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use affine_client::search::{BlockSearchHit, SnippetPart};
    use ui::{Application, HeadlessPlatform, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        Locale, MobileTab, register_mobile_fonts, seed_showcase_state,
        state::{BLOCK_HIT_LIMIT, BlockSearchFuture},
    };

    fn sample_row(doc_id: &str, block_id: &str, cache_rev: (u64, u64, u64, u64)) -> BlockRow {
        BlockRow {
            id: format!("mobile.search.block.{doc_id}.{block_id}"),
            doc_id: doc_id.to_owned(),
            block_id: block_id.to_owned(),
            title: "Note".to_owned(),
            text: "violet quasar observation".to_owned(),
            spans: vec![(7, 13)],
            cache_rev,
        }
    }

    #[test]
    fn block_search_row_cache_hits_on_steady_revisions_and_rebuilds_on_change() {
        let mut cache = BlockSearchRowCache::default();
        let rows_a = vec![sample_row("doc-1", "b1", (1, 10, 20, 1))];
        let first = cache.resolve(&rows_a);
        assert_eq!(cache.builds, 1);

        let second = cache.resolve(&rows_a);
        assert_eq!(cache.builds, 1);
        assert!(Rc::ptr_eq(&first, &second));

        let rows_b = vec![sample_row("doc-1", "b1", (1, 11, 20, 2))];
        let third = cache.resolve(&rows_b);
        assert_eq!(cache.builds, 2);
        assert!(!Rc::ptr_eq(&first, &third));
    }

    #[test]
    fn thread_local_block_search_row_cache_does_not_collide_across_instances() {
        let hit = |snippet_text: &str| BlockSearchHit {
            doc_id: "doc-arch".into(),
            block_id: "b1".into(),
            snippet: vec![SnippetPart {
                text: snippet_text.into(),
                matched: true,
            }],
        };

        let mut first = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
        let ws_first = first.active_workspace().scope.workspace_id.clone();
        first.search_query = "quasar".into();
        first
            .block_search
            .apply_answer(ws_first, "quasar".into(), vec![hit("alpha quasar")]);
        let rows_first = first.search_block_rows("Untitled");

        let mut second = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
        let ws_second = second.active_workspace().scope.workspace_id.clone();
        second.search_query = "quasar".into();
        second
            .block_search
            .apply_answer(ws_second, "quasar".into(), vec![hit("beta quasar")]);
        let rows_second = second.search_block_rows("Untitled");

        let first_state_id = rows_first[0].cache_rev.0;
        let second_state_id = rows_second[0].cache_rev.0;
        assert_ne!(first_state_id, second_state_id);

        let (resolved_first, resolved_second) = BLOCK_SEARCH_ROW_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            (cache.resolve(&rows_first), cache.resolve(&rows_second))
        });
        assert!(!Rc::ptr_eq(&resolved_first, &resolved_second));
        assert_eq!(resolved_first[0].text, "alpha quasar");
        assert_eq!(resolved_second[0].text, "beta quasar");

        // Even with identical `(answered_rev, doc_list_rev, build_rev) == (1, 0, 1)` and equal
        // hit count, differing `state_id`s prevent cross-instance thread-local cache hits.
        let mut stale = rows_first.to_vec();
        stale[0].cache_rev = (first_state_id, 1, 0, 1);
        let mut fresh = rows_second.to_vec();
        fresh[0].cache_rev = (second_state_id, 1, 0, 1);
        let (cached_stale, cached_fresh) = BLOCK_SEARCH_ROW_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            (cache.resolve(&stale), cache.resolve(&fresh))
        });
        assert!(!Rc::ptr_eq(&cached_stale, &cached_fresh));
        assert_eq!(cached_stale[0].text, "alpha quasar");
        assert_eq!(cached_fresh[0].text, "beta quasar");
    }

    #[test]
    fn block_row_element_ids_are_unique_tuple_ids_without_snapshot_fallback() {
        let ids: HashSet<_> = (0..BLOCK_HIT_LIMIT)
            .map(|idx| format!("{:?}", block_row_element_id(idx)))
            .collect();
        assert_eq!(ids.len(), BLOCK_HIT_LIMIT);
        assert_ne!(
            block_row_element_id(0),
            ElementId::from(ui::SharedString::from(ui::snap_id!(
                "mobile.search.block.doc.b"
            )))
        );
    }

    #[test]
    fn query_search_blocks_retries_canceled_queries_without_looping_on_store_errors() {
        let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let window_slot = Rc::new(RefCell::new(None));
        let slot = window_slot.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).unwrap();
            let wh = cx
                .open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap();
            *slot.borrow_mut() = Some(wh);
        });
        let window = window_slot.borrow_mut().take().unwrap();
        platform.run_until_parked();

        let calls = Rc::new(RefCell::new(0usize));
        let source: BlockSearch = Rc::new({
            let calls = calls.clone();
            move |_| -> BlockSearchFuture {
                let mut count = calls.borrow_mut();
                *count += 1;
                if *count == 1 {
                    Box::pin(async { Err(ClientError::Host("block search canceled".into())) })
                } else {
                    Box::pin(async { Err(ClientError::Store("ended".into())) })
                }
            }
        });

        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    shell.state.block_search.set_source(Some(source.clone()));
                    shell.state.switch_tab(MobileTab::Search, 0.0);
                    shell.state.search_query = "quasar".into();
                    cx.notify();
                })
                .unwrap();
        });
        for _ in 0..5 {
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(200));
            platform.run_until_parked();
        }
        assert_eq!(*calls.borrow(), 2);
    }
}
