use super::CommentDocMode;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicUser {
    pub id: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PublicUserLookup {
    Found(PublicUser),
    Removed,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MentionInput {
    pub workspace_id: String,
    pub user_id: String,
    pub doc_id: String,
    pub title: String,
    pub block_id: String,
    pub mode: CommentDocMode,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MentionOutcome {
    Sent(String),
    DocAccessDenied,
    Unsupported,
}
