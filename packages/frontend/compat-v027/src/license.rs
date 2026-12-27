use affine_client::remote::{
    LicenseMutationError, LicenseMutationFuture, LicenseMutationResult, LicensePort,
    WorkspaceLicense, sanitize_license_filename, validate_license_file, validate_license_key,
    validate_workspace_id,
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    api_client::{ApiHttpRequest, GraphqlRequest},
    billing::{WireLicense, decode_license},
    http::{
        CompatV027Adapter, RawHttpResponse, RawHttpTransport, check_status, decode_graphql,
        multipart, protocol, query,
    },
};

const ACTIVATE_LICENSE: &str = "mutation activateLicense($workspaceId: String!, $license: String!) { activateLicense(workspaceId: $workspaceId, license: $license) { expiredAt installedAt quantity recurring validatedAt variant } }";
const INSTALL_LICENSE: &str = "mutation installLicense($workspaceId: String!, $license: Upload!) { installLicense(workspaceId: $workspaceId, license: $license) { expiredAt installedAt quantity recurring validatedAt variant } }";
const DEACTIVATE_LICENSE: &str = "mutation deactivateLicense($workspaceId: String!) { deactivateLicense(workspaceId: $workspaceId) }";

fn map_license_error_code(code: &str) -> Option<LicenseMutationError> {
    if code.eq_ignore_ascii_case("workspace_license_already_exists") {
        Some(LicenseMutationError::AlreadyExists)
    } else if code.eq_ignore_ascii_case("license_expired") {
        Some(LicenseMutationError::Expired)
    } else if code.eq_ignore_ascii_case("invalid_license_to_activate") {
        Some(LicenseMutationError::InvalidLicense)
    } else if code.eq_ignore_ascii_case("license_not_found") {
        Some(LicenseMutationError::NotFound)
    } else {
        None
    }
}

fn extract_license_error(response: &RawHttpResponse) -> Option<LicenseMutationError> {
    let envelope: Value = serde_json::from_slice(&response.body).ok()?;
    let graphql_candidates = [
        envelope.pointer("/errors/0/extensions/name"),
        envelope.pointer("/errors/0/extensions/code"),
    ];
    for candidate in graphql_candidates.into_iter().flatten() {
        if let Some(code) = candidate.as_str()
            && let Some(err) = map_license_error_code(code)
        {
            return Some(err);
        }
    }
    if !(200..300).contains(&response.status) {
        for key in ["name", "code"] {
            if let Some(code) = envelope.get(key).and_then(Value::as_str)
                && let Some(err) = map_license_error_code(code)
            {
                return Some(err);
            }
        }
    }
    None
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    async fn license_graphql<D: DeserializeOwned>(
        &mut self,
        origin: &CanonicalOrigin,
        request: ApiHttpRequest,
    ) -> LicenseMutationResult<D> {
        let response = self.send(origin, request).await?;
        if let Some(err) = extract_license_error(&response) {
            return Err(err);
        }
        check_status(&response, self.now_ms)?;
        Ok(decode_graphql(&response, self.now_ms)?)
    }
}

impl<T: RawHttpTransport> LicensePort for CompatV027Adapter<T> {
    fn activate_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        license_key: &'a str,
    ) -> LicenseMutationFuture<'a, WorkspaceLicense> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                activate_license: WireLicense,
            }
            let workspace_id = validate_workspace_id(workspace_id)?;
            let license_key = validate_license_key(license_key)?;
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "activateLicense",
                ACTIVATE_LICENSE,
                json!({ "workspaceId": workspace_id, "license": license_key }),
            )?;
            let data: Data = self.license_graphql(&scope.origin, request).await?;
            Ok(decode_license(data.activate_license)?)
        })
    }

    fn install_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        filename: &'a str,
        license_bytes: &'a [u8],
    ) -> LicenseMutationFuture<'a, WorkspaceLicense> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                install_license: WireLicense,
            }
            let workspace_id = validate_workspace_id(workspace_id)?;
            validate_license_file(license_bytes)?;
            let filename = sanitize_license_filename(filename);
            let ctx = self.scoped_context(scope)?;
            let request = multipart(
                &ctx,
                GraphqlRequest {
                    operation_name: "installLicense".into(),
                    query: INSTALL_LICENSE.into(),
                    variables: json!({ "workspaceId": workspace_id, "license": null }),
                },
                "license",
                &filename,
                "application/octet-stream",
                license_bytes,
            )?;
            let data: Data = self.license_graphql(&scope.origin, request).await?;
            Ok(decode_license(data.install_license)?)
        })
    }

    fn deactivate_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> LicenseMutationFuture<'a, ()> {
        Box::pin(async move {
            let workspace_id = validate_workspace_id(workspace_id)?;
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "deactivateLicense",
                DEACTIVATE_LICENSE,
                json!({ "workspaceId": workspace_id }),
            )?;
            let data: Value = self.license_graphql(&scope.origin, request).await?;
            if data["deactivateLicense"].as_bool() != Some(true) {
                return Err(LicenseMutationError::Remote(protocol(
                    "License deactivation has no receipt",
                )));
            }
            Ok(())
        })
    }
}
