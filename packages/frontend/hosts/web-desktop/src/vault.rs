//! Store cookie session metadata in the browser vault, and the sign-out marks of the accounts in
//! `localStorage`.

use affine_client::{
    auth::{
        AccountCredentials, CredentialVault, PendingRefreshRecord, StoredCredential, VaultError,
        VaultFuture, VaultResult,
    },
    remote::SessionInfo,
};
use affine_desktop::cloud::{AccountScope, CanonicalOrigin};
use js_sys::{Array, Object, Promise, Reflect};
use wasm_bindgen::{JsCast as _, prelude::*};
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen]
extern "C" {
    pub(crate) type WebVault;

    #[wasm_bindgen(method, catch)]
    fn accounts(this: &WebVault) -> Result<Promise, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn load(this: &WebVault, scope: &Object) -> Result<Promise, JsValue>;
    #[wasm_bindgen(method, catch, js_name = compareAndSwap)]
    fn compare_and_swap(
        this: &WebVault,
        generation: JsValue,
        record: &Object,
        revision: JsValue,
    ) -> Result<Promise, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn remove(
        this: &WebVault,
        scope: &Object,
        generation: f64,
        revision: JsValue,
    ) -> Result<Promise, JsValue>;
    #[wasm_bindgen(method)]
    fn revision(this: &WebVault, record: &JsValue) -> JsValue;
}

pub(crate) struct CookieVault {
    pub vault: WebVault,
    pub origin: CanonicalOrigin,
    pub revision: Option<(AccountScope, u64, JsValue)>,
    /// The sign-out marks that `localStorage` refused to store (a private window, a full
    /// quota). They hold for this page only.
    pub signed_out: std::collections::BTreeSet<AccountScope>,
}

fn malformed() -> VaultError {
    VaultError::Storage("Invalid browser credential record".into())
}

fn property(object: &JsValue, key: &str) -> JsValue {
    Reflect::get(object, &key.into()).unwrap_or(JsValue::UNDEFINED)
}

fn object(fields: &[(&str, JsValue)]) -> VaultResult<Object> {
    let object = Object::new();
    for (key, value) in fields {
        Reflect::set(&object, &(*key).into(), value).map_err(|_| malformed())?;
    }
    Ok(object)
}

fn number(value: &JsValue) -> Option<u64> {
    let value = value.as_f64()?;
    ((0.0..=9_007_199_254_740_991.0).contains(&value) && value.fract() == 0.0)
        .then_some(value as u64)
}

fn scope_to_js(scope: &AccountScope) -> VaultResult<Object> {
    object(&[
        ("origin", scope.origin.as_str().into()),
        ("userId", scope.user_id.as_str().into()),
    ])
}

fn scope_from_js(value: &JsValue) -> VaultResult<AccountScope> {
    Ok(AccountScope {
        origin: CanonicalOrigin::parse(&string(value, "origin")?).map_err(|_| malformed())?,
        user_id: string(value, "userId")?,
    })
}

fn string(value: &JsValue, key: &str) -> VaultResult<String> {
    property(value, key).as_string().ok_or_else(malformed)
}

fn generation(value: &JsValue, key: &str) -> VaultResult<u64> {
    number(&property(value, key)).ok_or_else(malformed)
}

fn unpack(value: &JsValue, scope: &AccountScope) -> VaultResult<AccountCredentials> {
    if &scope_from_js(&property(value, "scope"))? != scope
        || string(&property(value, "credential"), "kind")? != "cookie"
    {
        return Err(malformed());
    }
    let pending = property(value, "pendingRefresh");
    let session = property(value, "session");
    Ok(AccountCredentials {
        scope: scope.clone(),
        generation: generation(value, "generation")?,
        session_epoch: generation(value, "sessionEpoch")?,
        session: SessionInfo {
            id: string(&session, "id")?,
            device_name: property(&session, "deviceName").as_string(),
            platform: None,
            app_version: None,
            last_seen_at_ms: None,
            expires_at_ms: number(&property(&session, "expiresAtMs")).map(|ms| ms as i64),
            current: true,
        },
        credential: StoredCredential::Cookie,
        pending_refresh: if pending.is_null() || pending.is_undefined() {
            None
        } else {
            Some(PendingRefreshRecord {
                expected_generation: generation(&pending, "expectedGeneration")?,
                session_epoch: generation(&pending, "sessionEpoch")?,
                refresh_attempt_id: string(&pending, "refreshAttemptId")?,
            })
        },
        session_expired: property(value, "sessionExpired").as_bool().unwrap_or(false),
    })
}

fn pack(record: &AccountCredentials) -> VaultResult<Object> {
    if record.credential != StoredCredential::Cookie {
        return Err(malformed());
    }
    let pending = match &record.pending_refresh {
        Some(pending) => object(&[
            (
                "expectedGeneration",
                (pending.expected_generation as f64).into(),
            ),
            ("sessionEpoch", (pending.session_epoch as f64).into()),
            (
                "refreshAttemptId",
                pending.refresh_attempt_id.as_str().into(),
            ),
        ])?
        .into(),
        None => JsValue::NULL,
    };
    let session = object(&[
        ("id", record.session.id.as_str().into()),
        (
            "deviceName",
            record
                .session
                .device_name
                .as_deref()
                .map_or(JsValue::NULL, JsValue::from_str),
        ),
        (
            "expiresAtMs",
            record
                .session
                .expires_at_ms
                .map_or(JsValue::NULL, |ms| (ms as f64).into()),
        ),
    ])?;
    object(&[
        ("scope", scope_to_js(&record.scope)?.into()),
        ("generation", (record.generation as f64).into()),
        ("sessionEpoch", (record.session_epoch as f64).into()),
        ("session", session.into()),
        ("credential", object(&[("kind", "cookie".into())])?.into()),
        ("pendingRefresh", pending),
        ("sessionExpired", record.session_expired.into()),
    ])
}

async fn wait(promise: Result<Promise, JsValue>) -> VaultResult<JsValue> {
    let unavailable = |_| VaultError::TemporarilyUnavailable;
    JsFuture::from(promise.map_err(unavailable)?)
        .await
        .map_err(|error| {
            if property(&error, "name").as_string().as_deref() == Some("GenerationConflict") {
                VaultError::GenerationConflict {
                    current: number(&property(&error, "current")),
                }
            } else {
                unavailable(error)
            }
        })
}

/// Call `method` of the page `localStorage` with `args`.
fn local_storage(method: &str, args: &[JsValue]) -> VaultResult<JsValue> {
    let unavailable = |_| VaultError::TemporarilyUnavailable;
    let storage = Reflect::get(&js_sys::global(), &"localStorage".into()).map_err(unavailable)?;
    let function: js_sys::Function = Reflect::get(&storage, &method.into())
        .map_err(unavailable)?
        .dyn_into()
        .map_err(unavailable)?;
    function
        .apply(&storage, &args.iter().collect::<Array>())
        .map_err(unavailable)
}

/// The `localStorage` key of the sign-out mark of `scope`. All tabs of the origin share it.
fn signed_out_key(scope: &AccountScope) -> JsValue {
    format!("affine:signed-out:{}:{}", scope.origin, scope.user_id).into()
}

impl CookieVault {
    fn revision_for(&self, scope: &AccountScope, generation: Option<u64>) -> JsValue {
        self.revision
            .as_ref()
            .filter(|(saved, saved_generation, _)| {
                scope == saved && generation == Some(*saved_generation)
            })
            .map_or(JsValue::UNDEFINED, |(_, _, revision)| revision.clone())
    }
}

impl CredentialVault for CookieVault {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        Box::pin(async move {
            let accounts: Array = wait(self.vault.accounts())
                .await?
                .dyn_into()
                .map_err(|_| malformed())?;
            accounts
                .iter()
                .map(|value| scope_from_js(&value))
                .filter(|result| {
                    result
                        .as_ref()
                        .map_or(true, |scope| scope.origin == self.origin)
                })
                .collect()
        })
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        Box::pin(async move {
            let value = wait(self.vault.load(&scope_to_js(scope)?)).await?;
            if value.is_null() {
                return Err(VaultError::NotFound);
            }
            let record = unpack(&value, scope)?;
            self.revision = Some((
                scope.clone(),
                record.generation,
                self.vault.revision(&value),
            ));
            Ok(record)
        })
    }

    fn compare_and_swap(
        &mut self,
        expected: Option<u64>,
        record: AccountCredentials,
    ) -> VaultFuture<'_, ()> {
        Box::pin(async move {
            let revision = self.revision_for(&record.scope, expected);
            let generation = expected.map_or(JsValue::NULL, |v| (v as f64).into());
            wait(
                self.vault
                    .compare_and_swap(generation, &pack(&record)?, revision),
            )
            .await?;
            self.revision = None;
            Ok(())
        })
    }

    fn remove<'a>(&'a mut self, scope: &'a AccountScope, expected: u64) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            let revision = self.revision_for(scope, Some(expected));
            wait(
                self.vault
                    .remove(&scope_to_js(scope)?, expected as f64, revision),
            )
            .await?;
            self.revision = None;
            Ok(())
        })
    }

    fn signed_out<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, bool> {
        let unsaved = self.signed_out.contains(scope);
        let marked = local_storage("getItem", &[signed_out_key(scope)])
            .map_or(unsaved, |value| unsaved || !value.is_null());
        Box::pin(async move { Ok(marked) })
    }

    fn set_signed_out<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        signed_out: bool,
    ) -> VaultFuture<'a, ()> {
        let key = signed_out_key(scope);
        let saved = if signed_out {
            local_storage("setItem", &[key, "1".into()]).is_ok()
        } else {
            let _ = local_storage("removeItem", &[key]);
            false
        };
        if signed_out && !saved {
            self.signed_out.insert(scope.clone());
        } else {
            self.signed_out.remove(scope);
        }
        Box::pin(async { Ok(()) })
    }
}
