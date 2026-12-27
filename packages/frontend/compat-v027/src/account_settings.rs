use affine_client::remote::{
    AccountMail, AccountPort, AccountProfile, AccountSecurity, ByteStreamPort, RemoteError,
    RemoteFuture, RemoteResult, StreamMethod, StreamRequest, UserSettings, UserSettingsPatch,
    UserSettingsPort,
};
use affine_store::AccountScope;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{
    api_client::GraphqlRequest,
    http::{CompatV027Adapter, RawHttpTransport, multipart, protocol, valid_path_segment},
};

const SETTINGS: &str = "query getUserSettings { currentUser { id settings { receiveCommentEmail receiveInvitationEmail receiveMentionEmail } } }";
const UPDATE_SETTINGS: &str = "mutation updateUserSettings($input: UpdateUserSettingsInput!) { updateSettings(input: $input) }";
const SECURITY: &str =
    "query getAccountSecurity { currentUser { id email emailVerified hasPassword } }";
const UPDATE_PROFILE: &str = "mutation updateUserProfile($input: UpdateUserInput!) { updateProfile(input: $input) { id email name avatarUrl } }";
const UPLOAD_AVATAR: &str = "mutation uploadAvatar($avatar: Upload!) { uploadAvatar(avatar: $avatar) { id email name avatarUrl } }";
const REMOVE_AVATAR: &str = "mutation removeAvatar { removeAvatar { success } }";
const DELETE_ACCOUNT: &str = "mutation deleteAccount { deleteAccount { success } }";
const AVATAR_DIR: &str = "api/avatars";
const MAX_AVATAR_BYTES: usize = 5 * 1024 * 1024;

fn avatar_path<'a>(scope: &AccountScope, url: &'a str) -> Option<&'a str> {
    if url.len() > 2048
        || url
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
        || url.contains(['\\', '#'])
    {
        return None;
    }
    let path = if url.starts_with('/') {
        url
    } else {
        let (scheme, rest) = url.split_once("://")?;
        let path_start = rest.find('/')?;
        if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
            || rest[..path_start].contains(['@', '?'])
            || !scope.origin.matches_transport_endpoint(url)
        {
            return None;
        }
        &rest[path_start..]
    };
    let (directory, object) = path
        .split('?')
        .next()?
        .strip_prefix('/')?
        .rsplit_once('/')?;
    if (directory != AVATAR_DIR && directory.split('/').next()?.eq_ignore_ascii_case("api"))
        || !directory.split('/').all(|segment| {
            valid_path_segment(segment)
                && segment.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
                })
        })
    {
        return None;
    }
    let stamp = object
        .strip_prefix(scope.user_id.as_str())?
        .strip_prefix("-avatar-")?;
    let (stamp, suffix) = stamp
        .split_once('-')
        .map_or((stamp, None), |(stamp, suffix)| (stamp, Some(suffix)));
    if stamp.is_empty()
        || !stamp.bytes().all(|byte| byte.is_ascii_digit())
        || suffix.is_some_and(|suffix| {
            suffix.len() != 8 || !suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        || !object
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(path)
}

/// Read this account's uploaded avatar from the server that issued its profile.
pub async fn read_account_avatar(
    port: &mut dyn ByteStreamPort,
    scope: &AccountScope,
    url: &str,
) -> RemoteResult<Vec<u8>> {
    let path = avatar_path(scope, url).ok_or(RemoteError::PermissionRevoked)?;
    let mut response = port
        .open_stream(
            scope,
            StreamRequest {
                method: StreamMethod::Get,
                path: path.to_owned(),
                headers: vec![("cache-control".into(), "no-cache".into())],
                body: None,
            },
        )
        .await?;
    if response.status != 200
        || !response
            .header("content-type")
            .is_some_and(|mime| mime.starts_with("image/"))
    {
        return Err(protocol("The avatar response is not an image"));
    }
    let too_large = || protocol("The avatar response is too large");
    if response
        .header("content-length")
        .and_then(|length| length.parse::<u64>().ok())
        .is_some_and(|length| length > MAX_AVATAR_BYTES as u64)
    {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.next_chunk().await? {
        if chunk.len() > MAX_AVATAR_BYTES - bytes.len() {
            return Err(too_large());
        }
        bytes.extend(chunk);
    }
    if bytes.is_empty() {
        return Err(protocol("The avatar response is empty"));
    }
    Ok(bytes)
}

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

#[cfg(test)]
mod avatar_tests {
    use std::collections::VecDeque;

    use affine_client::remote::{ByteStream, ChunkSource};
    use affine_store::CanonicalOrigin;

    use super::*;

    fn scope() -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse("https://cloud.example").unwrap(),
            user_id: "lin".into(),
        }
    }

    #[test]
    fn avatar_urls_stay_on_the_account_server_and_route() {
        for valid in [
            "/api/avatars/lin-avatar-123",
            "/api/avatars/lin-avatar-123-abcdef00?version=2",
            "/mod-dotted/lin-avatar-123",
            "/media/avatars.v2/profile_cache/lin-avatar-123-abcdef00?version=2",
        ] {
            let absolute = format!("https://cloud.example:443{valid}");
            for url in [valid, absolute.as_str()] {
                assert_eq!(avatar_path(&scope(), url), Some(valid));
            }
        }
        for url in [
            "https://cdn.example/api/avatars/lin-avatar-123",
            "https://cdn.example/mod-dotted/lin-avatar-123",
            "http://cloud.example/api/avatars/lin-avatar-123",
            "https://cloud.example:8443/api/avatars/lin-avatar-123",
            "https://user@cloud.example/api/avatars/lin-avatar-123",
            "//cloud.example/api/avatars/lin-avatar-123",
            "/api/avatars/bob-avatar-123",
            "/mod-dotted/bob-avatar-123",
            "lin-avatar-123",
            "/lin-avatar-123",
            "/mod-dottedlin-avatar-123",
            "/api/other/lin-avatar-123",
            "/api/avatars/other/lin-avatar-123",
            "/mod-dotted//lin-avatar-123",
            "/mod-dotted/./lin-avatar-123",
            "/mod-dotted/../lin-avatar-123",
            "/mod%2Fdotted/lin-avatar-123",
            "/mod-dotted/lin-avatar-v2",
            "/mod-dotted/lin-avatar-123-abcdef",
            "/mod-dotted/lin-avatar-123-abcdefghijkl",
            "/api/avatars/lin-avatar-123%2fextra",
            "/api/avatars/lin-avatar-123/../../auth/session",
            "/api/avatars/lin-avatar-123#fragment",
            "/api/avatars/lin-avatar-123\\extra",
            "/api/auth/session",
        ] {
            assert_eq!(avatar_path(&scope(), url), None, "{url}");
        }
    }

    struct Chunks(VecDeque<Vec<u8>>);

    impl ChunkSource for Chunks {
        fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
            Box::pin(async { Ok(self.0.pop_front()) })
        }
    }

    struct AvatarPort(Option<ByteStream>);

    impl ByteStreamPort for AvatarPort {
        fn open_stream<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            request: StreamRequest,
        ) -> RemoteFuture<'a, ByteStream> {
            assert_eq!(scope.user_id, "lin");
            assert_eq!(scope.origin.as_str(), "https://cloud.example");
            assert_eq!(request.method, StreamMethod::Get);
            assert_eq!(request.path, "/api/avatars/lin-avatar-123");
            assert_eq!(
                request.headers,
                [(String::from("cache-control"), String::from("no-cache"))]
            );
            assert!(request.body.is_none());
            Box::pin(async { Ok(self.0.take().expect("one request")) })
        }
    }

    #[tokio::test]
    async fn avatar_reads_accept_image_bytes_and_bound_the_body() {
        let url = "/api/avatars/lin-avatar-123";
        for (status, mime, length, chunks, expected) in [
            (
                200,
                "image/webp",
                Some(4),
                vec![b"RI".to_vec(), b"FF".to_vec()],
                Some(b"RIFF"),
            ),
            (200, "text/html", None, vec![b"RIFF".to_vec()], None),
            (206, "image/webp", None, vec![b"RIFF".to_vec()], None),
            (200, "image/webp", Some(MAX_AVATAR_BYTES + 1), vec![], None),
            (
                200,
                "image/webp",
                None,
                vec![vec![0; MAX_AVATAR_BYTES], vec![0]],
                None,
            ),
            (200, "image/webp", None, vec![], None),
        ] {
            let mut headers = vec![("Content-Type".into(), mime.into())];
            if let Some(length) = length {
                headers.push(("Content-Length".into(), length.to_string()));
            }
            let mut port = AvatarPort(Some(ByteStream::new(
                status,
                headers,
                Box::new(Chunks(chunks.into())),
            )));
            let bytes = read_account_avatar(&mut port, &scope(), url).await;
            assert!(port.0.is_none());
            assert_eq!(
                bytes.as_deref().ok(),
                expected.map(|bytes| bytes.as_slice())
            );
        }
        let mut port = AvatarPort(None);
        assert_eq!(
            read_account_avatar(&mut port, &scope(), "/api/avatars/bob-avatar-123").await,
            Err(RemoteError::PermissionRevoked)
        );
    }
}
