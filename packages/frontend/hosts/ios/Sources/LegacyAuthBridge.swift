import Foundation

/// `0.27.5` identifiers that the native host keeps for upgrade and rollback.
///
/// Rust `AuthCoordinator` owns every sign-in and refresh, and `CloudHostBridge` stores the
/// credentials in Keychain service `app.affine.pro.credential-vault`. The cloud runtime reads
/// the `0.27.5` Keychain service `app.affine.pro.auth-token` (2001 reference epoch `f64`
/// timestamps) once to import its sessions, and never writes it.
enum LegacyAuthBridge {
  static let keychainService = "app.affine.pro.auth-token"
  static let installationIdDefaultsKey = "app.affine.pro.auth-installation-id"

  /// Reuse the existing `app.affine.pro.auth-installation-id` value without mutation,
  /// generating and persisting a new lowercase UUID only on a genuine fresh install.
  static func installationId(userDefaults: UserDefaults = .standard) -> String {
    let existing = userDefaults.string(forKey: installationIdDefaultsKey)
    var created = false
    let resolvedPtr: UnsafeMutablePointer<CChar>? =
      existing.map { current in
        current.withCString { affine_ios_auth_resolve_installation_id($0, &created) }
      } ?? affine_ios_auth_resolve_installation_id(nil, &created)
    guard let resolvedPtr else {
      let fallback = UUID().uuidString.lowercased()
      userDefaults.set(fallback, forKey: installationIdDefaultsKey)
      return fallback
    }
    defer { affine_ios_string_free(resolvedPtr) }
    let resolved = String(cString: resolvedPtr)
    if created {
      userDefaults.set(resolved, forKey: installationIdDefaultsKey)
    }
    return resolved
  }
}
