use affine_client::remote::{
    CommentDocMode, MentionInput, MentionOutcome, PublicUser, PublicUserLookup, RemoteError,
    RemoteFuture, RemoteResult,
};
use affine_store::AccountScope;
use serde_json::{Value, json};

use crate::{
    http::{
        CompatV027Adapter, RawHttpResponse, RawHttpTransport, check_status, decode_graphql_value,
        protocol, query, response_signals_auth,
    },
    json_decode::{as_object, opt_string, req_string},
};

const PUBLIC_USER: &str =
    include_str!("../../../common/graphql/src/graphql/get-public-user-by-id.gql");
const MENTION_USER: &str = include_str!("../../../common/graphql/src/graphql/mention-user.gql");

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    pub(crate) fn fetch_public_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, PublicUserLookup> {
        Box::pin(async move {
            let read = async {
                let ctx = self.scoped_context(scope)?;
                let request = query(&ctx, "getPublicUserById", PUBLIC_USER, json!({ "id": id }))?;
                let response = self.send(&scope.origin, request).await?;
                if response_signals_auth(true, &response, self.now_ms) {
                    return Err(RemoteError::SessionExpired);
                }
                check_status(&response, self.now_ms)?;
                let data = decode_graphql_value(&response, self.now_ms)?;
                read_public_user(data.get("publicUserById"), id)
            };
            match read.await {
                Err(RemoteError::SessionExpired) => Err(RemoteError::SessionExpired),
                other => Ok(other.unwrap_or(PublicUserLookup::Unknown)),
            }
        })
    }

    pub(crate) fn fetch_doc_user_management<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(async move {
            const QUERY: &str = "query getDocRolePermissions($workspaceId: String!, $docId: String!) { workspace(id: $workspaceId) { doc(docId: $docId) { permissions { Doc_Users_Manage } } } }";
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "getDocRolePermissions",
                QUERY,
                json!({
                    "workspaceId": input.workspace_id,
                    "docId": input.doc_id,
                }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            data.pointer("/workspace/doc/permissions/Doc_Users_Manage")
                .and_then(Value::as_bool)
                .ok_or_else(|| protocol("Missing document user management permission"))
        })
    }

    pub(crate) fn grant_doc_reader<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            const UPDATE: &str =
                include_str!("../../../common/graphql/src/graphql/update-doc-user-role.gql");
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "updateDocUserRole",
                UPDATE,
                json!({
                    "input": {
                        "workspaceId": input.workspace_id,
                        "docId": input.doc_id,
                        "userId": input.user_id,
                        "role": "Reader",
                    }
                }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            match data.get("updateDocUserRole").and_then(Value::as_bool) {
                Some(true) => Ok(()),
                Some(false) => Err(RemoteError::PermissionRevoked),
                None => Err(protocol("Missing document role update result")),
            }
        })
    }

    pub(crate) fn send_mention<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, MentionOutcome> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "mentionUser",
                MENTION_USER,
                json!({
                    "input": {
                        "workspaceId": input.workspace_id,
                        "userId": input.user_id,
                        "doc": {
                            "id": input.doc_id,
                            "title": input.title,
                            "blockId": input.block_id,
                            "mode": match input.mode {
                                CommentDocMode::Page => "page",
                                CommentDocMode::Edgeless => "edgeless",
                            },
                        },
                    },
                }),
            )?;
            let response = self.send(&scope.origin, request).await?;
            read_mention_outcome(&response, self.now_ms)
        })
    }
}

fn read_public_user(field: Option<&Value>, id: &str) -> RemoteResult<PublicUserLookup> {
    let Some(field) = field else {
        return Ok(PublicUserLookup::Unknown);
    };
    if field.is_null() {
        return Ok(PublicUserLookup::Removed);
    }
    let obj = as_object(field).map_err(|_| protocol("Invalid public user"))?;
    let user_id = req_string(obj, "id").map_err(|_| protocol("Invalid public user"))?;
    let name = opt_string(obj, "name").map_err(|_| protocol("Invalid public user"))?;
    let avatar_url = opt_string(obj, "avatarUrl").map_err(|_| protocol("Invalid public user"))?;
    if user_id != id {
        return Err(protocol("Public user ID does not match the request"));
    }
    Ok(PublicUserLookup::Found(PublicUser {
        id: user_id,
        name,
        avatar_url,
    }))
}

fn read_mention_outcome(response: &RawHttpResponse, now_ms: i64) -> RemoteResult<MentionOutcome> {
    if matches!(response.status, 408 | 429 | 500..=599) {
        check_status(response, now_ms)?;
    }
    if response_signals_auth(true, response, now_ms) {
        return Err(RemoteError::SessionExpired);
    }
    let body: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
    if body
        .pointer("/errors/0/extensions/name")
        .and_then(Value::as_str)
        == Some("MENTION_USER_DOC_ACCESS_DENIED")
    {
        return Ok(MentionOutcome::DocAccessDenied);
    }
    check_status(response, now_ms)?;
    let data = decode_graphql_value(response, now_ms)?;
    let id = data
        .get("mentionUser")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| protocol("Mention response has no notification ID"))?;
    Ok(MentionOutcome::Sent(id.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, body: Value) -> RawHttpResponse {
        RawHttpResponse {
            status,
            headers: Vec::new(),
            body: serde_json::to_vec(&body).unwrap(),
        }
    }

    #[test]
    fn public_user_requires_the_response_field_and_matching_id() -> RemoteResult<()> {
        assert_eq!(read_public_user(None, "user")?, PublicUserLookup::Unknown);
        assert_eq!(
            read_public_user(Some(&Value::Null), "user")?,
            PublicUserLookup::Removed
        );
        assert!(read_public_user(Some(&json!({"id":"other"})), "user").is_err());
        assert_eq!(
            read_public_user(Some(&json!({"id":"user","name":""})), "user")?,
            PublicUserLookup::Found(PublicUser {
                id: "user".into(),
                name: Some(String::new()),
                avatar_url: None,
            }),
        );
        let mixed_response = response(
            200,
            json!({
                "data": { "publicUserById": null },
                "errors": [{"message":"Failed"}],
            }),
        );
        assert!(decode_graphql_value(&mixed_response, 0).is_err());
        Ok(())
    }

    #[cfg(not(target_family = "wasm"))]
    mod transport {
        use std::collections::VecDeque;

        use affine_client::remote::{MemberQuery, WorkspaceMembersPort};
        use affine_store::CanonicalOrigin;

        use super::*;
        use crate::http::{HttpClient, RawHttpRequest};

        struct MockHttp {
            responses: VecDeque<RemoteResult<RawHttpResponse>>,
            requests: Vec<Value>,
        }

        impl RawHttpTransport for MockHttp {
            fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
                self.requests
                    .push(serde_json::from_slice(request.body.as_deref().unwrap()).unwrap());
                let result = self.responses.pop_front().unwrap();
                Box::pin(async move { result })
            }
        }

        fn adapter(
            responses: impl IntoIterator<Item = RemoteResult<RawHttpResponse>>,
        ) -> (CompatV027Adapter<MockHttp>, AccountScope) {
            let origin = CanonicalOrigin::parse("https://team.example.com").unwrap();
            let scope = AccountScope {
                origin: origin.clone(),
                user_id: "actor".into(),
            };
            let mut adapter = CompatV027Adapter::new(
                MockHttp {
                    responses: responses.into_iter().collect(),
                    requests: Vec::new(),
                },
                HttpClient::Web { origin },
                0,
            );
            adapter.bind_cookie(Some(scope.clone()));
            (adapter, scope)
        }

        #[tokio::test]
        async fn public_user_transport_errors_clear_without_removing_identity() {
            let (mut adapter, scope) = adapter([
                Ok(response(
                    200,
                    json!({"data":{"publicUserById":null},"errors":[]}),
                )),
                Ok(response(
                    200,
                    json!({"data":{"publicUserById":null},"errors":[{"message":"Read failed"}]}),
                )),
                Ok(response(200, json!({"data":{}}))),
                Err(RemoteError::TransientNetwork),
                Ok(response(401, json!({}))),
                Ok(response(
                    200,
                    json!({"errors":[{"message":"Sign in","extensions":{"name":"AUTHENTICATION_REQUIRED"}}]}),
                )),
                Ok(response(
                    200,
                    json!({"errors":[{"message":"Missing","extensions":{"name":"USER_NOT_FOUND"}}]}),
                )),
            ]);
            for expected in [
                Ok(PublicUserLookup::Removed),
                Ok(PublicUserLookup::Unknown),
                Ok(PublicUserLookup::Unknown),
                Ok(PublicUserLookup::Unknown),
                Err(RemoteError::SessionExpired),
                Err(RemoteError::SessionExpired),
                Ok(PublicUserLookup::Unknown),
            ] {
                assert_eq!(
                    adapter.public_user_by_id(&scope, "recipient").await,
                    expected
                );
            }
            let request = &adapter.transport.requests[0];
            assert_eq!(request["operationName"], "getPublicUserById");
            assert_eq!(request["variables"]["id"], "recipient");
        }

        #[tokio::test]
        async fn mention_invite_reads_doc_permission_and_upserts_reader() {
            let input = MentionInput {
                workspace_id: "space".into(),
                user_id: "recipient".into(),
                doc_id: "doc".into(),
                title: "Draft".into(),
                block_id: "body".into(),
                mode: CommentDocMode::Page,
            };
            let (mut adapter, scope) = adapter(
                [true, false]
                    .map(|allowed| Ok(response(200, json!({
                        "data": {"workspace": {"doc": {"permissions": {"Doc_Users_Manage": allowed}}}},
                    }))))
                    .into_iter()
                    .chain([
                        Ok(response(200, json!({"data": {"updateDocUserRole": true}}))),
                        Ok(response(200, json!({"data": {"updateDocUserRole": false}}))),
                        Ok(response(401, json!({}))),
                        Ok(response(200, json!({"errors": [{
                            "message": "Denied",
                            "extensions": {"name": "DOC_ACTION_DENIED", "status": 403},
                        }]}))),
                    ]),
            );
            for allowed in [true, false] {
                assert_eq!(
                    adapter.can_manage_doc_users(&scope, &input).await,
                    Ok(allowed)
                );
            }
            for result in [
                Ok(()),
                Err(RemoteError::PermissionRevoked),
                Err(RemoteError::SessionExpired),
                Err(RemoteError::PermissionRevoked),
            ] {
                assert_eq!(adapter.grant_mention_reader(&scope, &input).await, result);
            }
            for request in &adapter.transport.requests[..2] {
                assert_eq!(request["operationName"], "getDocRolePermissions");
                assert_eq!(
                    request["variables"],
                    json!({"workspaceId": "space", "docId": "doc"})
                );
                assert!(
                    request["query"]
                        .as_str()
                        .unwrap()
                        .contains("Doc_Users_Manage")
                );
            }
            for request in &adapter.transport.requests[2..] {
                assert_eq!(request["operationName"], "updateDocUserRole");
                assert_eq!(
                    request["variables"],
                    json!({"input": {
                        "workspaceId": "space", "docId": "doc", "userId": "recipient", "role": "Reader",
                    }})
                );
            }
        }

        #[tokio::test]
        async fn mention_mutation_sends_the_inline_block_in_both_document_modes() {
            let (mut adapter, scope) = adapter(
                (0..2).map(|_| Ok(response(200, json!({"data":{"mentionUser":"notice"}})))),
            );
            for (mode, wire_mode) in [
                (CommentDocMode::Page, "page"),
                (CommentDocMode::Edgeless, "edgeless"),
            ] {
                let input = MentionInput {
                    workspace_id: "space".into(),
                    user_id: "recipient".into(),
                    doc_id: "doc".into(),
                    title: "Draft".into(),
                    block_id: "body".into(),
                    mode,
                };
                assert_eq!(
                    adapter.mention_user(&scope, &input).await,
                    Ok(MentionOutcome::Sent("notice".into()))
                );
                let request = adapter.transport.requests.last().unwrap();
                assert_eq!(request["operationName"], "mentionUser");
                assert_eq!(
                    request["variables"],
                    json!({
                        "input": {
                            "workspaceId":"space",
                            "userId":"recipient",
                            "doc":{"id":"doc","title":"Draft","blockId":"body","mode":wire_mode},
                        },
                    })
                );
            }
        }

        #[tokio::test]
        async fn member_search_probes_one_extra_row_and_keeps_raw_page_length() {
            let member = |id| json!({"id":id,"role":"Collaborator","status":"Pending"});
            let (mut adapter, scope) = adapter([Ok(response(
                200,
                json!({
                    "data":{"workspace":{"memberCount":9,"members":[member(""),member("user"),member("probe")]}}
                }),
            ))]);
            let result = adapter
                .list_members(
                    &scope,
                    "workspace",
                    MemberQuery {
                        skip: 4,
                        take: 2,
                        query: Some("User".into()),
                    },
                )
                .await
                .unwrap();
            assert!(result.has_more);
            assert_eq!(result.members.len(), 2);
            assert_eq!(result.members[0].user_id, None);
            assert_eq!(result.members[1].user_id.as_deref(), Some("user"));
            let request = &adapter.transport.requests[0];
            assert_eq!(
                request["variables"],
                json!({
                    "id":"workspace","skip":4,"take":3,"query":"User",
                })
            );
        }
    }

    #[test]
    fn mention_recipient_denial_does_not_revoke_sender_and_yields_to_transport_errors() {
        let denied = json!({"errors":[{
            "message":"Cannot read",
            "extensions":{"name":"MENTION_USER_DOC_ACCESS_DENIED","status":403},
        }]});
        for status in [200, 403] {
            assert_eq!(
                read_mention_outcome(&response(status, denied.clone()), 0),
                Ok(MentionOutcome::DocAccessDenied)
            );
        }
        for (status, error) in [
            (401, RemoteError::SessionExpired),
            (
                429,
                RemoteError::RateLimited {
                    retry_after_ms: None,
                },
            ),
            (503, RemoteError::TransientNetwork),
        ] {
            assert_eq!(
                read_mention_outcome(&response(status, denied.clone()), 0),
                Err(error)
            );
        }
        assert_eq!(
            read_mention_outcome(&response(200, json!({"data":{"mentionUser":"notice"}})), 0),
            Ok(MentionOutcome::Sent("notice".into()))
        );
        assert!(
            read_mention_outcome(&response(200, json!({"data":{"mentionUser":""}})), 0).is_err()
        );
    }
}
