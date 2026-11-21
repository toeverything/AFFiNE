use blocksuite_editor::i18n::{self, Locale};
use blocksuite_playground_doc::{DocResult, session::TextReplacementSpans};
use ui::{App, AppContext, Context, Entity, Window};

use super::{FindBarInput, FlowLayout, OpenPageFind, PlaygroundMode, PlaygroundView};
use crate::editor_session::{DocPoint, DocumentSelection};

pub(super) struct ReplaceReport {
    pub(super) query: String,
    replaced: usize,
    skipped: usize,
    replacement_len: usize,
}

impl ReplaceReport {
    pub(super) fn label(&self, locale: Locale) -> String {
        if self.skipped == 0 {
            i18n::editor_find_bar_replace_report(locale, &self.replaced)
        } else {
            i18n::editor_find_bar_replace_report_skipped(
                locale,
                self.skipped as u64,
                &self.replaced,
            )
        }
    }
}

impl OpenPageFind {
    pub(super) fn focused_field(&self, window: &Window, cx: &App) -> Option<&Entity<FindBarInput>> {
        [Some(&self.input), self.replacement.as_ref()]
            .into_iter()
            .flatten()
            .find(|field| field.read(cx).focus.is_focused(window))
    }
}

impl PlaygroundView {
    pub(super) fn open_page_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.page_find.as_mut().filter(|_| !self.page_readonly) else {
            return;
        };
        let field = find.replacement.get_or_insert_with(|| {
            let field = cx.new(|cx| FindBarInput::new(String::new(), window, cx));
            cx.observe(&field, |_, _, cx| cx.notify()).detach();
            field
        });
        let field = if find.input.read(cx).query().is_empty() {
            &find.input
        } else {
            field
        };
        let focus = field.read(cx).focus.clone();
        focus.focus(window, cx);
        window.notify_text_input_changed(&focus);
        window.notify_text_selection_changed(&focus);
        cx.notify();
    }

    pub(super) fn toggle_page_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.page_find.as_mut().filter(|_| !self.page_readonly) else {
            return;
        };
        if find.replacement.is_some() {
            find.input.read(cx).focus.clone().focus(window, cx);
            find.replacement = None;
            find.report = None;
            cx.notify();
        } else {
            self.open_page_replace(window, cx);
        }
    }

    pub(super) fn replace_page_find_match(
        &mut self,
        layout: &FlowLayout,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.apply_page_find_replacements(layout, all, window, cx) {
            Ok(Some(report)) => {
                let advance = !all && report.skipped > 0;
                if let Some(find) = &mut self.page_find {
                    if advance {
                        find.matches.step(false);
                        find.matches.track_active(
                            self.page_id
                                .as_deref()
                                .and_then(|id| self.state.workspace.page(id)),
                        );
                    } else if !all && report.replaced > 0 {
                        find.matches.advance_after_replace(report.replacement_len);
                    }
                    find.report = Some(report);
                }
                if advance {
                    self.reveal_find_match(layout, cx);
                }
                cx.notify();
            }
            Ok(None) => {}
            Err(err) => eprintln!("replace in page: {err}"),
        }
    }

    fn apply_page_find_replacements(
        &mut self,
        layout: &FlowLayout,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<Option<ReplaceReport>> {
        if self.mode != PlaygroundMode::Page || self.page_readonly || self.has_non_text_modal_open()
        {
            return Ok(None);
        }
        let (Some(page), Some(find)) = (self.page(), self.page_find.as_ref()) else {
            return Ok(None);
        };
        let Some(field) = find.replacement.as_ref().map(|field| field.read(cx)) else {
            return Ok(None);
        };
        let input = find.input.read(cx);
        if input.composing() || field.composing() {
            return Ok(None);
        }
        let replacement = field.query();
        let mut report = ReplaceReport {
            query: input.query().into(),
            replaced: 0,
            skipped: 0,
            replacement_len: replacement.encode_utf16().count(),
        };
        let mut edits = Vec::new();
        let mut title = None;
        {
            let mut hits = find.matches.replacement_hits(layout, all).peekable();
            let mut ranges = Vec::new();
            while let Some((block, range, cell)) = hits.next() {
                let id = block.block_id.as_str();
                let mut hit = Some((range, cell));
                let mut count = 0;
                while let Some((range, cell)) = hit {
                    count += 1;
                    if !cell {
                        ranges.push(range);
                    }
                    hit = hits
                        .next_if(|(next, _, _)| next.block_id == id)
                        .map(|(_, range, cell)| (range, cell));
                }

                let rich = (!ranges.is_empty() && block.editable())
                    .then(|| page.read_editable_text(id).ok())
                    .flatten();
                let spans = rich.as_ref().and_then(|(rich, _)| {
                    TextReplacementSpans::new(&rich.delta, &block.body.plain)
                });
                if let Some(spans) = spans {
                    // Find yields hits in reverse order. A delta reads the original text forward.
                    ranges.reverse();
                    let normalized_replacement;
                    let effective_replacement =
                        if block.is_title_block && replacement.contains(['\n', '\r']) {
                            normalized_replacement =
                                blocksuite_playground_doc::session::normalize_single_line_text(
                                    replacement,
                                );
                            normalized_replacement.as_str()
                        } else {
                            replacement
                        };
                    let delta = spans.splice_many(&mut ranges, effective_replacement);
                    let replaced = ranges.len();
                    if replaced > 0 {
                        if !all {
                            report.replacement_len = effective_replacement.encode_utf16().count();
                        }
                        let key = if block.is_title_block {
                            let mut next = block.body.plain.encode_utf16().collect::<Vec<_>>();
                            for range in ranges.iter().rev() {
                                next.splice(range.clone(), effective_replacement.encode_utf16());
                            }
                            title = Some((String::from_utf16_lossy(&next), replaced));
                            "prop:title"
                        } else {
                            "prop:text"
                        };
                        edits.push((id, key, delta));
                    }
                    report.replaced += replaced;
                    report.skipped += count - replaced;
                } else {
                    report.skipped += count;
                }
                ranges.clear();
            }
        }
        if let Some((title, count)) = title
            && !self.preflight_title_change(&title)
        {
            edits.retain(|(_, key, _)| *key != "prop:title");
            report.replaced -= count;
            report.skipped += count;
        }
        if !edits.is_empty() {
            let now = self.now_ms(cx) as u64;
            let (commit, before) = self
                .with_title_preflight(None, |this| {
                    let before = this
                        .editor
                        .selection
                        .as_ref()
                        .and_then(|sel| sel.snapshot(this.page()?).ok());
                    let page = this.page_mut()?;
                    let commit = page.apply_text_deltas(&edits, now, || {
                        #[cfg(test)]
                        super::tests::REPLACE_DELTA_CALLS.with(|calls| calls.set(calls.get() + 1));
                    })?;
                    let committed = commit.is_some();
                    Ok(((commit, before), committed))
                })?
                .unwrap_or((None, None));
            if commit.is_some() {
                if let Some(before) = before {
                    let page = self.page_mut()?;
                    let selection = page.resolve_selection_snapshot(&before)?;
                    page.set_undo_selection_snapshot(before)?;
                    self.editor.selection = selection.map(|selection| DocumentSelection {
                        anchor: DocPoint::new(selection.anchor.0, selection.anchor.1),
                        focus: DocPoint::new(selection.focus.0, selection.focus.1),
                    });
                }
                self.editor.last_typing = None;
                let dirty = match edits.as_slice() {
                    [(id, _, _)] => Some(*id),
                    _ => None,
                };
                self.did_edit(commit, dirty, window, cx);
                self.editor.reveal = false;
            }
        }
        Ok(Some(report))
    }
}
