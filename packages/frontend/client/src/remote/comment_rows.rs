//! Keeps the loaded comment threads in step with list pages and the change feed.

use std::collections::{HashMap, HashSet};

use super::{Comment, CommentChange, CommentEntry, Reply};

/// The threads that the comment panel shows, and the IDs of the comments and replies that the
/// change feed deleted. A list page that was read before a deletion cannot bring them back.
#[derive(Default)]
pub struct CommentRows {
    pub threads: Vec<Comment>,
    deleted: HashSet<String>,
    /// Replies that the change feed sent before their thread reached the panel, by thread ID.
    early_replies: HashMap<String, Vec<Reply>>,
}

impl CommentRows {
    pub fn clear(&mut self) {
        self.threads.clear();
        self.deleted.clear();
        self.early_replies.clear();
    }

    pub fn replace(&mut self, snapshot: Vec<Comment>) {
        self.threads = snapshot;
        self.deleted.clear();
        self.early_replies.clear();
    }

    /// Merge a list page. A thread that the change feed already put in the panel keeps the more
    /// recent root entry and gains the replies of the page that it does not have yet.
    pub fn merge_page(&mut self, page: Vec<Comment>) {
        for thread in page {
            if self.deleted.contains(&thread.entry.id) {
                continue;
            }
            let Comment {
                entry,
                resolved,
                replies,
            } = thread;
            let replies = replies
                .into_iter()
                .filter(|reply| !self.deleted.contains(&reply.entry.id));
            match self.threads.iter_mut().find(|row| row.entry.id == entry.id) {
                Some(row) => {
                    if entry.updated_at_ms > row.entry.updated_at_ms {
                        row.entry = entry;
                        row.resolved = resolved;
                    }
                    for reply in replies {
                        upsert_reply(&mut row.replies, reply);
                    }
                    crate::sort_slice_by(&mut row.replies, |a, b| {
                        a.entry.created_at_ms.cmp(&b.entry.created_at_ms)
                    });
                    adopt_early_replies(&mut self.early_replies, row);
                }
                None => {
                    let mut thread = Comment {
                        entry,
                        resolved,
                        replies: replies.collect(),
                    };
                    adopt_early_replies(&mut self.early_replies, &mut thread);
                    self.threads.push(thread);
                }
            }
        }
    }

    pub fn project(&mut self, change: CommentChange) {
        match change {
            CommentChange::UpdateComment { entry, resolved } => {
                if let Some(row) = self.threads.iter_mut().find(|row| row.entry.id == entry.id) {
                    row.entry = entry;
                    row.resolved = resolved;
                } else {
                    let mut thread = Comment {
                        entry,
                        resolved,
                        replies: Vec::new(),
                    };
                    adopt_early_replies(&mut self.early_replies, &mut thread);
                    self.threads.insert(0, thread);
                }
            }
            CommentChange::UpdateReply(reply) => {
                if let Some(thread) = self
                    .threads
                    .iter_mut()
                    .find(|row| row.entry.id == reply.comment_id)
                {
                    if let Some(old) = thread
                        .replies
                        .iter_mut()
                        .find(|old| old.entry.id == reply.entry.id)
                    {
                        *old = reply;
                    } else {
                        thread.replies.push(reply);
                    }
                } else if !self.deleted.contains(&reply.entry.id)
                    && !self.deleted.contains(&reply.comment_id)
                {
                    let early = self
                        .early_replies
                        .entry(reply.comment_id.clone())
                        .or_default();
                    upsert_reply(early, reply);
                }
            }
            CommentChange::DeleteComment { id } => {
                self.threads.retain(|row| row.entry.id != id);
                self.early_replies.remove(&id);
                self.deleted.insert(id);
            }
            CommentChange::DeleteReply { id, comment_id } => {
                if let Some(thread) = self
                    .threads
                    .iter_mut()
                    .find(|row| row.entry.id == comment_id)
                {
                    thread.replies.retain(|reply| reply.entry.id != id);
                }
                if let Some(early) = self.early_replies.get_mut(&comment_id) {
                    early.retain(|reply| reply.entry.id != id);
                }
                self.deleted.insert(id);
            }
        }
    }

    pub fn entry(&self, id: &str, parent: Option<&str>) -> Option<&CommentEntry> {
        match parent {
            Some(parent) => self
                .threads
                .iter()
                .find(|row| row.entry.id == parent)?
                .replies
                .iter()
                .find(|reply| reply.entry.id == id)
                .map(|reply| &reply.entry),
            None => self
                .threads
                .iter()
                .find(|row| row.entry.id == id)
                .map(|row| &row.entry),
        }
    }

    pub fn entry_mut(&mut self, id: &str, parent: Option<&str>) -> Option<&mut CommentEntry> {
        match parent {
            Some(parent) => self
                .threads
                .iter_mut()
                .find(|row| row.entry.id == parent)?
                .replies
                .iter_mut()
                .find(|reply| reply.entry.id == id)
                .map(|reply| &mut reply.entry),
            None => self
                .threads
                .iter_mut()
                .find(|row| row.entry.id == id)
                .map(|row| &mut row.entry),
        }
    }
}

/// Merge the replies that arrived before `thread` into it.
fn adopt_early_replies(early: &mut HashMap<String, Vec<Reply>>, thread: &mut Comment) {
    if let Some(replies) = early.remove(&thread.entry.id) {
        for reply in replies {
            upsert_reply(&mut thread.replies, reply);
        }
        crate::sort_slice_by(&mut thread.replies, |a, b| {
            a.entry.created_at_ms.cmp(&b.entry.created_at_ms)
        });
    }
}

fn upsert_reply(replies: &mut Vec<Reply>, reply: Reply) {
    match replies
        .iter_mut()
        .find(|old| old.entry.id == reply.entry.id)
    {
        Some(old) if reply.entry.updated_at_ms > old.entry.updated_at_ms => *old = reply,
        Some(_) => {}
        None => replies.push(reply),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn entry(id: &str, text: &str, time: i64) -> CommentEntry {
        CommentEntry {
            id: id.into(),
            author: None,
            content: json!(text),
            created_at_ms: time,
            updated_at_ms: time,
        }
    }

    fn reply(id: &str, text: &str, time: i64) -> Reply {
        Reply {
            entry: entry(id, text, time),
            comment_id: "late".into(),
        }
    }

    fn page_thread() -> Comment {
        Comment {
            entry: entry("late", "root", 10),
            resolved: false,
            replies: vec![
                reply("first", "first reply", 11),
                reply("second", "kept", 12),
            ],
        }
    }

    fn texts(rows: &CommentRows) -> Vec<(String, Vec<String>)> {
        rows.threads
            .iter()
            .map(|thread| {
                (
                    thread.entry.content.to_string(),
                    thread
                        .replies
                        .iter()
                        .map(|reply| reply.entry.content.to_string())
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn a_later_list_page_and_the_change_feed_merge_in_either_order() {
        let edited_root = || CommentChange::UpdateComment {
            entry: CommentEntry {
                updated_at_ms: 20,
                ..entry("late", "edited root", 10)
            },
            resolved: true,
        };
        let feed = || {
            vec![
                edited_root(),
                CommentChange::UpdateReply(Reply {
                    entry: CommentEntry {
                        updated_at_ms: 21,
                        ..reply("second", "edited reply", 12).entry
                    },
                    comment_id: "late".into(),
                }),
                CommentChange::UpdateReply(reply("third", "new reply", 22)),
                CommentChange::DeleteReply {
                    id: "first".into(),
                    comment_id: "late".into(),
                },
            ]
        };
        let expected = vec![(
            "\"edited root\"".to_owned(),
            vec!["\"edited reply\"".to_owned(), "\"new reply\"".to_owned()],
        )];
        for page_first in [false, true] {
            let mut rows = CommentRows::default();
            if page_first {
                rows.merge_page(vec![page_thread()]);
            }
            for change in feed() {
                rows.project(change);
            }
            if !page_first {
                rows.merge_page(vec![page_thread()]);
            }
            let label = if page_first {
                "page first"
            } else {
                "feed first"
            };
            assert_eq!(texts(&rows), expected, "{label}");
            assert!(rows.threads[0].resolved, "{label}");

            rows.project(CommentChange::DeleteComment { id: "late".into() });
            rows.merge_page(vec![page_thread()]);
            assert!(rows.threads.is_empty(), "{label}");
        }

        // Only the root change reached the panel before the page that holds the thread.
        let mut rows = CommentRows::default();
        rows.project(edited_root());
        assert_eq!(texts(&rows), [("\"edited root\"".to_owned(), vec![])]);
        rows.merge_page(vec![page_thread()]);
        assert_eq!(
            texts(&rows),
            [(
                "\"edited root\"".to_owned(),
                vec!["\"first reply\"".to_owned(), "\"kept\"".to_owned()]
            )]
        );
    }

    #[test]
    fn a_reply_that_arrives_before_its_thread_joins_the_thread_when_it_arrives() {
        let edited_reply = || {
            CommentChange::UpdateReply(Reply {
                entry: CommentEntry {
                    updated_at_ms: 30,
                    ..reply("second", "edited before the page", 12).entry
                },
                comment_id: "late".into(),
            })
        };
        let root = || CommentChange::UpdateComment {
            entry: entry("late", "root", 10),
            resolved: false,
        };
        let without_replies = || Comment {
            replies: Vec::new(),
            ..page_thread()
        };
        let cases: [(&str, Box<dyn Fn(&mut CommentRows)>, Vec<&str>); 3] = [
            (
                "page with the older reply",
                Box::new(|rows| rows.merge_page(vec![page_thread()])),
                vec!["\"first reply\"", "\"edited before the page\""],
            ),
            (
                "page without replies",
                Box::new(|rows| rows.merge_page(vec![without_replies()])),
                vec!["\"edited before the page\""],
            ),
            (
                "root change",
                Box::new(|rows| rows.project(root())),
                vec!["\"edited before the page\""],
            ),
        ];
        for (label, arrive, replies) in cases {
            let mut rows = CommentRows::default();
            rows.project(edited_reply());
            assert!(rows.threads.is_empty(), "{label}");
            arrive(&mut rows);
            let texts = texts(&rows);
            assert_eq!(texts.len(), 1, "{label}");
            assert_eq!(texts[0].1, replies, "{label}");
        }

        // A deletion or a new document drops the early reply.
        for drop in [
            CommentChange::DeleteReply {
                id: "second".into(),
                comment_id: "late".into(),
            },
            CommentChange::DeleteComment { id: "late".into() },
        ] {
            let mut rows = CommentRows::default();
            rows.project(edited_reply());
            rows.project(drop);
            rows.project(root());
            assert!(rows.threads.iter().all(|thread| thread.replies.is_empty()));
        }
        let mut rows = CommentRows::default();
        rows.project(edited_reply());
        rows.clear();
        rows.project(root());
        assert!(rows.threads[0].replies.is_empty());
    }

    #[test]
    fn replacing_with_a_full_snapshot_drops_early_replies_absent_from_the_snapshot() {
        let early_reply = || {
            CommentChange::UpdateReply(Reply {
                entry: CommentEntry {
                    updated_at_ms: 30,
                    ..reply("second", "edited before the snapshot", 12).entry
                },
                comment_id: "late".into(),
            })
        };
        let root = || CommentChange::UpdateComment {
            entry: entry("late", "root", 10),
            resolved: false,
        };
        let without_replies = || Comment {
            replies: Vec::new(),
            ..page_thread()
        };

        let cases: [(&str, Vec<Comment>, Vec<(&str, Vec<&str>)>); 3] = [
            ("empty snapshot", Vec::new(), vec![("\"root\"", vec![])]),
            (
                "snapshot without replies",
                vec![without_replies()],
                vec![("\"root\"", vec![])],
            ),
            (
                "snapshot with older replies",
                vec![page_thread()],
                vec![("\"root\"", vec!["\"first reply\"", "\"kept\""])],
            ),
        ];

        for (label, snapshot, expected_after_root) in cases {
            let mut rows = CommentRows::default();
            rows.project(early_reply());
            assert!(rows.threads.is_empty(), "{label}");

            let expected_after_replace: Vec<(String, Vec<String>)> = snapshot
                .iter()
                .map(|thread| {
                    (
                        thread.entry.content.to_string(),
                        thread
                            .replies
                            .iter()
                            .map(|reply| reply.entry.content.to_string())
                            .collect(),
                    )
                })
                .collect();
            rows.replace(snapshot);
            assert_eq!(texts(&rows), expected_after_replace, "{label} replace");

            rows.project(root());
            let expected: Vec<(String, Vec<String>)> = expected_after_root
                .into_iter()
                .map(|(title, replies)| {
                    (
                        title.to_owned(),
                        replies.into_iter().map(str::to_owned).collect(),
                    )
                })
                .collect();
            assert_eq!(texts(&rows), expected, "{label} follow-up root");
        }
    }

    #[test]
    fn replacing_with_a_full_snapshot_clears_prior_deletions() {
        let mut rows = CommentRows::default();
        rows.project(CommentChange::DeleteComment { id: "late".into() });
        rows.replace(Vec::new());
        rows.merge_page(vec![page_thread()]);
        assert_eq!(rows.threads.len(), 1);
    }
}
