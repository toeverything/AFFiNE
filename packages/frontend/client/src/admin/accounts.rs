use std::fmt;

/// The largest page of `AdminPort::list_users`.
pub const MAX_USER_PAGE_SIZE: u32 = 100;

/// An account as an administrator sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminUser {
    pub id: String,
    pub name: String,
    pub email: String,
    pub email_verified: bool,
    /// `None` when the server does not tell.
    pub has_password: Option<bool>,
    pub avatar_url: Option<String>,
    pub disabled: bool,
    pub is_admin: bool,
}

/// One page of the account list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UserQuery {
    keyword: Option<String>,
    admins_only: bool,
    offset: u32,
    limit: u32,
}

/// The page size of `UserQuery::default`, the default of the server.
const DEFAULT_USER_PAGE_SIZE: u32 = 20;

impl Default for UserQuery {
    /// The first page of every account.
    fn default() -> Self {
        Self::new(None, false, 0, DEFAULT_USER_PAGE_SIZE)
    }
}

impl UserQuery {
    /// A page of at most `limit` accounts (`1..=MAX_USER_PAGE_SIZE`) after `offset` accounts.
    /// A blank keyword matches every account.
    pub fn new(keyword: Option<&str>, admins_only: bool, offset: u32, limit: u32) -> Self {
        Self {
            keyword: keyword
                .map(str::trim)
                .filter(|keyword| !keyword.is_empty())
                .map(str::to_owned),
            admins_only,
            offset,
            limit: limit.clamp(1, MAX_USER_PAGE_SIZE),
        }
    }

    pub fn keyword(&self) -> Option<&str> {
        self.keyword.as_deref()
    }

    pub fn admins_only(&self) -> bool {
        self.admins_only
    }

    pub fn offset(&self) -> u32 {
        self.offset
    }

    pub fn limit(&self) -> u32 {
        self.limit
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UserPage {
    pub users: Vec<AdminUser>,
    /// The number of accounts that match the query, over all pages.
    pub total_count: u32,
    /// The number of accounts that the license of the server allows, when the server tells.
    pub seat_limit: Option<u32>,
}

#[derive(Clone, Eq, PartialEq)]
pub struct NewUser {
    pub email: String,
    pub name: Option<String>,
    pub password: Option<String>,
}

impl fmt::Debug for NewUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewUser")
            .field("email", &self.email)
            .field("name", &self.name)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// The fields to change. `None` keeps a field.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UserPatch {
    pub name: Option<String>,
    pub email: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImportOutcome {
    Created { email: String, user_id: String },
    Failed { email: String, reason: String },
}

/// The password length limits of a server, in characters.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PasswordLimits {
    pub min_length: u32,
    pub max_length: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_query_trims_the_keyword_and_bounds_the_page() {
        for (query, expected) in [
            (
                UserQuery::new(Some("  lin "), true, 40, 500),
                (Some("lin"), true, 40, MAX_USER_PAGE_SIZE),
            ),
            (UserQuery::new(Some("  "), false, 0, 0), (None, false, 0, 1)),
            (
                UserQuery::default(),
                (None, false, 0, DEFAULT_USER_PAGE_SIZE),
            ),
        ] {
            let found = (
                query.keyword(),
                query.admins_only(),
                query.offset(),
                query.limit(),
            );
            assert_eq!(found, expected);
        }
    }

    #[test]
    fn new_user_debug_hides_the_password() {
        let user = NewUser {
            email: "lin@example.com".into(),
            name: None,
            password: Some("hunter2-secret".into()),
        };
        let shown = format!("{user:?}");
        assert!(!shown.contains("hunter2-secret"), "{shown}");
        assert!(shown.contains("lin@example.com"), "{shown}");
    }
}
