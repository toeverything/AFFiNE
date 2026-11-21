//! Account settings: email preferences, profile, security mails, and account deletion.

use affine_store::AccountScope;

use super::{AccountProfile, RemoteFuture};

/// The notification mails that the account receives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UserSettings {
    pub receive_comment_email: bool,
    pub receive_invitation_email: bool,
    pub receive_mention_email: bool,
}

/// A change to some of the notification mails. A `None` field keeps its value.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UserSettingsPatch {
    pub receive_comment_email: Option<bool>,
    pub receive_invitation_email: Option<bool>,
    pub receive_mention_email: Option<bool>,
}

pub trait UserSettingsPort {
    fn user_settings<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, UserSettings>;

    fn update_user_settings<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        patch: UserSettingsPatch,
    ) -> RemoteFuture<'a, ()>;
}

/// The sign-in facts that select the security actions of the account page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountSecurity {
    pub email: String,
    pub email_verified: bool,
    pub has_password: bool,
}

/// A mail that the server sends to the account email with a link to finish the action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountMail {
    ChangePassword,
    SetPassword,
    ChangeEmail,
    VerifyEmail,
}

pub trait AccountPort {
    fn account_security<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountSecurity>;

    fn rename_account<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        name: &'a str,
    ) -> RemoteFuture<'a, AccountProfile>;

    /// The server converts the image and replaces the previous avatar.
    fn upload_avatar<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, AccountProfile>;

    fn remove_avatar<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, ()>;

    fn send_account_mail<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        mail: AccountMail,
    ) -> RemoteFuture<'a, ()>;

    /// Fails with `RemoteError::OwnsTeamWorkspace` while the account owns a team workspace.
    fn delete_account<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, ()>;
}
