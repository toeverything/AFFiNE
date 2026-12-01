use std::collections::HashMap;

use affine_client::remote::{
    Comment, CommentChange, CommentDraftTarget, CommentPanelSession, CommentSync,
    CommentSyncReceipt, CommentTarget, Page, PageQuery, RemoteError, Reply, ScopedRequest,
};
use affine_store::AccountScope;
use playground::CommentSelection;
use serde_json::Value;

use super::{CommentRows, PAGE_SIZE, comment_plain_text};

/// Body of a BlockSuite comment or reply passed through the semantic comment port.
pub type CommentContent = Value;

#[derive(Default)]
pub(crate) struct Comments {
    pub(crate) session: CommentPanelSession,
    pub(crate) rows: CommentRows,
    pub(crate) filter: Filter,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
    pub(crate) focused: Option<String>,
    pub(crate) composer: Option<Composer>,
    pub(crate) composer_revision: u64,
    pub(crate) pending_delete: Option<(String, Option<String>)>,
    pub(super) anchors: HashMap<(AccountScope, CommentTarget), CommentSelection>,
    pub(super) loaded: bool,
    pub(super) account_epoch: Option<u64>,
    pub(super) retry: Option<(CommentAction, Option<String>)>,
    pub(super) tick: Option<ui::Task<()>>,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) enum Filter {
    #[default]
    All,
    Open,
    Resolved,
}

impl Filter {
    pub(crate) fn shows(self, comment: &Comment) -> bool {
        match self {
            Self::All => true,
            Self::Open => !comment.resolved,
            Self::Resolved => comment.resolved,
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
pub(crate) enum Composer {
    New(CommentDraftTarget),
    Edit {
        id: String,
        parent: Option<String>,
        original: Value,
    },
}

#[derive(Clone)]
pub(crate) enum CommentAction {
    List,
    Sync,
    Submit,
    Resolve(String, bool),
    Delete { id: String, parent: Option<String> },
}

pub(super) enum CommentDocUpdate<'a> {
    Attach(&'a CommentSelection, &'a str),
    Mark(&'a str, Option<bool>),
}

pub(super) enum Response {
    List(PageQuery, Page<Comment>),
    Sync(CommentSyncReceipt),
    NewComment(Comment, Option<CommentSelection>),
    NewReply(Reply),
    Edit(String, Option<String>, Value),
    Resolve(String, bool),
    Delete(String, Option<String>),
}

impl Comments {
    pub(crate) fn has_more(&self) -> bool {
        self.loaded && self.session.list_query(PAGE_SIZE).is_some()
    }

    pub(crate) fn waiting_for_first_page(&self) -> bool {
        self.busy && !self.loaded
    }

    pub(crate) fn composer_text(&self) -> String {
        match self.composer.as_ref() {
            Some(Composer::New(target)) => self
                .session
                .draft(target)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            Some(Composer::Edit { original, .. }) => {
                comment_plain_text(original).unwrap_or_default()
            }
            None => String::new(),
        }
    }

    pub(crate) fn quote(&self) -> Option<&str> {
        let (request, target) = self.session.request()?;
        Some(&self.anchors.get(&(request.scope().clone(), target))?.quote)
    }

    pub(super) fn clear_view(&mut self) {
        self.session.close();
        self.rows.clear();
        self.filter = Filter::All;
        self.focused = None;
        self.composer = None;
        self.pending_delete = None;
        self.busy = false;
        self.loaded = false;
        self.account_epoch = None;
        self.retry = None;
        self.error = None;
        self.tick = None;
    }
}

pub(super) fn rejected() -> RemoteError {
    RemoteError::Protocol("The comment action was not accepted".into())
}

pub(super) fn may_mutate(
    comments: &Comments,
    scope: &AccountScope,
    action: &CommentAction,
    composer: Option<&Composer>,
) -> bool {
    let owns = |id: &str, parent: Option<&str>| {
        comments
            .rows
            .entry(id, parent)
            .and_then(|entry| entry.author.as_ref())
            .is_some_and(|author| author.id == scope.user_id)
    };
    match (action, composer) {
        (CommentAction::Delete { id, parent }, _)
        | (CommentAction::Submit, Some(Composer::Edit { id, parent, .. })) => {
            owns(id, parent.as_deref())
        }
        (CommentAction::Submit, Some(Composer::New(CommentDraftTarget::Reply(id)))) => comments
            .rows
            .threads
            .iter()
            .any(|row| row.entry.id == *id && !row.resolved),
        _ => true,
    }
}

pub(super) fn apply_response(
    state: &mut Comments,
    response: Response,
    request: &ScopedRequest,
    target: &CommentTarget,
    composer: Option<&Composer>,
    revision: u64,
) {
    let submitted = matches!(
        &response,
        Response::NewComment(..) | Response::NewReply(..) | Response::Edit(..)
    );
    match response {
        Response::List(query, page) => {
            if state.session.accept_list_page(request, &query, &page) {
                state.loaded = true;
                state.rows.merge_page(page.items);
            }
            return;
        }
        Response::Sync(receipt) => {
            match state.session.accept_change_sync(receipt) {
                Some(CommentSync::Changes(page)) => {
                    for change in page.items {
                        state.rows.project(change);
                    }
                }
                Some(CommentSync::Snapshot(snapshot)) => state.rows.replace(snapshot),
                None => {}
            }
            return;
        }
        Response::NewComment(row, _) => {
            state.focused = Some(row.entry.id.clone());
            state.filter = Filter::All;
            state.rows.threads.insert(0, row);
            state
                .anchors
                .remove(&(request.scope().clone(), target.clone()));
        }
        Response::NewReply(reply) => state.rows.project(CommentChange::UpdateReply(reply)),
        Response::Edit(id, parent, content) => {
            if let Some(entry) = state.rows.entry_mut(&id, parent.as_deref()) {
                entry.content = content;
            }
        }
        Response::Resolve(id, resolved) => {
            if let Some(row) = state.rows.threads.iter_mut().find(|row| row.entry.id == id) {
                row.resolved = resolved;
            }
        }
        Response::Delete(id, parent) => state.rows.project(match parent {
            Some(comment_id) => CommentChange::DeleteReply { id, comment_id },
            None => CommentChange::DeleteComment { id },
        }),
    }
    if submitted && state.composer_revision == revision && state.composer.as_ref() == composer {
        if let Some(Composer::New(draft)) = composer {
            state.session.set_draft(request, draft.clone(), None);
        }
        state.composer = None;
        state.composer_revision += 1;
    }
}
