//! Shared non-generic `serde_json::Value` decoders for wire responses.
//!
//! Decoding JSON once into `serde_json::Value` and reading fields through these concrete helpers
//! avoids monomorphizing `serde::Deserialize` state machines per response DTO in Wasm builds
//! while preserving strict required-field and type-validation error semantics.

use std::fmt;

use affine_client::remote::RemoteResult;
use affine_store::SpaceType;
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

use crate::{
    api_client::{GraphqlError, GraphqlResponse},
    error::StoreError,
    http::{decode_json_value, protocol},
};

/// Single concrete `serde::Deserialize` wrapper around `serde_json::Value` that rejects
/// duplicate object keys anywhere in the JSON tree without per-DTO monomorphization.
struct StrictJsonValue(Value);

struct StrictJsonVisitor;

impl<'de> Visitor<'de> for StrictJsonVisitor {
    type Value = StrictJsonValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any valid JSON value without duplicate object keys")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(StrictJsonValue(Value::Bool(v)))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(StrictJsonValue(Value::Number(v.into())))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(StrictJsonValue(Value::Number(v.into())))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(StrictJsonValue(
            Number::from_f64(v).map_or(Value::Null, Value::Number),
        ))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(StrictJsonValue(Value::String(v.to_owned())))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(StrictJsonValue(Value::String(v)))
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(StrictJsonValue(Value::Null))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(StrictJsonValue(Value::Null))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::new();
        while let Some(elem) = seq.next_element::<StrictJsonValue>()? {
            out.push(elem.0);
        }
        Ok(StrictJsonValue(Value::Array(out)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut out = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if out.contains_key(&key) {
                return Err(de::Error::custom(format!("duplicate field `{key}`")));
            }
            let val = map.next_value::<StrictJsonValue>()?;
            out.insert(key, val.0);
        }
        Ok(StrictJsonValue(Value::Object(out)))
    }
}

impl<'de> Deserialize<'de> for StrictJsonValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(StrictJsonVisitor)
    }
}

pub(crate) fn parse_strict_json_slice(body: &[u8]) -> Result<Value, serde_json::Error> {
    serde_json::from_slice::<StrictJsonValue>(body).map(|v| v.0)
}

pub(crate) fn parse_strict_json_str(body: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str::<StrictJsonValue>(body).map(|v| v.0)
}

pub(crate) fn json_decode_err(err: impl fmt::Display) -> StoreError {
    StoreError::Json(<serde_json::Error as de::Error>::custom(err))
}

fn invalid(msg: &str) -> affine_client::remote::RemoteError {
    protocol(msg)
}

pub(crate) fn as_object(value: &Value) -> RemoteResult<&Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| invalid("Expected JSON object"))
}

pub(crate) fn req_field<'a>(obj: &'a Map<String, Value>, key: &str) -> RemoteResult<&'a Value> {
    obj.get(key)
        .ok_or_else(|| invalid("Missing required JSON field"))
}

pub(crate) fn req_object<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
) -> RemoteResult<&'a Map<String, Value>> {
    req_field(obj, key)?
        .as_object()
        .ok_or_else(|| invalid("Expected JSON object field"))
}

pub(crate) fn opt_object<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
) -> RemoteResult<Option<&'a Map<String, Value>>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map)),
        Some(_) => Err(invalid("Expected JSON object field")),
    }
}

pub(crate) fn val_str(value: &Value) -> RemoteResult<&str> {
    value
        .as_str()
        .ok_or_else(|| invalid("Expected JSON string"))
}

pub(crate) fn val_string(value: &Value) -> RemoteResult<String> {
    val_str(value).map(str::to_owned)
}

pub(crate) fn val_array(value: &Value) -> RemoteResult<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid("Expected JSON array"))
}

pub(crate) fn req_str<'a>(obj: &'a Map<String, Value>, key: &str) -> RemoteResult<&'a str> {
    req_field(obj, key)?
        .as_str()
        .ok_or_else(|| invalid("Expected JSON string field"))
}

pub(crate) fn req_string(obj: &Map<String, Value>, key: &str) -> RemoteResult<String> {
    req_str(obj, key).map(str::to_owned)
}

pub(crate) fn opt_str<'a>(obj: &'a Map<String, Value>, key: &str) -> RemoteResult<Option<&'a str>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(invalid("Expected JSON string field")),
    }
}

pub(crate) fn opt_string(obj: &Map<String, Value>, key: &str) -> RemoteResult<Option<String>> {
    opt_str(obj, key).map(|opt| opt.map(str::to_owned))
}

pub(crate) fn req_bool(obj: &Map<String, Value>, key: &str) -> RemoteResult<bool> {
    req_field(obj, key)?
        .as_bool()
        .ok_or_else(|| invalid("Expected JSON boolean field"))
}

pub(crate) fn opt_bool(obj: &Map<String, Value>, key: &str) -> RemoteResult<Option<bool>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(invalid("Expected JSON boolean field")),
    }
}

pub(crate) fn default_bool(obj: &Map<String, Value>, key: &str) -> RemoteResult<bool> {
    match obj.get(key) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(invalid("Expected JSON boolean field")),
    }
}

pub(crate) fn req_i64(obj: &Map<String, Value>, key: &str) -> RemoteResult<i64> {
    req_field(obj, key)?
        .as_i64()
        .ok_or_else(|| invalid("Expected JSON integer field"))
}

pub(crate) fn opt_i64(obj: &Map<String, Value>, key: &str) -> RemoteResult<Option<i64>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .map(Some)
            .ok_or_else(|| invalid("Expected JSON integer field")),
    }
}

pub(crate) fn req_u64(obj: &Map<String, Value>, key: &str) -> RemoteResult<u64> {
    req_field(obj, key)?
        .as_u64()
        .ok_or_else(|| invalid("Expected JSON unsigned integer field"))
}

pub(crate) fn opt_u64(obj: &Map<String, Value>, key: &str) -> RemoteResult<Option<u64>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| invalid("Expected JSON unsigned integer field")),
    }
}

pub(crate) fn req_u32(obj: &Map<String, Value>, key: &str) -> RemoteResult<u32> {
    u32::try_from(req_u64(obj, key)?).map_err(|_| invalid("JSON integer out of u32 range"))
}

pub(crate) fn default_u32(obj: &Map<String, Value>, key: &str) -> RemoteResult<u32> {
    match obj.get(key) {
        None => Ok(0),
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| invalid("Expected JSON u32 field")),
    }
}

pub(crate) fn opt_u16(obj: &Map<String, Value>, key: &str) -> RemoteResult<Option<u16>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| invalid("Expected JSON u16 field")),
    }
}

pub(crate) fn req_u8(obj: &Map<String, Value>, key: &str) -> RemoteResult<u8> {
    u8::try_from(req_u64(obj, key)?).map_err(|_| invalid("JSON integer out of u8 range"))
}

pub(crate) fn opt_usize(obj: &Map<String, Value>, key: &str) -> RemoteResult<Option<usize>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| invalid("Expected JSON usize field")),
    }
}

pub(crate) fn req_f64(obj: &Map<String, Value>, key: &str) -> RemoteResult<f64> {
    req_field(obj, key)?
        .as_f64()
        .ok_or_else(|| invalid("Expected JSON number field"))
}

pub(crate) fn req_array<'a>(obj: &'a Map<String, Value>, key: &str) -> RemoteResult<&'a [Value]> {
    req_field(obj, key)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid("Expected JSON array field"))
}

pub(crate) fn req_string_vec(obj: &Map<String, Value>, key: &str) -> RemoteResult<Vec<String>> {
    req_array(obj, key)?.iter().map(val_string).collect()
}

pub(crate) fn opt_string_vec(
    obj: &Map<String, Value>,
    key: &str,
) -> RemoteResult<Option<Vec<String>>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(val_string)
            .collect::<RemoteResult<_>>()
            .map(Some),
        Some(_) => Err(invalid("Expected JSON string array field")),
    }
}

pub(crate) fn default_string_vec(obj: &Map<String, Value>, key: &str) -> RemoteResult<Vec<String>> {
    match obj.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items.iter().map(val_string).collect(),
        Some(_) => Err(invalid("Expected JSON string array field")),
    }
}

pub(crate) fn opt_value(obj: &Map<String, Value>, key: &str) -> Option<Value> {
    obj.get(key).filter(|v| !v.is_null()).cloned()
}

pub(crate) fn default_value(obj: &Map<String, Value>, key: &str) -> Value {
    obj.get(key).cloned().unwrap_or(Value::Null)
}

pub(crate) fn req_space_type(obj: &Map<String, Value>, key: &str) -> RemoteResult<SpaceType> {
    match req_str(obj, key)? {
        "workspace" => Ok(SpaceType::Workspace),
        "userspace" => Ok(SpaceType::Userspace),
        _ => Err(invalid("Invalid spaceType")),
    }
}

pub(crate) fn decode_graphql_envelope(body: &[u8]) -> RemoteResult<GraphqlResponse<Value>> {
    let value = decode_json_value(body)?;
    let Value::Object(mut obj) = value else {
        return Err(invalid("Expected JSON object"));
    };
    let data = obj.remove("data").filter(|v| !v.is_null());
    let errors = match obj.remove("errors") {
        None => Vec::new(),
        Some(Value::Array(items)) => items
            .into_iter()
            .map(|item| {
                let Value::Object(mut err_obj) = item else {
                    return Err(invalid("Expected JSON object"));
                };
                let message = req_string(&err_obj, "message")?;
                let path = match err_obj.remove("path") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(p)) => Some(p),
                    Some(_) => return Err(protocol("Invalid JSON response")),
                };
                let extensions = err_obj.remove("extensions").filter(|v| !v.is_null());
                Ok(GraphqlError {
                    message,
                    path,
                    extensions,
                })
            })
            .collect::<RemoteResult<Vec<_>>>()?,
        Some(_) => return Err(protocol("Invalid JSON response")),
    };
    Ok(GraphqlResponse { data, errors })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn helpers_enforce_required_optional_and_default_semantics() {
        let val = json!({
            "s": "hello",
            "null_s": null,
            "b": true,
            "i": -42,
            "u": 7,
            "f": 0.5,
            "arr": ["a", "b"],
            "obj": { "k": 1 }
        });
        let obj = as_object(&val).unwrap();
        assert_eq!(req_str(obj, "s").unwrap(), "hello");
        assert!(req_str(obj, "missing").is_err());
        assert!(req_str(obj, "null_s").is_err());
        assert!(req_str(obj, "u").is_err());

        assert_eq!(opt_string(obj, "s").unwrap().as_deref(), Some("hello"));
        assert_eq!(opt_string(obj, "null_s").unwrap(), None);
        assert_eq!(opt_string(obj, "missing").unwrap(), None);
        assert!(opt_string(obj, "u").is_err());

        assert!(req_bool(obj, "b").unwrap());
        assert!(!default_bool(obj, "missing").unwrap());
        assert!(default_bool(obj, "null_s").is_err());

        assert_eq!(req_i64(obj, "i").unwrap(), -42);
        assert_eq!(req_u64(obj, "u").unwrap(), 7);
        assert_eq!(req_u32(obj, "u").unwrap(), 7);
        assert_eq!(default_u32(obj, "missing").unwrap(), 0);
        assert!(req_u64(obj, "i").is_err());
        assert!((req_f64(obj, "f").unwrap() - 0.5).abs() < f64::EPSILON);

        assert_eq!(req_string_vec(obj, "arr").unwrap(), vec!["a", "b"]);
        assert_eq!(
            default_string_vec(obj, "missing").unwrap(),
            Vec::<String>::new()
        );
        assert!(default_string_vec(obj, "null_s").is_err());
        assert!(req_object(obj, "obj").is_ok());
        assert!(opt_object(obj, "null_s").unwrap().is_none());
        assert!(opt_object(obj, "u").is_err());
    }

    #[test]
    fn strict_json_rejects_duplicate_object_keys_from_raw_bytes() {
        let dup_graphql = br#"{"data":{"a":true},"errors":[{"message":"e"}],"errors":[]}"#;
        assert!(parse_strict_json_slice(dup_graphql).is_err());
        assert!(decode_graphql_envelope(dup_graphql).is_err());

        let dup_nested = br#"{"user":{"id":"a","id":"b"}}"#;
        assert!(parse_strict_json_slice(dup_nested).is_err());
        assert!(crate::api_client::decode_auth_session_response(dup_nested).is_err());

        let dup_manifest = br#"{"version":1,"version":1,"entries":[]}"#;
        let ids = affine_store::IdConverter::new("ws-1");
        assert!(crate::blob_api::decode_blob_manifest_v1(dup_manifest, &ids).is_err());

        let dup_eio =
            r#"0{"sid":"s1","sid":"s2","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#;
        assert!(crate::sync::EngineIoPacket::decode_text(dup_eio).is_err());
    }

    #[test]
    fn public_decoders_preserve_store_error_json_on_schema_mismatch() {
        let err = crate::api_client::decode_auth_session_response(br#"{"user":{}}"#).unwrap_err();
        assert!(matches!(err, StoreError::Json(_)));

        let err = crate::api_client::decode_auth_token_pair_response(br#"{"accessToken":1}"#)
            .unwrap_err();
        assert!(matches!(err, StoreError::Json(_)));

        let ids = affine_store::IdConverter::new("ws-1");
        let err =
            crate::blob_api::decode_blob_manifest_v1(br#"{"version":"1","entries":[]}"#, &ids)
                .unwrap_err();
        assert!(matches!(err, StoreError::Json(_)));

        let err = crate::blob_api::decode_readable_blob_manifest_v1(
            br#"{"version":1,"entries":"bad"}"#,
            &ids,
        )
        .unwrap_err();
        assert!(matches!(err, StoreError::Json(_)));

        let err = crate::sync::EngineIoPacket::decode_text(r#"0{"sid":123}"#).unwrap_err();
        assert!(matches!(err, StoreError::Json(_)));
    }

    struct OnceHttp(Option<Vec<u8>>);

    impl crate::http::RawHttpTransport for OnceHttp {
        fn send(
            &mut self,
            _request: crate::http::RawHttpRequest,
        ) -> affine_client::remote::RemoteFuture<'_, crate::http::RawHttpResponse> {
            let body = self.0.take().expect("one response");
            Box::pin(async move {
                Ok(crate::http::RawHttpResponse {
                    status: 200,
                    headers: vec![("content-type".into(), "application/json".into())],
                    body,
                })
            })
        }
    }

    fn make_adapter(
        body: &[u8],
    ) -> (
        crate::http::CompatV027Adapter<OnceHttp>,
        affine_store::AccountScope,
    ) {
        let origin = affine_store::CanonicalOrigin::parse("https://example.invalid").unwrap();
        let scope = affine_store::AccountScope {
            origin: origin.clone(),
            user_id: "x".into(),
        };
        let mut adapter = crate::http::CompatV027Adapter::new(
            OnceHttp(Some(body.to_vec())),
            crate::http::HttpClient::Web { origin },
            1_000,
        );
        adapter.bind_cookie(Some(scope.clone()));
        (adapter, scope)
    }

    #[tokio::test]
    async fn current_user_validates_dto_fields_before_session_expiry_mismatch() {
        use affine_client::remote::{AccountPort, CatalogPort, RemoteError};

        // Malformed email type on mismatched user -> Protocol (not SessionExpired).
        let (mut a1, scope) = make_adapter(br#"{"data":{"currentUser":{"id":"y","email":1}}}"#);
        assert!(matches!(
            a1.account_profile(&scope).await,
            Err(RemoteError::Protocol(_))
        ));

        // Valid DTO fields on mismatched user -> SessionExpired.
        let (mut a2, scope) =
            make_adapter(br#"{"data":{"currentUser":{"id":"y","email":"y@example.com"}}}"#);
        assert_eq!(
            a2.account_profile(&scope).await,
            Err(RemoteError::SessionExpired)
        );

        // Non-object currentUser -> Protocol on both CatalogPort and AccountPort.
        let (mut a3, scope) = make_adapter(br#"{"data":{"currentUser":123}}"#);
        assert!(matches!(
            a3.account_profile(&scope).await,
            Err(RemoteError::Protocol(_))
        ));
        let (mut a4, scope) = make_adapter(br#"{"data":{"currentUser":123}}"#);
        assert!(matches!(
            a4.account_security(&scope).await,
            Err(RemoteError::Protocol(_))
        ));
        let (mut a5, scope) = make_adapter(
            br#"{"data":{"currentUser":{"id":"y","email":1,"emailVerified":true,"hasPassword":false}}}"#,
        );
        assert!(matches!(
            a5.account_security(&scope).await,
            Err(RemoteError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn paginated_decoders_validate_extra_probe_row() {
        use affine_client::remote::{
            DocHistoryPort, MemberQuery, RemoteError, WorkspaceMembersPort,
        };

        for bad_second in [
            "null",
            "{}",
            r#"{"id":"u2","role":"Bogus","status":"Accepted"}"#,
        ] {
            let members_body = format!(
                r#"{{"data":{{"workspace":{{"memberCount":2,"members":[{{"id":"u1","role":"Owner","status":"Accepted"}},{bad_second}]}}}}}}"#
            );
            let (mut a, scope) = make_adapter(members_body.as_bytes());
            let err = a
                .list_members(
                    &scope,
                    "ws-1",
                    MemberQuery {
                        skip: 0,
                        take: 1,
                        query: None,
                    },
                )
                .await
                .unwrap_err();
            assert!(
                matches!(err, RemoteError::Protocol(_)),
                "members take=1 must reject bad 2nd item {bad_second}: {err:?}"
            );
        }

        for bad_second in ["null", "{}"] {
            let history_body = format!(
                r#"{{"data":{{"workspace":{{"histories":[{{"timestamp":"2026-01-01T00:00:00.000Z","editor":null}},{bad_second}]}}}}}}"#
            );
            let (mut ah, scope) = make_adapter(history_body.as_bytes());
            let err = ah
                .list_doc_histories(&scope, "ws-1", "doc-1", None, 1)
                .await
                .unwrap_err();
            assert!(
                matches!(err, RemoteError::Protocol(_)),
                "histories take=1 must reject bad 2nd item {bad_second}: {err:?}"
            );
        }
    }
}
