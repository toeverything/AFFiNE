import Foundation

struct ParsedLegacyStateSummary: Decodable, Equatable {
  let localWorkspaceIds: [String]
  let hasLocalWorkspaceKey: Bool
}

struct ParsedLegacyDisposition: Decodable, Equatable {
  let status: String
  let state: ParsedLegacyStateSummary
}

struct LegacyWriteBackPlan: Decodable, Equatable {
  let set: [String: String]
  let remove: [String]
}

enum HostBootstrapError: Error, Equatable {
  case invalidSentinelSnapshot
  case missingImportedState
  case writeBackPlanFailed
  case mountFailures([String])
  case firstWorkspacePreparationFailed
}

private enum NativeLocalWorkspaceRoster: Codable {
  case preparing(UUID)
  case registered([String])
}

/// Startup coordinator wiring `LegacyLocalStorageProbe` -> Rust sentinel validation ->
/// allowlist-only `WorkspaceStorageBridge` mounting (with eviction on shrink/clear) ->
/// rollback write-back planning -> background `PASSIVE` WAL checkpoints.
@MainActor
final class HostBootstrapCoordinator {
  private let probe: LegacyLocalStorageProbe
  let documentsDirectory: URL?
  private(set) var hasValidatedSnapshot = false
  private(set) var allowlistedLocalIds: [String] = []
  private(set) var lastFailedMountIds: [String] = []
  private(set) var lastSnapshot: LegacyLocalStorageSnapshot?
  private(set) var importedStateJson: String?
  private var activeWorkspaces: [String: WorkspaceStorageBridge] = [:]
  private var firstWorkspaceCandidate = false

  var imported: Bool {
    hasValidatedSnapshot && lastFailedMountIds.isEmpty
  }

  var canCreateDefaultWorkspace: Bool {
    imported && firstWorkspaceCandidate && allowlistedLocalIds.isEmpty
  }

  init(documentsDirectory: URL? = nil, probe: LegacyLocalStorageProbe? = nil) {
    self.documentsDirectory = documentsDirectory
      ?? FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first
    self.probe = probe ?? LegacyLocalStorageProbe()
  }

  /// Run the one-shot legacy `capacitor://localhost` probe and mount allowlisted local workspaces.
  func bootstrapFromLegacyStorage() async throws -> ParsedLegacyDisposition {
    let snapshot = try await probe.capture()
    return try applySnapshot(snapshot)
  }

  /// Validate a captured sentinel through Rust, retain full imported whitelisted state
  /// (preserving any corrupt raw `affine-local-workspace` verbatim), and reconcile mounted
  /// local workspaces against the parsed allowlist.
  func applySnapshot(_ snapshot: LegacyLocalStorageSnapshot) throws -> ParsedLegacyDisposition {
    hasValidatedSnapshot = false
    firstWorkspaceCandidate = false
    let snapshotData = try JSONEncoder().encode(snapshot)
    guard let snapshotJson = String(data: snapshotData, encoding: .utf8) else {
      throw HostBootstrapError.invalidSentinelSnapshot
    }
    let dispositionPtr = snapshotJson.withCString {
      affine_ios_legacy_storage_parse_snapshot_json($0)
    }
    guard let dispositionPtr else {
      throw HostBootstrapError.invalidSentinelSnapshot
    }
    defer { affine_ios_string_free(dispositionPtr) }
    let dispositionData = Data(String(cString: dispositionPtr).utf8)
    let disposition = try JSONDecoder().decode(ParsedLegacyDisposition.self, from: dispositionData)

    guard
      let rootObj = try JSONSerialization.jsonObject(with: dispositionData) as? [String: Any],
      let stateObj = rootObj["state"],
      let stateBytes = try? JSONSerialization.data(withJSONObject: stateObj),
      let stateJson = String(data: stateBytes, encoding: .utf8)
    else {
      throw HostBootstrapError.invalidSentinelSnapshot
    }

    let roster = disposition.state.hasLocalWorkspaceKey ? nil : try readNativeRoster()
    let ids: [String]
    if case .registered(let nativeIds) = roster {
      ids = nativeIds
    } else {
      ids = disposition.state.localWorkspaceIds
    }
    lastSnapshot = snapshot
    importedStateJson = stateJson
    if ids != disposition.state.localWorkspaceIds {
      updateImportedLocalWorkspaceIds(ids)
    }
    hasValidatedSnapshot = true
    if case .registered = roster {
      firstWorkspaceCandidate = false
    } else {
      firstWorkspaceCandidate = disposition.status == "fresh_install"
        && !snapshot.keys.contains("is-first-open")
        && !snapshot.keys.contains(LegacyLocalStorageProbe.localWorkspaceKey)
    }
    try reconcileActiveWorkspaces(ids, existingOnly: true)
    return disposition
  }

  /// Reserve the ID before writing SQLite and expose it only after the seed is durable.
  func createFirstLocalWorkspaceIfNeeded(nowMs: Int64, cloudIsClear: Bool) throws {
    guard canCreateDefaultWorkspace, cloudIsClear, let documentsDirectory else { return }
    let directory = documentsDirectory.appendingPathComponent("workspaces", isDirectory: true)
    guard try !itemExists(directory.appendingPathComponent("shell-active-workspace.json")) else {
      return
    }

    let id: UUID
    switch try readNativeRoster() {
    case .registered(let ids):
      updateImportedLocalWorkspaceIds(ids)
      try reconcileActiveWorkspaces(ids, existingOnly: true)
      firstWorkspaceCandidate = false
      return
    case .preparing(let reserved):
      id = reserved
    case nil:
      guard try !itemExists(directory) else { return }
      id = UUID()
      try writeNativeRoster(.preparing(id))
    }

    let spaceId = id.uuidString.lowercased()
    let prepared = documentsDirectory.path.withCString { base in
      spaceId.withCString { affine_ios_host_prepare_first_workspace(base, $0, nowMs) }
    }
    guard let prepared else { throw HostBootstrapError.firstWorkspacePreparationFailed }
    affine_ios_string_free(prepared)
    try writeNativeRoster(.registered([spaceId]))
    updateImportedLocalWorkspaceIds([spaceId])
    try reconcileActiveWorkspaces([spaceId], existingOnly: true)
    firstWorkspaceCandidate = false
  }

  /// Explicitly update the local workspace allowlist after bootstrap:
  /// syncs `importedStateJson` (clearing any prior corrupt raw `affine-local-workspace` so
  /// deleted workspaces never resurrect on rollback), evicts removed handles, mounts all
  /// valid entries, and throws a summarized error if any entry fails to mount.
  func applyLocalWorkspaceAllowlist(_ nextAllowlist: [String]) throws {
    if try readNativeRoster() != nil {
      try writeNativeRoster(.registered(nextAllowlist))
    }
    firstWorkspaceCandidate = false
    updateImportedLocalWorkspaceIds(nextAllowlist)
    try reconcileActiveWorkspaces(nextAllowlist, existingOnly: false)
  }

  func retryFailedWorkspaceMounts() throws {
    if hasValidatedSnapshot && !lastFailedMountIds.isEmpty {
      try reconcileActiveWorkspaces(allowlistedLocalIds, existingOnly: true)
    }
  }

  /// Generate a rollback write-back plan preserving all imported whitelisted entries
  /// (including server configs, theme, preferences, and any corrupt raw `affine-local-workspace`).
  func buildRollbackWriteBackPlan() throws -> LegacyWriteBackPlan {
    guard lastFailedMountIds.isEmpty else {
      throw HostBootstrapError.mountFailures(lastFailedMountIds)
    }
    guard hasValidatedSnapshot, let stateJson = importedStateJson, let snapshot = lastSnapshot else {
      throw HostBootstrapError.missingImportedState
    }
    let prevKeysData = try JSONEncoder().encode(snapshot.keys)
    guard let prevKeysJson = String(data: prevKeysData, encoding: .utf8) else {
      throw HostBootstrapError.writeBackPlanFailed
    }
    let planPtr = stateJson.withCString { cState in
      prevKeysJson.withCString { cKeys in
        affine_ios_legacy_storage_plan_write_back_json(cState, cKeys)
      }
    }
    guard let planPtr else {
      throw HostBootstrapError.writeBackPlanFailed
    }
    defer { affine_ios_string_free(planPtr) }
    let planData = Data(String(cString: planPtr).utf8)
    return try JSONDecoder().decode(LegacyWriteBackPlan.self, from: planData)
  }

  func registerActiveWorkspace(id: String, bridge: WorkspaceStorageBridge) {
    activeWorkspaces[id] = bridge
  }

  func workspace(id: String) -> WorkspaceStorageBridge? {
    activeWorkspaces[id]
  }

  func mountedWorkspacesSnapshot() -> [String: WorkspaceStorageBridge] {
    activeWorkspaces
  }

  /// Non-blocking `PRAGMA wal_checkpoint(PASSIVE)` across all active workspaces on background entry.
  @discardableResult
  func checkpointAllPassive() -> Bool {
    var allSucceeded = true
    for bridge in activeWorkspaces.values {
      if !bridge.checkpointPassive() {
        allSucceeded = false
      }
    }
    return allSucceeded
  }

  /// Keep workspace IDs available for share routing after the shell takes store ownership.
  func closeAllForShell() {
    for bridge in activeWorkspaces.values {
      bridge.close()
    }
  }

  func closeAll() {
    for bridge in activeWorkspaces.values {
      bridge.close()
    }
    activeWorkspaces.removeAll()
  }

  private func reconcileActiveWorkspaces(_ nextAllowlist: [String], existingOnly: Bool) throws {
    let nextSet = Set(nextAllowlist)
    let removedIds = activeWorkspaces.keys.filter { !nextSet.contains($0) }
    for id in removedIds {
      activeWorkspaces[id]?.close()
      activeWorkspaces.removeValue(forKey: id)
    }

    allowlistedLocalIds = nextAllowlist
    var failedIds: [String] = []
    for workspaceId in allowlistedLocalIds where activeWorkspaces[workspaceId] == nil {
      do {
        let bridge = try WorkspaceStorageBridge(
          spaceType: "workspace",
          peer: "local",
          spaceId: workspaceId,
          allowlistedLocalIds: allowlistedLocalIds,
          documentsDirectory: documentsDirectory,
          existingLocalOnly: existingOnly
        )
        activeWorkspaces[workspaceId] = bridge
      } catch {
        failedIds.append(workspaceId)
      }
    }
    lastFailedMountIds = failedIds
    if !failedIds.isEmpty {
      throw HostBootstrapError.mountFailures(failedIds)
    }
  }

  private var rosterURL: URL? {
    documentsDirectory?.appendingPathComponent("affine-local-workspaces.json")
  }

  private func readNativeRoster() throws -> NativeLocalWorkspaceRoster? {
    guard let rosterURL else { throw WorkspaceStorageBridgeError.documentsDirectoryUnavailable }
    do {
      let bytes = try Data(contentsOf: rosterURL)
      return try JSONDecoder().decode(NativeLocalWorkspaceRoster.self, from: bytes)
    } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
      if try itemExists(rosterURL) { throw error }
      return nil
    }
  }

  private func writeNativeRoster(_ roster: NativeLocalWorkspaceRoster) throws {
    guard let rosterURL else { throw WorkspaceStorageBridgeError.documentsDirectoryUnavailable }
    try JSONEncoder().encode(roster).write(to: rosterURL, options: .atomic)
  }

  private func itemExists(_ url: URL) throws -> Bool {
    do {
      _ = try FileManager.default.attributesOfItem(atPath: url.path)
      return true
    } catch let error as CocoaError
      where error.code == .fileNoSuchFile || error.code == .fileReadNoSuchFile
    {
      return false
    }
  }

  private func updateImportedLocalWorkspaceIds(_ nextAllowlist: [String]) {
    guard
      let currentJson = importedStateJson,
      let data = currentJson.data(using: .utf8),
      var stateObj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
    else {
      return
    }
    let previousLocalIds = (stateObj["localWorkspaceIds"] as? [String]) ?? allowlistedLocalIds
    let removedLocalIds = Set(previousLocalIds).subtracting(Set(nextAllowlist))
    stateObj["localWorkspaceIds"] = nextAllowlist
    stateObj["hasLocalWorkspaceKey"] = true
    if var rawEntries = stateObj["rawUnparsedEntries"] as? [String: String] {
      rawEntries.removeValue(forKey: LegacyLocalStorageProbe.localWorkspaceKey)
      stateObj["rawUnparsedEntries"] = rawEntries
    }
    let currentFlavour = (stateObj["lastWorkspaceFlavour"] as? String) ?? "local"
    if let lastId = stateObj["lastWorkspaceId"] as? String,
      removedLocalIds.contains(lastId),
      currentFlavour == "local"
    {
      stateObj["lastWorkspaceId"] = NSNull()
      stateObj["lastWorkspaceFlavour"] = NSNull()
    }
    if let updatedData = try? JSONSerialization.data(withJSONObject: stateObj),
      let updatedJson = String(data: updatedData, encoding: .utf8)
    {
      importedStateJson = updatedJson
    }
  }
}
