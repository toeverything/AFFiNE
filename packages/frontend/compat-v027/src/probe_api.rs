use affine_client::remote::{
    OAuthProvider, RemoteError, RemoteFuture, RemoteResult, ServerCapabilities, ServerDeployment,
    ServerProbe, ServerProbePort, ensure_supported_server_version,
};
use affine_store::CanonicalOrigin;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    api_client::GraphqlResponse,
    http::{CompatV027Adapter, RawHttpTransport, check_status, decode_graphql, protocol, query},
};

pub(crate) const SERVER_CONFIG: &str = "query serverConfig { serverConfig { version baseUrl name features type initialized credentialsRequirement { password { minLength maxLength } } } }";
const OAUTH_PROVIDERS: &str = "query oauthProviders { serverConfig { oauthProviders } }";

/// A server that predates the `version` field fails the validation of the query with
/// `Cannot query field "version" on type "ServerConfigType"` or
/// `Field "version" is not defined by type "ServerConfigType"`. Only the field that the message
/// names counts, not a suggestion after it.
fn is_missing_version_field(message: &str) -> bool {
    let words: Vec<&str> = message
        .split_whitespace()
        .map(|word| word.trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '.' | ',' | '?')))
        .collect();
    let Some(field_at) = words
        .iter()
        .position(|word| word.eq_ignore_ascii_case("field"))
    else {
        return false;
    };
    let named_type = words[field_at..]
        .iter()
        .position(|word| *word == "type")
        .and_then(|at| words.get(field_at + at + 1));
    let lower = message.to_ascii_lowercase();
    (lower.contains("cannot query field") || lower.contains("is not defined by type"))
        && words.get(field_at + 1) == Some(&"version")
        && matches!(named_type, Some(&("ServerConfigType" | "ServerConfig")))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerConfigData {
    server_config: Value,
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    pub(crate) async fn server_config(
        &mut self,
        origin: &CanonicalOrigin,
        operation: &str,
        document: &str,
    ) -> RemoteResult<Value> {
        let request = query(&self.context(), operation, document, json!({}))?;
        let response = self.send(origin, request).await?;
        // Read the errors apart from the data, because an old server may send partial data.
        // Only HTTP 200 and 400 carry GraphQL schema validation failures; 5xx and other HTTP
        // errors must flow through `check_status` as transient or protocol errors.
        if matches!(response.status, 200 | 400)
            && let Ok(envelope) = serde_json::from_slice::<GraphqlResponse<Value>>(&response.body)
            && envelope
                .errors
                .iter()
                .any(|error| is_missing_version_field(&error.message))
        {
            return Err(RemoteError::UnsupportedServerVersion);
        }
        check_status(&response, self.now_ms)?;
        let data: ServerConfigData = decode_graphql(&response, self.now_ms)?;
        Ok(data.server_config)
    }
}

/// Decode `ServerConfigType.type` into a strongly typed deployment mode.
pub(crate) fn decode_server_deployment(kind: &str) -> RemoteResult<ServerDeployment> {
    match kind {
        "Affine" | "Cloud" => Ok(ServerDeployment::Cloud),
        "Selfhosted" => Ok(ServerDeployment::Selfhosted),
        _ => Err(protocol("Invalid server deployment type")),
    }
}

/// Decode `ServerConfigType.{type, features}` into strongly typed server capabilities.
pub(crate) fn decode_server_capabilities<'a>(
    kind: &str,
    features: impl IntoIterator<Item = &'a str>,
) -> RemoteResult<ServerCapabilities> {
    let deployment = decode_server_deployment(kind)?;
    let (mut has_payment, mut has_selfhosted_oss, mut has_selfhosted_pro) = (false, false, false);
    for feature in features {
        match feature {
            "Payment" => has_payment = true,
            "SelfhostedOss" => has_selfhosted_oss = true,
            "SelfhostedPro" => has_selfhosted_pro = true,
            _ => {}
        }
    }
    Ok(ServerCapabilities {
        deployment,
        has_payment,
        has_selfhosted_oss,
        has_selfhosted_pro,
    })
}

/// Decode `ServerConfigType.{features, oauthProviders}` into typed OAuth providers.
///
/// - Without `"OAuth"` in `features`, returns `Some(vec![])` (explicitly disabled).
/// - With `"OAuth"` and an `oauthProviders` array, returns `Some(providers)` deduplicated with
///   unknown entries ignored.
/// - With `"OAuth"` and no `oauthProviders` array, returns `None` (unknown).
pub(crate) fn decode_oauth_providers<'a>(
    features: impl IntoIterator<Item = &'a str>,
    providers: Option<&Value>,
) -> Option<Vec<OAuthProvider>> {
    if !features
        .into_iter()
        .any(|feature| feature.eq_ignore_ascii_case("oauth"))
    {
        return Some(Vec::new());
    }
    let arr = providers.and_then(Value::as_array)?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let parsed = item
            .as_str()
            .and_then(|raw| match raw.trim().to_ascii_lowercase().as_str() {
                "google" => Some(OAuthProvider::Google),
                "github" => Some(OAuthProvider::GitHub),
                "apple" => Some(OAuthProvider::Apple),
                "oidc" => Some(OAuthProvider::Oidc),
                _ => None,
            });
        if let Some(provider) = parsed
            && !out.contains(&provider)
        {
            out.push(provider);
        }
    }
    Some(out)
}

impl<T: RawHttpTransport> ServerProbePort for CompatV027Adapter<T> {
    fn probe<'a>(&'a mut self, origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        Box::pin(async move {
            let mut config = self
                .server_config(origin, "serverConfig", SERVER_CONFIG)
                .await?;
            let version = config["version"].as_str().unwrap_or_default().to_owned();
            ensure_supported_server_version(&version)?;
            let name = config["name"]
                .as_str()
                .ok_or_else(|| protocol("Server config has no name"))?
                .to_owned();
            let features: Vec<&str> = config["features"]
                .as_array()
                .ok_or_else(|| protocol("Server config has no features"))?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let captcha_required = features.contains(&"Captcha");
            let capabilities = config["type"]
                .as_str()
                .and_then(|kind| decode_server_capabilities(kind, features.iter().copied()).ok());
            let oauth_providers = if features.contains(&"OAuth") {
                let oauth = self
                    .server_config(origin, "oauthProviders", OAUTH_PROVIDERS)
                    .await?;
                let raw = oauth.get("oauthProviders");
                let decoded = decode_oauth_providers(features.iter().copied(), raw);
                if let Some(providers @ Value::Array(_)) = raw {
                    config["oauthProviders"] = providers.clone();
                }
                decoded
            } else {
                config["oauthProviders"] = Value::Array(Vec::new());
                Some(Vec::new())
            };
            Ok(ServerProbe {
                name,
                version,
                captcha_required,
                capabilities,
                oauth_providers,
                config: Some(config),
            })
        })
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::http::{HttpClient, NativeClient, NativePlatform, RawHttpRequest, RawHttpResponse};

    const ORIGIN: &str = "https://notes.example.com";

    #[derive(Default)]
    struct Tape {
        requests: Vec<RawHttpRequest>,
        replies: VecDeque<RawHttpResponse>,
    }

    impl RawHttpTransport for Tape {
        fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
            self.requests.push(request);
            let reply = self
                .replies
                .pop_front()
                .ok_or_else(|| protocol("unexpected request"));
            Box::pin(async move { reply })
        }
    }

    fn reply(status: u16, body: Value) -> RawHttpResponse {
        RawHttpResponse {
            status,
            headers: Vec::new(),
            body: body.to_string().into_bytes(),
        }
    }

    fn config(version: &str, features: &[&str]) -> Value {
        json!({
            "version": version,
            "baseUrl": ORIGIN,
            "name": "Team",
            "features": features,
            "type": "Selfhosted",
            "initialized": true,
            "credentialsRequirement": { "password": { "minLength": 8, "maxLength": 32 } },
        })
    }

    async fn probe(replies: Vec<RawHttpResponse>) -> (RemoteResult<ServerProbe>, Vec<String>) {
        let mut adapter = CompatV027Adapter::new(
            Tape {
                replies: replies.into(),
                ..Tape::default()
            },
            HttpClient::Native(NativeClient {
                installation_id: "install-1".into(),
                platform: NativePlatform::Ios,
                device_name: None,
            }),
            0,
        );
        let origin = CanonicalOrigin::parse(ORIGIN).unwrap();
        let result = adapter.probe(&origin).await;
        let operations = adapter
            .into_transport()
            .requests
            .iter()
            .map(|request| {
                assert_eq!(request.url, format!("{ORIGIN}/graphql"));
                let body: Value = serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                body["operationName"].as_str().unwrap().to_owned()
            })
            .collect();
        (result, operations)
    }

    #[tokio::test]
    async fn probe_reads_the_server_config_and_oauth_providers_of_supported_servers() {
        let (result, operations) = probe(vec![
            reply(
                200,
                json!({ "data": { "serverConfig": config("0.27.5", &["Captcha", "OAuth"]) } }),
            ),
            reply(
                200,
                json!({ "data": { "serverConfig": { "oauthProviders": ["Google", "Apple"] } } }),
            ),
        ])
        .await;
        let mut expected = config("0.27.5", &["Captcha", "OAuth"]);
        expected["oauthProviders"] = json!(["Google", "Apple"]);
        assert_eq!(
            result,
            Ok(ServerProbe {
                name: "Team".into(),
                version: "0.27.5".into(),
                captcha_required: true,
                capabilities: Some(ServerCapabilities {
                    deployment: ServerDeployment::Selfhosted,
                    has_payment: false,
                    has_selfhosted_oss: false,
                    has_selfhosted_pro: false,
                }),
                oauth_providers: Some(vec![OAuthProvider::Google, OAuthProvider::Apple]),
                config: Some(expected),
            })
        );
        assert_eq!(operations, ["serverConfig", "oauthProviders"]);

        let (result, operations) = probe(vec![reply(
            200,
            json!({ "data": { "serverConfig": config("0.28.0-beta.1", &["Payment"]) } }),
        )])
        .await;
        let probed = result.unwrap();
        assert!(!probed.captcha_required);
        assert_eq!(
            probed.capabilities,
            Some(ServerCapabilities {
                deployment: ServerDeployment::Selfhosted,
                has_payment: true,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            })
        );
        assert_eq!(probed.oauth_providers, Some(Vec::new()));
        assert_eq!(probed.config.unwrap()["oauthProviders"], json!([]));
        assert_eq!(operations, ["serverConfig"]);

        for (kind, features, expected_caps, expected_captcha) in [
            (
                Some("Affine"),
                ["Payment", "OAuth", "Captcha"].as_slice(),
                Some(ServerCapabilities {
                    deployment: ServerDeployment::Cloud,
                    has_payment: true,
                    has_selfhosted_oss: false,
                    has_selfhosted_pro: false,
                }),
                true,
            ),
            (
                Some("Cloud"),
                ["Payment"].as_slice(),
                Some(ServerCapabilities {
                    deployment: ServerDeployment::Cloud,
                    has_payment: true,
                    has_selfhosted_oss: false,
                    has_selfhosted_pro: false,
                }),
                false,
            ),
            (
                Some("Selfhosted"),
                ["Captcha"].as_slice(),
                Some(ServerCapabilities {
                    deployment: ServerDeployment::Selfhosted,
                    has_payment: false,
                    has_selfhosted_oss: false,
                    has_selfhosted_pro: false,
                }),
                true,
            ),
            (None, ["Payment"].as_slice(), None, false),
            (Some("EnterpriseV9"), ["Payment"].as_slice(), None, false),
        ] {
            let mut body = config("0.27.5", features);
            if let Some(kind) = kind {
                body["type"] = json!(kind);
            } else {
                body.as_object_mut().unwrap().remove("type");
            }
            let mut replies = vec![reply(200, json!({ "data": { "serverConfig": body } }))];
            if features.contains(&"OAuth") {
                replies.push(reply(
                    200,
                    json!({ "data": { "serverConfig": { "oauthProviders": ["Google"] } } }),
                ));
            }
            let (result, _) = probe(replies).await;
            let probed = result.expect("probe must not fail on missing or unknown deployment type");
            assert_eq!(probed.capabilities, expected_caps, "{kind:?}");
            assert_eq!(probed.captcha_required, expected_captcha, "{kind:?}");
        }
    }

    #[test]
    fn decode_server_capabilities_validates_deployment_and_payment_feature() {
        for (kind, features, expected, expected_free_oss) in [
            (
                "Affine",
                ["OAuth", "Payment"].as_slice(),
                ServerCapabilities {
                    deployment: ServerDeployment::Cloud,
                    has_payment: true,
                    has_selfhosted_oss: false,
                    has_selfhosted_pro: false,
                },
                false,
            ),
            (
                "Cloud",
                ["Payment"].as_slice(),
                ServerCapabilities {
                    deployment: ServerDeployment::Cloud,
                    has_payment: true,
                    has_selfhosted_oss: false,
                    has_selfhosted_pro: false,
                },
                false,
            ),
            (
                "Selfhosted",
                ["Captcha"].as_slice(),
                ServerCapabilities {
                    deployment: ServerDeployment::Selfhosted,
                    has_payment: false,
                    has_selfhosted_oss: false,
                    has_selfhosted_pro: false,
                },
                false,
            ),
            (
                "Selfhosted",
                ["Captcha", "SelfhostedOss"].as_slice(),
                ServerCapabilities {
                    deployment: ServerDeployment::Selfhosted,
                    has_payment: false,
                    has_selfhosted_oss: true,
                    has_selfhosted_pro: false,
                },
                true,
            ),
            (
                "Selfhosted",
                ["Captcha", "SelfhostedPro"].as_slice(),
                ServerCapabilities {
                    deployment: ServerDeployment::Selfhosted,
                    has_payment: false,
                    has_selfhosted_oss: false,
                    has_selfhosted_pro: true,
                },
                false,
            ),
            (
                "Selfhosted",
                ["Captcha", "SelfhostedOss", "SelfhostedPro"].as_slice(),
                ServerCapabilities {
                    deployment: ServerDeployment::Selfhosted,
                    has_payment: false,
                    has_selfhosted_oss: true,
                    has_selfhosted_pro: true,
                },
                false,
            ),
        ] {
            let decoded =
                decode_server_capabilities(kind, features.iter().copied()).expect("valid kind");
            assert_eq!(decoded, expected, "{kind} {features:?}");
            assert_eq!(
                decoded.is_free_oss(),
                expected_free_oss,
                "{kind} {features:?} is_free_oss"
            );
        }
        assert!(matches!(
            decode_server_capabilities("UnknownKind", ["Payment"]),
            Err(RemoteError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn decode_oauth_providers_and_probe_cover_all_four_oauth_states() {
        let cases = [
            (
                ["OAuth"].as_slice(),
                Some(json!(["GitHub", "OIDC", "Unknown", "github"])),
                Some(vec![OAuthProvider::GitHub, OAuthProvider::Oidc]),
            ),
            (["OAuth"].as_slice(), Some(json!([])), Some(Vec::new())),
            (
                ["Captcha", "Payment"].as_slice(),
                Some(json!(["Google"])),
                Some(Vec::new()),
            ),
            (["OAuth"].as_slice(), None, None),
            (["OAuth"].as_slice(), Some(Value::Null), None),
        ];
        for (features, raw, expected) in cases {
            assert_eq!(
                decode_oauth_providers(features.iter().copied(), raw.as_ref()),
                expected,
                "{features:?} {raw:?}"
            );
        }

        // Probe with `"OAuth"` feature whose `oauthProviders` field is null/missing yields `None`.
        let (result, operations) = probe(vec![
            reply(
                200,
                json!({ "data": { "serverConfig": config("0.27.5", &["OAuth"]) } }),
            ),
            reply(200, json!({ "data": { "serverConfig": {} } })),
        ])
        .await;
        let probed = result.expect("missing oauthProviders list stays unknown");
        assert_eq!(probed.oauth_providers, None);
        assert_eq!(operations, ["serverConfig", "oauthProviders"]);
    }

    #[tokio::test]
    async fn workspace_capabilities_decodes_cloud_deployment_type() {
        use affine_client::remote::WorkspaceMembersPort;
        use affine_store::AccountScope;

        let scope = AccountScope {
            origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
            user_id: "alice".into(),
        };
        let mut adapter = CompatV027Adapter::new(
            Tape {
                replies: vec![reply(
                    200,
                    json!({
                        "data": {
                            "serverConfig": { "type": "Cloud" },
                            "workspace": {
                                "role": "Owner",
                                "memberCount": 2,
                                "permissions": {
                                    "Workspace_Users_Read": true,
                                    "Workspace_Users_Manage": true,
                                    "Workspace_Administrators_Manage": true,
                                    "Workspace_TransferOwner": true
                                },
                                "quota": { "memberLimit": 5 }
                            }
                        }
                    }),
                )]
                .into(),
                ..Tape::default()
            },
            HttpClient::Web {
                origin: scope.origin.clone(),
            },
            0,
        );
        adapter.bind_cookie(Some(scope.clone()));

        let capabilities = adapter
            .workspace_capabilities(&scope, "ws-1")
            .await
            .unwrap();
        assert!(!capabilities.is_selfhosted);
        assert!(capabilities.is_owner);
        assert_eq!(
            (capabilities.seat_limit, capabilities.member_count),
            (Some(5), 2)
        );
    }

    #[test]
    fn only_a_missing_version_field_of_the_server_config_counts_as_an_old_server() {
        for (message, missing) in [
            (
                r#"Cannot query field "version" on type "ServerConfigType"."#,
                true,
            ),
            (
                r#"Cannot query field "version" on type "ServerConfig"."#,
                true,
            ),
            (
                "Field 'version' is not defined by type 'ServerConfigType'.",
                true,
            ),
            (
                r#"Cannot query field "versionLabel" on type "ServerConfigType"."#,
                false,
            ),
            (
                r#"Cannot query field "versionLabel" on type "ServerConfigType". Did you mean "version"?"#,
                false,
            ),
            (
                r#"Cannot query field "conversion" on type "ServerConfigType"."#,
                false,
            ),
            (
                r#"Access denied to field "version" on type "ServerConfigType"."#,
                false,
            ),
            (r#"Cannot query field "version" on type "UserType"."#, false),
            (
                r#"Cannot query field "version" on type "ServerConfigTypeV2"."#,
                false,
            ),
            ("Version is not supported by ServerConfigType", false),
            ("", false),
        ] {
            assert_eq!(is_missing_version_field(message), missing, "{message}");
        }
    }

    #[tokio::test]
    async fn probe_rejects_servers_below_the_minimum_version_before_any_other_request() {
        let missing_field = |message: &str| {
            reply(
                400,
                json!({ "errors": [{ "message": message, "extensions": { "code": "GRAPHQL_VALIDATION_FAILED" } }] }),
            )
        };
        let mut without_version = config("0.27.5", &["OAuth"]);
        without_version.as_object_mut().unwrap().remove("version");
        let cases = [
            reply(200, json!({ "data": { "serverConfig": without_version } })),
            reply(
                200,
                json!({ "data": { "serverConfig": config("0.27.4", &["OAuth"]) } }),
            ),
            reply(
                200,
                json!({ "data": { "serverConfig": config("0.27.4-beta.9", &["OAuth"]) } }),
            ),
            reply(
                200,
                json!({ "data": { "serverConfig": config("0.26.0", &["OAuth"]) } }),
            ),
            missing_field("Cannot query field \"version\" on type \"ServerConfigType\"."),
            missing_field("Field 'version' is not defined by type 'ServerConfigType'."),
            reply(
                200,
                json!({
                    "data": {},
                    "errors": [{ "message": "Cannot query field \"version\" on type \"ServerConfig\"." }],
                }),
            ),
        ];
        for case in cases {
            let (result, operations) = probe(vec![case]).await;
            assert_eq!(result, Err(RemoteError::UnsupportedServerVersion));
            assert_eq!(operations, ["serverConfig"]);
        }
        let (result, _) = probe(vec![reply(
            200,
            json!({ "errors": [{ "message": "Too many requests", "extensions": { "code": "TOO_MANY_REQUEST" } }] }),
        )])
        .await;
        assert_eq!(
            result,
            Err(RemoteError::RateLimited {
                retry_after_ms: None
            })
        );
        let (result, _) = probe(vec![reply(
            503,
            json!({
                "errors": [{ "message": "Cannot query field \"version\" on type \"ServerConfigType\"." }]
            }),
        )])
        .await;
        assert_eq!(result, Err(RemoteError::TransientNetwork));
        let (result, _) = probe(vec![reply(
            403,
            json!({
                "errors": [{ "message": "Access denied to field \"version\" on type \"ServerConfigType\"." }]
            }),
        )])
        .await;
        assert_eq!(result, Err(RemoteError::PermissionRevoked));
        let (result, _) = probe(vec![reply(
            200,
            json!({
                "errors": [{ "message": "Access denied to field \"version\" on type \"ServerConfigType\"." }]
            }),
        )])
        .await;
        assert!(matches!(result, Err(RemoteError::Protocol(_))));
    }
}
