//! Where the summary of each document card (`MobileDocRecord::body_preview`) comes from, which
//! cards still wait for one, and whether a summary is current.
//!
//! The card text lives only in `body_preview`. This table keeps one entry per document with the
//! source of that text and the epoch that confirmed it, and the cards of the latest frame that
//! wait for a read. A new session starts a new epoch: a read that started before it changes
//! nothing, and every summary is checked against the store again. A summary that the workspace
//! session projects wins over any read until the next session.

use std::collections::{BTreeSet, HashMap};

/// Most stored pages that one read decodes. The next read takes the rest.
pub(crate) const MAX_PREVIEW_READ_BATCH: usize = 32;
const RETRY_BASE_MS: f64 = 1_000.0;
const RETRY_MAX_MS: f64 = 60_000.0;

/// The source of the summary that a card shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PreviewOrigin {
    /// The workspace session holds the page, and its projection writes the summary.
    Live,
    /// Decoded from the stored page at this clock, `None` before a read of the page.
    Stored { clock_ms: Option<i64> },
    /// The store has no page: the card shows no summary.
    Missing,
    /// The last read failed. The card keeps its text and reads again at `retry_at_ms` on the
    /// scheduler clock.
    Failed { attempts: u32, retry_at_ms: f64 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PreviewEntry {
    origin: PreviewOrigin,
    /// The epoch and the count of write notices at which a read or a projection confirmed the
    /// summary.
    confirmed: Option<(u64, u64)>,
    /// The count of write notices when a sync tick last wrote the page. A summary confirmed
    /// before it reads again, also while its card is out of view, so the card checks it as soon
    /// as it shows.
    written: u64,
}

/// The answer of a read for one page.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum StoredRead {
    /// The page clock is the one of the summary that the card shows.
    Unchanged,
    /// The summary of the stored page at its clock.
    Page { clock_ms: i64, text: String },
    /// The store has no page.
    Missing,
    /// The store could not read or decode the page.
    Failed,
}

/// One read: the epoch that it belongs to, the count of tick checks when it started, and each
/// page with the clock of its current summary.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PreviewRead {
    pub(crate) epoch: u64,
    pub(crate) recheck: u64,
    pub(crate) pages: Vec<(String, Option<i64>)>,
}

/// The source and freshness of every card summary of one workspace.
#[derive(Clone, Debug, Default)]
pub(crate) struct DocPreviews {
    entries: HashMap<String, PreviewEntry>,
    epoch: u64,
    /// The cards that the latest frame showed.
    shown: BTreeSet<String>,
    /// The shown cards that wait for a read. They stay until a read answers them or a frame
    /// stops showing them.
    pending: BTreeSet<String>,
    /// Write notices so far. A read confirms its pages only for the count when it started, so a
    /// page written during the read reads once more.
    recheck: u64,
}

impl DocPreviews {
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Whether a card of `doc_id` must read the stored page at `now_ms`.
    pub(crate) fn needs_read(&self, doc_id: &str, now_ms: f64) -> bool {
        let Some(entry) = self.entries.get(doc_id) else {
            return true;
        };
        match entry.origin {
            PreviewOrigin::Live => false,
            PreviewOrigin::Failed { retry_at_ms, .. } => now_ms >= retry_at_ms,
            PreviewOrigin::Stored { .. } | PreviewOrigin::Missing => !matches!(
                entry.confirmed,
                Some((epoch, recheck)) if epoch == self.epoch && recheck >= entry.written
            ),
        }
    }

    /// Whether `doc_id` has a stored summary confirmed at a known clock in the current epoch.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub(crate) fn is_stored_confirmed(&self, doc_id: &str) -> bool {
        self.entries.get(doc_id).is_some_and(|entry| {
            matches!(entry.origin, PreviewOrigin::Stored { clock_ms: Some(_) })
                && matches!(entry.confirmed, Some((epoch, _)) if epoch == self.epoch)
        })
    }

    /// Whether the card text of `doc_id` comes from a projection or a read of its page, so an
    /// empty text means an empty page and not a page that no read answered yet.
    #[cfg(test)]
    pub(crate) fn is_known(&self, doc_id: &str) -> bool {
        self.entries.get(doc_id).is_some_and(|entry| {
            matches!(
                entry.origin,
                PreviewOrigin::Live
                    | PreviewOrigin::Missing
                    | PreviewOrigin::Stored { clock_ms: Some(_) }
            )
        })
    }

    /// The cards that a frame showed. A card that shows for the first time gets an entry that no
    /// read confirmed yet, so a write during its first read makes it read once more. The ones
    /// without a current summary wait for a read.
    pub(crate) fn show(&mut self, shown: BTreeSet<String>) {
        for doc_id in &shown {
            self.entries.entry(doc_id.clone()).or_insert(PreviewEntry {
                origin: PreviewOrigin::Stored { clock_ms: None },
                confirmed: None,
                written: 0,
            });
        }
        self.pending = shown
            .iter()
            .filter(|id| self.needs_read(id, f64::INFINITY))
            .cloned()
            .collect();
        self.shown = shown;
    }

    /// A committed flush wrote `doc_ids`: the stored summaries of the cards that showed check
    /// their clocks again, the shown cards at once and the others when they show. A page that no
    /// card showed has no entry and reads nothing. A projected summary keeps its source.
    pub(crate) fn pages_written(&mut self, doc_ids: impl IntoIterator<Item = String>) {
        self.recheck += 1;
        for doc_id in doc_ids {
            let Some(entry) = self.entries.get_mut(&doc_id) else {
                continue;
            };
            if entry.origin == PreviewOrigin::Live {
                continue;
            }
            entry.written = self.recheck;
            if self.shown.contains(&doc_id) {
                self.pending.insert(doc_id);
            }
        }
    }

    /// Whether any shown card is waiting for a stored summary read or retry.
    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Whether any waiting card is backing off after a failed read.
    pub(crate) fn has_failed_pending(&self) -> bool {
        self.pending.iter().any(|id| {
            matches!(
                self.entries.get(id).map(|entry| entry.origin),
                Some(PreviewOrigin::Failed { .. })
            )
        })
    }

    /// Build the read of the waiting cards that may read at `now_ms`, at most
    /// [`MAX_PREVIEW_READ_BATCH`] of them. Cards that no read confirmed come first, then the
    /// ones that waited longest since their last confirmation, so tick checks never hold the
    /// first reads back.
    pub(crate) fn plan_read(&self, now_ms: f64) -> PreviewRead {
        let known_clock = |id: &str| match self.entries.get(id).map(|e| e.origin) {
            Some(PreviewOrigin::Stored { clock_ms }) => clock_ms,
            _ => None,
        };
        let mut due: Vec<(String, Option<i64>)> = self
            .pending
            .iter()
            .filter(|id| self.needs_read(id, now_ms))
            .map(|id| (id.clone(), known_clock(id)))
            .collect();
        due.sort_by_key(|(id, _)| self.entries.get(id).and_then(|entry| entry.confirmed));
        due.truncate(MAX_PREVIEW_READ_BATCH);
        let pages = due;
        PreviewRead {
            epoch: self.epoch,
            recheck: self.recheck,
            pages,
        }
    }

    /// The earliest scheduler time after `now_ms` at which a waiting card may read again.
    pub(crate) fn next_retry_ms(&self, now_ms: f64) -> Option<f64> {
        self.pending
            .iter()
            .filter_map(|id| match self.entries.get(id)?.origin {
                PreviewOrigin::Failed { retry_at_ms, .. } if retry_at_ms > now_ms => {
                    Some(retry_at_ms)
                }
                _ => None,
            })
            .min_by(f64::total_cmp)
    }

    /// The workspace session projected the summary of `doc_id`.
    pub(crate) fn mark_live(&mut self, doc_id: &str) {
        self.entries.insert(
            doc_id.to_owned(),
            PreviewEntry {
                origin: PreviewOrigin::Live,
                confirmed: Some((self.epoch, self.recheck)),
                written: 0,
            },
        );
        self.pending.remove(doc_id);
    }

    /// The session no longer holds `doc_id`: its card keeps the text and checks the stored page.
    pub(crate) fn release_live(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id)
            && entry.origin == PreviewOrigin::Live
        {
            entry.origin = PreviewOrigin::Stored { clock_ms: None };
            entry.confirmed = None;
        }
    }

    /// Start a new epoch for a new session: it holds no page yet, a read that started before is
    /// dropped, a failed read may run again at once, and the shown cards read again. Cards keep
    /// their text until a read answers.
    pub(crate) fn restart(&mut self) {
        self.epoch += 1;
        for entry in self.entries.values_mut() {
            if matches!(
                entry.origin,
                PreviewOrigin::Live | PreviewOrigin::Failed { .. }
            ) {
                entry.origin = PreviewOrigin::Stored { clock_ms: None };
            }
        }
        self.pending = self.shown.clone();
    }

    /// Forget every summary, as a revoked workspace must not show the text of its pages again.
    pub(crate) fn clear(&mut self) {
        *self = Self {
            epoch: self.epoch + 1,
            ..Self::default()
        };
    }

    /// Drop the entry of a document that left the workspace.
    pub(crate) fn forget(&mut self, doc_id: &str) {
        self.entries.remove(doc_id);
        self.shown.remove(doc_id);
        self.pending.remove(doc_id);
    }

    /// Keep only the entries of the documents that `keep` accepts.
    pub(crate) fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.entries.retain(|id, _| keep(id));
        self.shown.retain(|id| keep(id));
        self.pending.retain(|id| keep(id));
    }

    /// Apply the answer for `doc_id` of a read of the current epoch that started at the
    /// `recheck` count of write notices. Returns the text that the card shows from now on, or
    /// `None` when it keeps its text. A projected summary wins: the answer of a read that
    /// started before the projection changes nothing. A page that a tick wrote during the read
    /// reads once more.
    pub(crate) fn apply(
        &mut self,
        doc_id: &str,
        read: StoredRead,
        recheck: u64,
        now_ms: f64,
    ) -> Option<String> {
        let confirmed = Some((self.epoch, recheck));
        // A document that left the workspace keeps no entry.
        let entry = self.entries.get_mut(doc_id)?;
        if entry.origin == PreviewOrigin::Live {
            return None;
        }
        let text = match read {
            StoredRead::Unchanged => {
                entry.confirmed = confirmed;
                None
            }
            StoredRead::Page { clock_ms, text } => {
                entry.origin = PreviewOrigin::Stored {
                    clock_ms: Some(clock_ms),
                };
                entry.confirmed = confirmed;
                Some(text)
            }
            StoredRead::Missing => {
                entry.origin = PreviewOrigin::Missing;
                entry.confirmed = confirmed;
                Some(String::new())
            }
            StoredRead::Failed => {
                let attempts = match entry.origin {
                    PreviewOrigin::Failed { attempts, .. } => attempts + 1,
                    _ => 1,
                };
                let delay = (RETRY_BASE_MS * 2f64.powi(attempts as i32 - 1)).min(RETRY_MAX_MS);
                entry.origin = PreviewOrigin::Failed {
                    attempts,
                    retry_at_ms: now_ms + delay,
                };
                // A failed card keeps waiting for its retry.
                return None;
            }
        };
        // An answer older than the last write of its page keeps the card waiting for one more
        // read.
        if !self.needs_read(doc_id, now_ms) {
            self.pending.remove(doc_id);
        }
        text
    }

    #[cfg(test)]
    pub(crate) fn shown(&self) -> &BTreeSet<String> {
        &self.shown
    }

    #[cfg(test)]
    pub(crate) fn origin(&self, doc_id: &str) -> Option<PreviewOrigin> {
        self.entries.get(doc_id).map(|entry| entry.origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn page(clock_ms: i64, text: &str) -> StoredRead {
        StoredRead::Page {
            clock_ms,
            text: text.to_owned(),
        }
    }

    fn planned(p: &DocPreviews, now_ms: f64) -> Vec<(String, Option<i64>)> {
        p.plan_read(now_ms).pages
    }

    #[test]
    fn summary_freshness_follows_reads_ticks_sessions_and_failures() {
        let mut p = DocPreviews::default();
        // A shown card without a summary waits; its answer confirms it and is known.
        p.show(ids(&["a"]));
        assert_eq!(planned(&p, 0.0), vec![("a".to_owned(), None)]);
        assert!(!p.is_known("a"));
        assert_eq!(
            p.apply("a", page(10, "Friday"), p.recheck, 0.0),
            Some("Friday".into())
        );
        assert!(p.is_known("a"));
        assert!(planned(&p, 0.0).is_empty());

        // A tick checks the clock of the shown card; an unchanged page decodes nothing.
        p.pages_written(["a".to_owned()]);
        assert_eq!(planned(&p, 0.0), vec![("a".to_owned(), Some(10))]);
        assert_eq!(p.apply("a", StoredRead::Unchanged, p.recheck, 0.0), None);
        assert!(planned(&p, 0.0).is_empty());

        // A projected summary wins over the answer of an older read, until the next session.
        p.pages_written(["a".to_owned()]);
        let stale = planned(&p, 0.0);
        p.mark_live("a");
        assert_eq!(stale.len(), 1);
        assert_eq!(p.apply("a", page(11, "Old"), p.recheck, 0.0), None);
        assert_eq!(p.origin("a"), Some(PreviewOrigin::Live));
        p.pages_written(["a".to_owned()]);
        assert!(planned(&p, 0.0).is_empty());
        let before = p.epoch();
        p.restart();
        assert_ne!(p.epoch(), before);
        assert_eq!(
            p.origin("a"),
            Some(PreviewOrigin::Stored { clock_ms: None })
        );
        assert!(!p.is_known("a"));
        assert_eq!(planned(&p, 0.0), vec![("a".to_owned(), None)]);

        // A failure keeps the text and waits for its backoff; a new session retries at once.
        p.show(ids(&["b"]));
        assert_eq!(p.apply("b", StoredRead::Failed, p.recheck, 100.0), None);
        assert!(planned(&p, 1_099.0).is_empty());
        assert_eq!(p.next_retry_ms(100.0), Some(1_100.0));
        assert_eq!(planned(&p, 1_100.0).len(), 1);
        assert_eq!(p.apply("b", StoredRead::Failed, p.recheck, 1_100.0), None);
        assert_eq!(p.next_retry_ms(1_100.0), Some(3_100.0));
        p.restart();
        assert_eq!(planned(&p, 1_200.0).len(), 1);
        assert_eq!(
            p.apply("b", page(5, "Back"), p.recheck, 1_200.0),
            Some("Back".into())
        );
        assert_eq!(p.next_retry_ms(1_200.0), None);

        // A missing page shows no summary, a forgotten one reads again, and a cleared table
        // forgets every summary.
        p.show(ids(&["c"]));
        assert_eq!(
            p.apply("c", StoredRead::Missing, p.recheck, 0.0),
            Some(String::new())
        );
        assert!(p.is_known("c"));
        p.forget("c");
        p.show(ids(&["c"]));
        assert_eq!(planned(&p, 0.0).len(), 1);
        p.clear();
        assert!(!p.is_known("b"));
    }

    #[test]
    fn waiting_cards_read_in_batches_until_none_waits() {
        let mut p = DocPreviews::default();
        let shown: BTreeSet<String> = (0..40).map(|i| format!("doc-{i:03}")).collect();
        p.show(shown.clone());
        let mut batches = Vec::new();
        loop {
            let read = p.plan_read(0.0);
            if read.pages.is_empty() {
                break;
            }
            batches.push(read.pages.len());
            for (id, _) in read.pages {
                p.apply(&id, page(1, "text"), p.recheck, 0.0);
            }
        }
        assert_eq!(
            batches,
            vec![MAX_PREVIEW_READ_BATCH, 40 - MAX_PREVIEW_READ_BATCH]
        );

        // A frame during a read replaces the waiting cards: the card that it shows still reads.
        p.pages_written(shown.clone());
        let in_flight = p.plan_read(0.0);
        p.show(ids(&["doc-new"]));
        for (id, _) in in_flight.pages {
            p.apply(&id, StoredRead::Unchanged, p.recheck, 0.0);
        }
        assert_eq!(planned(&p, 0.0), vec![("doc-new".to_owned(), None)]);
    }

    #[test]
    fn first_reads_finish_while_a_tick_writes_the_shown_pages_between_every_batch() {
        let mut p = DocPreviews::default();
        let shown: BTreeSet<String> = (0..72).map(|i| format!("doc-{i:03}")).collect();
        p.show(shown.clone());
        // The first 32 pages are not stored yet; the others hold text.
        let missing = |id: &str| id < "doc-032";
        for _ in 0..3 {
            let read = p.plan_read(0.0);
            // A tick writes every shown page while each batch runs.
            p.pages_written(shown.clone());
            for (id, clock) in read.pages {
                let answer = match (missing(&id), clock) {
                    (true, _) => StoredRead::Missing,
                    (false, Some(_)) => StoredRead::Unchanged,
                    (false, None) => page(1, "text"),
                };
                p.apply(&id, answer, read.recheck, 0.0);
            }
        }
        assert!(shown.iter().all(|id| p.is_known(id)));
    }

    #[test]
    fn a_card_that_returns_to_view_checks_its_page_after_a_tick_without_waiting_for_the_next() {
        let mut p = DocPreviews::default();
        p.show(ids(&["a"]));
        assert_eq!(
            p.apply("a", page(10, "Friday"), p.recheck, 0.0),
            Some("Friday".into())
        );
        p.show(ids(&["b"]));
        // A tick writes `a` while it is out of view.
        p.pages_written(["a".to_owned()]);
        p.show(ids(&["a"]));
        assert_eq!(planned(&p, 0.0), vec![("a".to_owned(), Some(10))]);
    }

    #[test]
    fn a_tick_during_a_read_reads_the_shown_page_once_more() {
        let mut p = DocPreviews::default();
        p.show(ids(&["a"]));
        let first = p.plan_read(0.0);
        // A flush wrote a newer page while the first read of the card ran.
        p.pages_written(["a".to_owned()]);
        assert_eq!(
            p.apply("a", page(10, "Old"), first.recheck, 0.0),
            Some("Old".into())
        );
        assert_eq!(planned(&p, 0.0), vec![("a".to_owned(), Some(10))]);
        let second = p.plan_read(0.0);
        assert_eq!(
            p.apply("a", page(11, "New"), second.recheck, 0.0),
            Some("New".into())
        );
        assert!(planned(&p, 0.0).is_empty());
    }

    /// A card that leaves the view during its first read, while a flush writes its page, reads
    /// again when it returns: the old answer never hides the new page.
    #[test]
    fn a_first_read_of_a_card_out_of_view_during_a_write_reads_again_when_it_returns() {
        let mut p = DocPreviews::default();
        p.show(ids(&["a"]));
        let read = p.plan_read(0.0);
        p.show(ids(&[]));
        p.pages_written(["a".to_owned()]);
        assert_eq!(
            p.apply("a", StoredRead::Missing, read.recheck, 0.0),
            Some(String::new())
        );
        p.show(ids(&["a"]));
        assert_eq!(planned(&p, 0.0), vec![("a".to_owned(), None)]);
    }

    #[test]
    fn a_write_checks_only_its_shown_pages_and_an_idle_tick_checks_none() {
        let mut p = DocPreviews::default();
        p.show(ids(&["a", "b"]));
        let read = p.plan_read(0.0);
        for (id, _) in read.pages {
            p.apply(&id, page(1, "text"), read.recheck, 0.0);
        }
        p.pages_written(Vec::new());
        assert!(planned(&p, 0.0).is_empty());
        p.pages_written(["b".to_owned(), "hidden".to_owned()]);
        assert_eq!(planned(&p, 0.0), vec![("b".to_owned(), Some(1))]);
        assert_eq!(p.origin("hidden"), None);
    }

    #[test]
    fn a_failed_page_retries_alone_while_its_batch_shows() {
        let mut p = DocPreviews::default();
        p.show(ids(&["a", "b"]));
        let read = p.plan_read(0.0);
        assert_eq!(read.pages.len(), 2);
        assert_eq!(
            p.apply("a", page(1, "Shown"), read.recheck, 0.0),
            Some("Shown".into())
        );
        assert_eq!(p.apply("b", StoredRead::Failed, read.recheck, 0.0), None);
        assert!(planned(&p, 0.0).is_empty());
        assert_eq!(p.next_retry_ms(0.0), Some(1_000.0));
        assert_eq!(planned(&p, 1_000.0), vec![("b".to_owned(), None)]);
    }
}
