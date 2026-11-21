//! The mapping of failed administration responses.

use affine_client::admin::{AdminError, AdminResult, IssueReason, ValidationIssue};
use affine_store::AccountScope;
use serde_json::Value;

use super::settings::field_of;
use crate::http::{RawHttpResponse, check_status};

/// The server error of a failed response: its name, its type, its message, and its details.
pub(super) struct ServerError<'a> {
    pub(super) name: &'a str,
    pub(super) kind: &'a str,
    pub(super) message: &'a str,
    pub(super) data: &'a Value,
}

impl ServerError<'_> {
    /// Whether the name or the type of the error is one of `codes`.
    pub(super) fn is(&self, codes: &[&str]) -> bool {
        codes.contains(&self.name) || codes.contains(&self.kind)
    }
}

/// An operation-specific reading of a server error. It runs after the shared administration
/// names and before the transport mapping.
pub(super) type Refine<'r> = &'r dyn Fn(&ServerError<'_>) -> Option<AdminError>;

/// The shared administration names. A refusal that names neither the caller nor the session
/// stays apart from `AdminError::Forbidden`, so a host never closes the administration pages
/// because of it.
fn named(error: &ServerError<'_>) -> Option<AdminError> {
    Some(match error.name {
        "USER_NOT_FOUND" => AdminError::UserNotFound,
        "EMAIL_ALREADY_USED" => AdminError::EmailAlreadyUsed,
        "INVALID_EMAIL" => AdminError::InvalidEmail,
        "INVALID_PASSWORD_LENGTH" | "PASSWORD_REQUIRED" => AdminError::InvalidPassword,
        "CANNOT_DELETE_ALL_ADMIN_ACCOUNT" => AdminError::LastAdminProtected,
        "CANNOT_DELETE_OWN_ACCOUNT" => AdminError::SelfDemotionForbidden,
        "CANNOT_DELETE_ACCOUNT_WITH_OWNED_TEAM_WORKSPACE" => AdminError::OwnsTeamWorkspace,
        "NO_MORE_SEAT" | "MEMBER_QUOTA_EXCEEDED" => AdminError::SeatLimitReached,
        "MAILER_SERVICE_IS_NOT_CONFIGURED" | "EMAIL_SERVICE_NOT_CONFIGURED" => {
            AdminError::MailerNotConfigured
        }
        "INVALID_APP_CONFIG" => {
            let field = field_of(error.data["module"].as_str()?, error.data["key"].as_str()?)?;
            AdminError::ValidationFailed(vec![ValidationIssue {
                field,
                reason: IssueReason::Server(
                    error.data["hint"].as_str().unwrap_or_default().to_owned(),
                ),
            }])
        }
        _ => return None,
    })
}

/// Classify a response: a transient status first, then the administration names, then the
/// shared transport mapping, where a refusal becomes `AdminError::Forbidden`.
pub(super) fn admin_checked(
    response: &RawHttpResponse,
    now_ms: i64,
    refine: Option<Refine<'_>>,
) -> AdminResult<()> {
    if matches!(response.status, 408 | 429 | 500..=599) {
        return check_status(response, now_ms).map_err(AdminError::from);
    }
    let failed = !(200..300).contains(&response.status)
        || response
            .body
            .windows(br#""errors""#.len())
            .any(|part| part == br#""errors""#);
    if failed && let Ok(envelope) = serde_json::from_slice::<Value>(&response.body) {
        let graphql = envelope.pointer("/errors/0");
        let error = graphql
            .and_then(|error| error.get("extensions"))
            .unwrap_or(&envelope);
        let server = ServerError {
            name: error["name"].as_str().unwrap_or_default(),
            kind: error["type"].as_str().unwrap_or_default(),
            message: graphql
                .and_then(|error| error["message"].as_str())
                .or_else(|| error["message"].as_str())
                .unwrap_or_default(),
            data: &error["data"],
        };
        if let Some(error) = named(&server).or_else(|| refine.and_then(|refine| refine(&server))) {
            return Err(error);
        }
    }
    check_status(response, now_ms).map_err(AdminError::from)
}

/// Refuse a change of the account of `scope` before any request.
pub(super) fn not_self(scope: &AccountScope, user_id: &str) -> AdminResult<()> {
    if scope.user_id == user_id {
        Err(AdminError::SelfDemotionForbidden)
    } else {
        Ok(())
    }
}
