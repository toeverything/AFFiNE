import Foundation

/// Authoritative verified StoreKit 2 entitlement snapshot persisted atomically on disk.
struct PaywallEntitlementSnapshot: Codable, Equatable, Sendable {
  let transactionId: String
  let productId: String
  let jwsRepresentation: String
  let expirationDate: Date?
  let revocationDate: Date?
}

/// Zero-CocoaPods StoreKit 2 paywall narrow bridge (`AffinePaywall`).
///
/// Architectural safety contract:
/// - Never starts a `Transaction.updates` listener on the app launch path, never invokes
///   `product.purchase()`, and never calls `transaction.finish()`.
/// - Filters all entitlement snapshots through the 3-product `0.27.5` allowlist + compact
///   3-segment JWS check before persisting to disk or selecting the primary Rust entitlement.
/// - Reconciles persisted snapshots atomically between disk and Rust state, rolling back both
///   if persistence or FFI synchronization fails.
@MainActor
final class AffinePaywallBridge {
  /// Exact `0.27.5` App Store Connect product identifiers (`PricingConfiguration.swift`).
  nonisolated static let defaultProductIds: [String] = [
    "app.affine.pro.Monthly",
    "app.affine.pro.Annual",
    "app.affine.pro.ai.Annual",
  ]

  private var hostHandle: OpaquePointer?
  private let entitlementFileUrl: URL
  private(set) var activeEntitlements: [String: PaywallEntitlementSnapshot] = [:]

  private static func makeEncoder() -> JSONEncoder {
    let encoder = JSONEncoder()
    encoder.dateEncodingStrategy = .iso8601
    return encoder
  }

  private static func makeDecoder() -> JSONDecoder {
    let decoder = JSONDecoder()
    decoder.dateDecodingStrategy = .iso8601
    return decoder
  }

  /// Validates that `productId` is in the `0.27.5` 3-product allowlist.
  nonisolated static func isAllowlistedProduct(_ productId: String) -> Bool {
    defaultProductIds.contains(productId)
  }

  /// Validates a compact 3-segment base64url JWS string (`header.payload.signature`).
  nonisolated static func isValidJwsEnvelope(_ jws: String) -> Bool {
    let parts = jws.split(separator: ".", omittingEmptySubsequences: false)
    guard parts.count == 3 else {
      return false
    }
    return parts.allSatisfy { seg in
      !seg.isEmpty && seg.utf8.allSatisfy { b in
        (b >= 0x30 && b <= 0x39)
          || (b >= 0x41 && b <= 0x5A)
          || (b >= 0x61 && b <= 0x7A)
          || b == 0x2D
          || b == 0x5F
      }
    }
  }

  /// Single authoritative entitlement active predicate: not revoked and not expired.
  nonisolated static func isActiveEntitlement(
    revocationDate: Date?,
    expirationDate: Date?,
    now: Date = Date()
  ) -> Bool {
    guard revocationDate == nil else {
      return false
    }
    if let expirationDate {
      return expirationDate > now
    }
    return true
  }

  nonisolated static func isEligibleSnapshot(
    _ snapshot: PaywallEntitlementSnapshot,
    now: Date = Date()
  ) -> Bool {
    guard
      !snapshot.transactionId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
      isAllowlistedProduct(snapshot.productId),
      isValidJwsEnvelope(snapshot.jwsRepresentation)
    else {
      return false
    }
    return isActiveEntitlement(
      revocationDate: snapshot.revocationDate,
      expirationDate: snapshot.expirationDate,
      now: now
    )
  }

  init(entitlementFileUrl: URL? = nil) {
    if let entitlementFileUrl {
      self.entitlementFileUrl = entitlementFileUrl
    } else if Bundle.main.bundleIdentifier == nil {
      self.entitlementFileUrl = ShareExtensionBridge.unbundledStorageDirectory
        .appendingPathComponent("affine-paywall-entitlements.json")
    } else if let appSupport = FileManager.default.urls(
      for: .applicationSupportDirectory,
      in: .userDomainMask
    ).first {
      self.entitlementFileUrl = appSupport
        .appendingPathComponent("affine-paywall", isDirectory: true)
        .appendingPathComponent("verified-entitlements.json")
    } else {
      self.entitlementFileUrl = FileManager.default.temporaryDirectory
        .appendingPathComponent("affine-paywall-entitlements.json")
    }
  }

  func attach(host: OpaquePointer, now: Date = Date()) {
    hostHandle = host
    _ = restorePersistedEntitlements(into: host, now: now)
  }

  func detach() {
    hostHandle = nil
  }

  private func writeEntitlementsToDisk(_ map: [String: PaywallEntitlementSnapshot]) -> Bool {
    let fm = FileManager.default
    if map.isEmpty {
      if fm.fileExists(atPath: entitlementFileUrl.path) {
        do {
          try fm.removeItem(at: entitlementFileUrl)
        } catch {
          return false
        }
      }
      return true
    }
    let sorted = map.values.sorted { $0.transactionId < $1.transactionId }
    do {
      try fm.createDirectory(
        at: entitlementFileUrl.deletingLastPathComponent(),
        withIntermediateDirectories: true
      )
      let data = try Self.makeEncoder().encode(sorted)
      try data.write(to: entitlementFileUrl, options: .atomic)
      return true
    } catch {
      return false
    }
  }

  private func syncRustEntitlementState(
    from map: [String: PaywallEntitlementSnapshot],
    host: OpaquePointer
  ) -> Bool {
    guard let primary = map.values.sorted(by: { $0.transactionId < $1.transactionId }).first else {
      return affine_ios_island_paywall_clear_entitlements(host)
    }
    return primary.productId.withCString { cPid in
      primary.transactionId.withCString { cTx in
        primary.jwsRepresentation.withCString { cJws in
          affine_ios_island_paywall_complete_jws(host, cPid, cTx, cJws)
        }
      }
    }
  }

  private func commitEntitlementMapAtomically(
    _ nextMap: [String: PaywallEntitlementSnapshot],
    host: OpaquePointer
  ) -> Bool {
    let previous = activeEntitlements
    guard writeEntitlementsToDisk(nextMap) else {
      activeEntitlements = previous
      return false
    }
    guard syncRustEntitlementState(from: nextMap, host: host) else {
      _ = writeEntitlementsToDisk(previous)
      _ = syncRustEntitlementState(from: previous, host: host)
      activeEntitlements = previous
      return false
    }
    activeEntitlements = nextMap
    return true
  }

  @discardableResult
  func restorePersistedEntitlements(into host: OpaquePointer, now: Date = Date()) -> Bool {
    guard
      let data = try? Data(contentsOf: entitlementFileUrl),
      let records = try? Self.makeDecoder().decode([PaywallEntitlementSnapshot].self, from: data)
    else {
      activeEntitlements = [:]
      _ = affine_ios_island_paywall_clear_entitlements(host)
      return false
    }
    return reconcileCurrentEntitlements(records, host: host, now: now)
  }

  @discardableResult
  func reconcileCurrentEntitlements(
    _ snapshots: [PaywallEntitlementSnapshot],
    host: OpaquePointer? = nil,
    now: Date = Date()
  ) -> Bool {
    guard let activeHost = host ?? hostHandle else {
      return false
    }
    var nextActive: [String: PaywallEntitlementSnapshot] = [:]
    for snap in snapshots where Self.isEligibleSnapshot(snap, now: now) {
      nextActive[snap.transactionId] = snap
    }
    return commitEntitlementMapAtomically(nextActive, host: activeHost)
  }

  @discardableResult
  func applyVerifiedTransactionUpdate(
    _ snapshot: PaywallEntitlementSnapshot,
    host: OpaquePointer? = nil,
    now: Date = Date()
  ) -> Bool {
    guard let activeHost = host ?? hostHandle else {
      return false
    }
    var nextMap = activeEntitlements.filter { _, existing in
      Self.isEligibleSnapshot(existing, now: now)
    }

    let trimmedTxId = snapshot.transactionId.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmedTxId.isEmpty else {
      "empty transaction id".withCString {
        _ = affine_ios_island_paywall_finish_non_verified(activeHost, 2, $0)
      }
      return false
    }

    if !Self.isAllowlistedProduct(snapshot.productId) || !Self.isValidJwsEnvelope(snapshot.jwsRepresentation) {
      if nextMap.isEmpty {
        "invalid StoreKit product or JWS envelope".withCString {
          _ = affine_ios_island_paywall_finish_non_verified(activeHost, 2, $0)
        }
      }
      return false
    }

    if Self.isActiveEntitlement(
      revocationDate: snapshot.revocationDate,
      expirationDate: snapshot.expirationDate,
      now: now
    ) {
      nextMap[trimmedTxId] = snapshot
      return commitEntitlementMapAtomically(nextMap, host: activeHost)
    } else {
      nextMap.removeValue(forKey: trimmedTxId)
      return commitEntitlementMapAtomically(nextMap, host: activeHost)
    }
  }

  func syncProductsPayload(host: OpaquePointer, payload: [[String: String]]) -> Bool {
    guard
      let data = try? JSONSerialization.data(withJSONObject: payload),
      let json = String(data: data, encoding: .utf8)
    else {
      return false
    }
    return json.withCString { affine_ios_island_paywall_set_products_json(host, $0) }
  }

  func beginPurchase(host: OpaquePointer, productId: String) -> Bool {
    productId.withCString { affine_ios_island_paywall_begin_purchase(host, $0) }
  }

  func stateJson(host: OpaquePointer) -> String {
    guard let ptr = affine_ios_island_paywall_state_json(host) else {
      return "{}"
    }
    defer { affine_ios_string_free(ptr) }
    return String(cString: ptr)
  }
}
