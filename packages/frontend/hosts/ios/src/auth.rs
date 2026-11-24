//! `0.27.5` identifiers that the iOS host keeps for upgrade and rollback.
//!
//! `AuthCoordinator` in `affine-client` owns every sign-in and refresh, and `crate::cloud`
//! stores the credentials. The host only reads the `0.27.5` Keychain items once
//! (`crate::cloud` imports them) and keeps the installation ID of the device.

use uuid::Uuid;

/// Keychain `kSecAttrService` of `0.27.5` `AuthPlugin.swift`. Its items hold JSON with a 2001
/// reference epoch `f64` `accessExpiresAt`, one item for each legacy endpoint key.
pub const KEYCHAIN_TOKEN_SERVICE: &str = "app.affine.pro.auth-token";

/// `UserDefaults.standard` key of the persistent device installation ID.
pub const INSTALLATION_ID_DEFAULTS_KEY: &str = "app.affine.pro.auth-installation-id";

/// Reuse an existing persisted `app.affine.pro.auth-installation-id` value without
/// modifying it; generate a new lowercase UUID v4 only on a genuine fresh install.
///
/// Returns `(installation_id, created_new)`.
pub fn resolve_installation_id(existing: Option<&str>) -> (String, bool) {
    if let Some(value) = existing
        && !value.trim().is_empty()
    {
        return (value.to_string(), false);
    }
    (Uuid::new_v4().as_hyphenated().to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installation_id_reuses_legacy_value_and_generates_lowercase_uuid_only_on_fresh_install() {
        let (reused, created) =
            resolve_installation_id(Some("A1B2C3D4-E5F6-4789-ABCD-EF0123456789"));
        assert!(!created);
        assert_eq!(reused, "A1B2C3D4-E5F6-4789-ABCD-EF0123456789");
        for existing in [None, Some("   ")] {
            let (fresh, created) = resolve_installation_id(existing);
            assert!(created);
            assert_eq!(fresh, fresh.to_ascii_lowercase());
            assert!(Uuid::parse_str(&fresh).is_ok());
        }
    }
}
