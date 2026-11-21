use affine_client::remote::{
    AccountMail, AccountPort, AccountProfile, AccountSecurity, RemoteError, RemoteFuture,
    RemoteResult, UserSettings, UserSettingsPatch, UserSettingsPort,
};
use affine_store::AccountScope;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{
    api_client::GraphqlRequest,
    http::{CompatV027Adapter, RawHttpTransport, multipart, protocol},
};

const SETTINGS: &str = "query getUserSettings { currentUser { id settings { receiveCommentEmail receiveInvitationEmail receiveMentionEmail } } }";
const UPDATE_SETTINGS: &str = "mutation updateUserSettings($input: UpdateUserSettingsInput!) { updateSettings(input: $input) }";
const SECURITY: &str =
    "query getAccountSecurity { currentUser { id email emailVerified hasPassword } }";
const UPDATE_PROFILE: &str = "mutation updateUserProfile($input: UpdateUserInput!) { updateProfile(input: $input) { id email name avatarUrl } }";
const UPLOAD_AVATAR: &str = "mutation uploadAvatar($avatar: Upload!) { uploadAvatar(avatar: $avatar) { id email name avatarUrl } }";
const REMOVE_AVATAR: &str = "mutation removeAvatar { removeAvatar { success } }";
const DELETE_ACCOUNT: &str = "mutation deleteAccount { deleteAccount { success } }";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSettings {
    receive_comment_email: bool,
    receive_invitation_email: bool,
    receive_mention_email: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireProfile {
    id: String,
    email: Option<String>,
    name: Option<String>,
    avatar_url: Option<String>,
}

/// Read the user object at `field` and check that it belongs to the account of `scope`.
fn own_user<T: for<'de> Deserialize<'de>>(
    data: &mut Value,
    field: &str,
    scope: &AccountScope,
) -> RemoteResult<T> {
    let user = data
        .get_mut(field)
        .map(Value::take)
        .filter(|user| !user.is_null())
        .ok_or(RemoteError::SessionExpired)?;
    if user["id"].as_str() != Some(scope.user_id.as_str()) {
        return Err(RemoteError::SessionExpired);
    }
    serde_json::from_value(user).map_err(|_| protocol("Invalid account fields"))
}

fn profile(data: &mut Value, field: &str, scope: &AccountScope) -> RemoteResult<AccountProfile> {
    let user: WireProfile = own_user(data, field, scope)?;
    Ok(AccountProfile {
        id: user.id,
        email: user.email,
        name: user.name,
        avatar_url: user.avatar_url,
    })
}

fn success(data: &Value, field: &str) -> RemoteResult<()> {
    match data[field]["success"].as_bool() {
        Some(true) => Ok(()),
        _ => Err(protocol("Account change has no receipt")),
    }
}

fn settings_input(patch: UserSettingsPatch) -> Value {
    let mut input = Map::new();
    for (field, value) in [
        ("receiveCommentEmail", patch.receive_comment_email),
        ("receiveInvitationEmail", patch.receive_invitation_email),
        ("receiveMentionEmail", patch.receive_mention_email),
    ] {
        if let Some(value) = value {
            input.insert(field.into(), Value::Bool(value));
        }
    }
    Value::Object(input)
}

/// The operation and the callback path of the web page that finishes each mail action.
fn mail_operation(mail: AccountMail) -> (&'static str, &'static str) {
    match mail {
        AccountMail::ChangePassword => ("sendChangePasswordEmail", "/auth/changePassword"),
        AccountMail::SetPassword => ("sendSetPasswordEmail", "/auth/setPassword"),
        AccountMail::ChangeEmail => ("sendChangeEmail", "/auth/changeEmail"),
        AccountMail::VerifyEmail => ("sendVerifyEmail", "/auth/verify-email"),
    }
}

impl<T: RawHttpTransport> UserSettingsPort for CompatV027Adapter<T> {
    fn user_settings<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, UserSettings> {
        Box::pin(async move {
            #[derive(Deserialize)]
            struct User {
                settings: WireSettings,
            }
            let mut data = self
                .scoped_graphql(scope, "getUserSettings", SETTINGS, json!({}))
                .await?;
            let settings = own_user::<User>(&mut data, "currentUser", scope)?.settings;
            Ok(UserSettings {
                receive_comment_email: settings.receive_comment_email,
                receive_invitation_email: settings.receive_invitation_email,
                receive_mention_email: settings.receive_mention_email,
            })
        })
    }

    fn update_user_settings<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        patch: UserSettingsPatch,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            let variables = json!({ "input": settings_input(patch) });
            let data = self
                .scoped_graphql(scope, "updateUserSettings", UPDATE_SETTINGS, variables)
                .await?;
            match data["updateSettings"].as_bool() {
                Some(true) => Ok(()),
                _ => Err(protocol("Settings change has no receipt")),
            }
        })
    }
}

impl<T: RawHttpTransport> AccountPort for CompatV027Adapter<T> {
    fn account_security<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountSecurity> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct User {
                email: String,
                email_verified: bool,
                has_password: Option<bool>,
            }
            let mut data = self
                .scoped_graphql(scope, "getAccountSecurity", SECURITY, json!({}))
                .await?;
            let user: User = own_user(&mut data, "currentUser", scope)?;
            Ok(AccountSecurity {
                email: user.email,
                email_verified: user.email_verified,
                has_password: user.has_password.unwrap_or(false),
            })
        })
    }

    fn rename_account<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        name: &'a str,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async move {
            if name.trim().is_empty() {
                return Err(protocol("The account name is empty"));
            }
            let variables = json!({ "input": { "name": name } });
            let mut data = self
                .scoped_graphql(scope, "updateUserProfile", UPDATE_PROFILE, variables)
                .await?;
            profile(&mut data, "updateProfile", scope)
        })
    }

    fn upload_avatar<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async move {
            if !mime.starts_with("image/") {
                return Err(protocol("The avatar is not an image"));
            }
            if bytes.is_empty() {
                return Err(protocol("The avatar is empty"));
            }
            let ctx = self.scoped_context(scope)?;
            let request = multipart(
                &ctx,
                GraphqlRequest {
                    operation_name: "uploadAvatar".into(),
                    query: UPLOAD_AVATAR.into(),
                    variables: json!({ "avatar": null }),
                },
                "avatar",
                "avatar",
                mime,
                &bytes,
            )?;
            let mut data: Value = self.graphql(&scope.origin, request).await?;
            profile(&mut data, "uploadAvatar", scope)
        })
    }

    fn remove_avatar<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            let data = self
                .scoped_graphql(scope, "removeAvatar", REMOVE_AVATAR, json!({}))
                .await?;
            success(&data, "removeAvatar")
        })
    }

    fn send_account_mail<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        mail: AccountMail,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            let (operation, callback) = mail_operation(mail);
            let document = format!(
                "mutation {operation}($callbackUrl: String!) {{ {operation}(callbackUrl: $callbackUrl) }}"
            );
            let sent = self
                .scoped_graphql_bool(
                    scope,
                    operation,
                    &document,
                    json!({ "callbackUrl": callback }),
                )
                .await?;
            if !sent {
                return Err(protocol("The server did not send the mail"));
            }
            Ok(())
        })
    }

    fn delete_account<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            let data = self
                .scoped_graphql(scope, "deleteAccount", DELETE_ACCOUNT, json!({}))
                .await?;
            success(&data, "deleteAccount")
        })
    }
}
