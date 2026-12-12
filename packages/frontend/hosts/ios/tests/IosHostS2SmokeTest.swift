import Foundation

func require(_ condition: Bool, _ message: String) {
  if !condition {
    fputs("FAIL: \(message)\n", stderr)
    exit(1)
  }
}

@main
struct IosHostS2SmokeTest {
  static func main() async {
    do {
      try testFailClosedLocalWorkspaceAllowlist()
      try await testSentinelMixedNoiseAndWriteBackWhitelistGuard()
      try await testBackgroundPassiveCheckpointCoordinator()
      testIdleFrameZeroDraw()
      try await testAllowlistShrinkEvictsAndClosesWorkspaceAndPropagatesMountError()
      try await testCorruptLocalWorkspacePreservesRawAndFullWhitelistRoundtrip()
      testDrawableUnavailablePreservesDirtyFlagForNextFrame()
      try await testExplicitAllowlistDeletionSyncsRollbackWriteBackPlan()
      try await testBatchMountContinuesValidWorkspacesAndPreservesPriorStateOnBadSnapshot()
      try await testCloudLastWorkspacePreservedAcrossLocalAllowlistUpdate()
      try await testPartialMountFailureGatesRollbackWriteBackUntilResolved()
      print("ALL 11 SWIFT+RUST S2-IOS SMOKE TESTS PASSED")
    } catch {
      fputs("UNHANDLED ERROR: \(error)\n", stderr)
      exit(1)
    }
  }

  /// 1. Local workspace open with nil allowlist or malformed JSON allowlist fails closed.
  static func testFailClosedLocalWorkspaceAllowlist() throws {
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("s2-ios-swift-f1-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }

    do {
      _ = try WorkspaceStorageBridge(
        spaceType: "workspace",
        peer: "local",
        spaceId: "ws-deleted",
        allowlistedLocalIds: nil,
        documentsDirectory: tmpDir
      )
      require(false, "nil allowlist must throw for local workspace")
    } catch WorkspaceStorageBridgeError.localAllowlistRequired {
      // Expected.
    }

    let cNil = tmpDir.path.withCString { cDocs in
      "workspace".withCString { cType in
        "local".withCString { cPeer in
          "ws-deleted".withCString { cSpace in
            affine_ios_workspace_open(cDocs, cType, cPeer, cSpace, nil)
          }
        }
      }
    }
    require(cNil == nil, "C-ABI nil allowlist must fail closed")

    let cBad = tmpDir.path.withCString { cDocs in
      "workspace".withCString { cType in
        "local".withCString { cPeer in
          "ws-deleted".withCString { cSpace in
            "{corrupt-json".withCString { cAllow in
              affine_ios_workspace_open(cDocs, cType, cPeer, cSpace, cAllow)
            }
          }
        }
      }
    }
    require(cBad == nil, "C-ABI malformed allowlist JSON must fail closed")
    print("PASS [1/11]: local workspace nil & malformed allowlist rejected fail-closed")
  }

  /// 2. Unified sentinel accepts mixed whitelisted + noise keys and rejects non-whitelisted write-back/remove.
  @MainActor
  static func testSentinelMixedNoiseAndWriteBackWhitelistGuard() async throws {
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("s2-ios-swift-sentinel-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }

    let coordinator = HostBootstrapCoordinator(documentsDirectory: tmpDir)
    try coordinator.applyLocalWorkspaceAllowlist(["ws-1"])
    let mixed = LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost",
      length: 2,
      keys: ["__cap_init__", "affine-local-workspace"],
      entries: ["affine-local-workspace": "[\"ws-1\"]"],
      idbAccessCount: 0
    )
    let disp = try coordinator.applySnapshot(mixed)
    require(disp.status == "existing_user", "mixed whitelisted + noise must classify as existing_user")
    require(disp.state.localWorkspaceIds == ["ws-1"], "expected ws-1 imported")
    coordinator.closeAll()

    let freshNoise = LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost",
      length: 1,
      keys: ["__cap_init__"],
      entries: [:],
      idbAccessCount: 0
    )
    let freshDisp = try coordinator.applySnapshot(freshNoise)
    require(freshDisp.status == "fresh_install", "noise-only snapshot must classify as fresh_install")

    do {
      try LegacyLocalStorageProbe.validateWriteBackKeys(set: [:], remove: ["unrelated.preference"])
      require(false, "non-whitelisted remove key must be rejected")
    } catch LegacyLocalStorageProbeError.keyNotWhitelisted(let k) {
      require(k == "unrelated.preference", "unexpected rejected key \(k)")
    }

    do {
      try LegacyLocalStorageProbe.validateWriteBackKeys(set: [:], remove: ["affine-local-workspace"])
      require(false, "removing affine-local-workspace must be rejected")
    } catch LegacyLocalStorageProbeError.protectedKeyRemovalForbidden {
      // Expected.
    }
    print("PASS [2/11]: unified sentinel handled mixed/noise snapshots and blocked non-whitelisted write-back/remove")
  }

  /// 3. Background transition triggers non-blocking PASSIVE WAL checkpoint.
  @MainActor
  static func testBackgroundPassiveCheckpointCoordinator() async throws {
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("s2-ios-swift-bg-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }

    let coordinator = HostBootstrapCoordinator(documentsDirectory: tmpDir)
    try coordinator.applyLocalWorkspaceAllowlist(["ws-bg"])
    let snap = LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost",
      length: 1,
      keys: ["affine-local-workspace"],
      entries: ["affine-local-workspace": "[\"ws-bg\"]"],
      idbAccessCount: 0
    )
    _ = try coordinator.applySnapshot(snap)
    require(coordinator.workspace(id: "ws-bg") != nil, "allowlisted workspace must mount")
    require(coordinator.checkpointAllPassive(), "PASSIVE WAL checkpoint must succeed")
    coordinator.closeAll()
    print("PASS [3/11]: background PASSIVE WAL checkpoint succeeded across mounted workspace")
  }

  /// 4. Idle second frame returns 0 (skip GPU draw) until invalidated.
  static func testIdleFrameZeroDraw() {
    let host = affine_ios_host_create(nil, 390.0, 844.0, 3.0)
    require(host != nil, "host create failed")
    defer { affine_ios_host_destroy(host) }

    let first = affine_ios_host_render_frame(host, 1.0)
    require(first != 0, "first dirty frame must draw")
    let second = affine_ios_host_render_frame(host, 1.016)
    require(second == 0, "idle second frame must return 0 to skip Metal draw")
    affine_ios_host_request_frame(host)
    let third = affine_ios_host_render_frame(host, 1.033)
    require(third != 0, "requested frame must draw again")
    print("PASS [4/11]: idle second render_frame returned 0 (zero GPU submission)")
  }

  /// 5. Shrinking/clearing allowlist ["A"] -> [] without closeAll() evicts & closes A; mount errors propagate.
  @MainActor
  static func testAllowlistShrinkEvictsAndClosesWorkspaceAndPropagatesMountError() async throws {
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("s2-ios-swift-evict-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }

    let coordinator = HostBootstrapCoordinator(documentsDirectory: tmpDir)
    try coordinator.applyLocalWorkspaceAllowlist(["ws-a"])
    guard let heldBridge = coordinator.workspace(id: "ws-a") else {
      require(false, "ws-a must be mounted")
      return
    }
    require(heldBridge.checkpointPassive(), "ws-a should be active before shrink")

    // Apply empty allowlist WITHOUT calling closeAll(): ws-a must be closed and evicted.
    try coordinator.applyLocalWorkspaceAllowlist([])
    require(coordinator.workspace(id: "ws-a") == nil, "ws-a must be evicted from activeWorkspaces")
    require(!heldBridge.checkpointPassive(), "evicted bridge handle must be closed and reject calls")
    let staleWrite = heldBridge.applyRemoteUpdate(
      docId: "doc-1",
      update: Data([0, 0]),
      peer: "cloud",
      remoteClockMs: 100,
      localNowMs: 100
    )
    require(staleWrite == nil, "evicted bridge must reject writes")

    // Mount failure (invalid traversal spaceId) must throw upward instead of being swallowed by try?.
    do {
      try coordinator.applyLocalWorkspaceAllowlist(["../escape"])
      require(false, "invalid workspace ID mount failure must throw")
    } catch {
      // Expected propagated error.
    }
    print("PASS [5/11]: allowlist shrink evicted & closed old handle and mount failure propagated")
  }

  /// 6. Corrupt affine-local-workspace preserves raw string as existing_user (0 local mounts) and full whitelist roundtrips.
  @MainActor
  static func testCorruptLocalWorkspacePreservesRawAndFullWhitelistRoundtrip() async throws {
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("s2-ios-swift-corrupt-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }

    let coordinator = HostBootstrapCoordinator(documentsDirectory: tmpDir)
    let corruptSnap = LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost",
      length: 6,
      keys: [
        "affine-local-workspace",
        "affine-settings",
        "global-cache:i18n_lng",
        "global-state:serverConfig:srv-1",
        "last_workspace_id",
        "theme",
      ],
      entries: [
        "affine-local-workspace": "{broken",
        "affine-settings": "{broken-aux",
        "global-cache:i18n_lng": "\"zh-Hans\"",
        "global-state:serverConfig:srv-1": "{\"serverName\":\"Self\"}",
        "last_workspace_id": "ws-prev",
        "theme": "dark",
      ],
      idbAccessCount: 0
    )
    let disp = try coordinator.applySnapshot(corruptSnap)
    require(disp.status == "existing_user", "corrupt affine-local-workspace must classify as existing_user")
    require(disp.state.localWorkspaceIds.isEmpty, "corrupt affine-local-workspace must mount 0 workspaces")
    require(coordinator.allowlistedLocalIds.isEmpty, "corrupt affine-local-workspace must keep allowlist empty")

    let plan = try coordinator.buildRollbackWriteBackPlan()
    require(plan.set["affine-local-workspace"] == "{broken", "corrupt affine-local-workspace must be preserved verbatim")
    require(plan.set["affine-settings"] == "{broken-aux", "corrupt auxiliary key must be preserved verbatim")
    require(plan.set["global-state:serverConfig:srv-1"] == "{\"serverName\":\"Self\"}", "serverConfig must roundtrip")
    require(plan.set["theme"] == "dark", "theme must roundtrip")
    require(plan.set["last_workspace_id"] == "ws-prev", "last_workspace_id must roundtrip")
    require(plan.set["global-cache:i18n_lng"] == "\"zh-Hans\"", "i18n_lng must roundtrip")
    print("PASS [6/11]: corrupt affine-local-workspace preserved verbatim as existing_user & full whitelist roundtripped")
  }

  /// 7. Frame 1 drawable unavailable preserves dirty=true; Frame 2 with no new input renders & clears dirty.
  static func testDrawableUnavailablePreservesDirtyFlagForNextFrame() {
    let host = affine_ios_host_create(nil, 390.0, 844.0, 3.0)
    require(host != nil, "host create failed")
    defer { affine_ios_host_destroy(host) }

    // Frame 1: host is dirty, but nextDrawable() returns nil -> do NOT consume dirty!
    require(affine_ios_host_is_dirty(host), "fresh host must start dirty")
    let drawableFrame1Available = false
    if affine_ios_host_is_dirty(host) && drawableFrame1Available {
      _ = affine_ios_host_render_frame(host, 1.0)
    }
    require(affine_ios_host_is_dirty(host), "dirty must remain true when drawable was unavailable")

    // Frame 2: no new input, drawable now available -> renders and consumes dirty.
    let drawableFrame2Available = true
    var frame2Rgba: UInt32 = 0
    if affine_ios_host_is_dirty(host) && drawableFrame2Available {
      frame2Rgba = affine_ios_host_render_frame(host, 1.016)
    }
    require(frame2Rgba != 0, "Frame 2 must render once drawable becomes available")
    require(!affine_ios_host_is_dirty(host), "dirty must be false after Frame 2 commits")
    require(affine_ios_host_render_frame(host, 1.033) == 0, "Frame 3 idle must return 0")
    print("PASS [7/11]: drawable unavailable preserved dirty for Frame 2 render")
  }

  /// 8. Explicit allowlist deletion after import updates rollback write-back plan (F1 zero resurrection).
  @MainActor
  static func testExplicitAllowlistDeletionSyncsRollbackWriteBackPlan() async throws {
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("s2-ios-swift-r5-del-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }

    let coordinator = HostBootstrapCoordinator(documentsDirectory: tmpDir)
    try coordinator.applyLocalWorkspaceAllowlist(["ws-a"])
    let snap = LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost",
      length: 4,
      keys: ["affine-local-workspace", "last_workspace_id", "last_workspace_flavour", "theme"],
      entries: [
        "affine-local-workspace": "[\"ws-a\"]",
        "last_workspace_id": "ws-a",
        "last_workspace_flavour": "local",
        "theme": "dark",
      ],
      idbAccessCount: 0
    )
    _ = try coordinator.applySnapshot(snap)
    require(coordinator.workspace(id: "ws-a") != nil, "ws-a must mount on initial import")

    // Explicitly delete ws-a via allowlist update: rollback plan must emit "[]" (not stale ["ws-a"]).
    try coordinator.applyLocalWorkspaceAllowlist([])
    require(coordinator.workspace(id: "ws-a") == nil, "ws-a must be evicted")
    let plan = try coordinator.buildRollbackWriteBackPlan()
    require(plan.set["affine-local-workspace"] == "[]", "rollback plan must write [] after explicit deletion, got \(String(describing: plan.set["affine-local-workspace"]))")
    require(plan.set["theme"] == "dark", "other whitelisted keys must stay preserved")
    require(plan.remove.contains("last_workspace_id"), "deleted last_workspace_id must be removed")
    require(plan.remove.contains("last_workspace_flavour"), "deleted last_workspace_flavour must be removed")
    print("PASS [8/11]: explicit allowlist deletion synced importedStateJson & rollback plan emitted []")
  }

  /// 9. Batch mount with partial failure mounts all valid workspaces and throws summarized failures;
  /// invalid snapshot never publishes half-baked importedStateJson.
  @MainActor
  static func testBatchMountContinuesValidWorkspacesAndPreservesPriorStateOnBadSnapshot() async throws {
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("s2-ios-swift-r5-batch-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }

    let coordinator = HostBootstrapCoordinator(documentsDirectory: tmpDir)
    do {
      try coordinator.applyLocalWorkspaceAllowlist(["ws-b", "../bad", "ws-c"])
      require(false, "batch with ../bad must throw mountFailures")
    } catch HostBootstrapError.mountFailures(let failed) {
      require(failed == ["../bad"], "expected failed=[\"../bad\"], got \(failed)")
    }
    require(coordinator.workspace(id: "ws-b") != nil, "ws-b must still mount despite ../bad failure")
    require(coordinator.workspace(id: "ws-c") != nil, "ws-c must still mount despite ../bad failure")

    // Invalid sentinel snapshot must throw without clobbering state or publishing half-baked JSON.
    let badSnap = LegacyLocalStorageSnapshot(
      origin: "about:blank",
      length: 0,
      keys: [],
      entries: [:],
      idbAccessCount: 0
    )
    do {
      _ = try coordinator.applySnapshot(badSnap)
      require(false, "invalid snapshot must throw")
    } catch HostBootstrapError.invalidSentinelSnapshot {
      // Expected.
    }
    require(coordinator.importedStateJson == nil, "failed snapshot must not publish importedStateJson")
    coordinator.closeAll()
    print("PASS [9/11]: batch mount mounted valid B & C while reporting ../bad, and bad snapshot published no state")
  }

  /// 10. Cloud last_workspace_id / last_workspace_flavour stay intact when updating local allowlist.
  @MainActor
  static func testCloudLastWorkspacePreservedAcrossLocalAllowlistUpdate() async throws {
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("s2-ios-swift-r6-cloud-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }

    let coordinator = HostBootstrapCoordinator(documentsDirectory: tmpDir)
    try coordinator.applyLocalWorkspaceAllowlist(["ws-a"])
    let snap = LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost",
      length: 3,
      keys: ["affine-local-workspace", "last_workspace_id", "last_workspace_flavour"],
      entries: [
        "affine-local-workspace": "[\"ws-a\"]",
        "last_workspace_id": "cloud-C",
        "last_workspace_flavour": "affine-cloud",
      ],
      idbAccessCount: 0
    )
    _ = try coordinator.applySnapshot(snap)

    // No-op allowlist refresh keeps cloud last_workspace_id & flavour intact.
    try coordinator.applyLocalWorkspaceAllowlist(["ws-a"])
    let planSame = try coordinator.buildRollbackWriteBackPlan()
    require(planSame.set["last_workspace_id"] == "cloud-C", "cloud last_workspace_id must stay in set on same allowlist")
    require(planSame.set["last_workspace_flavour"] == "affine-cloud", "cloud last_workspace_flavour must stay in set on same allowlist")
    require(!planSame.remove.contains("last_workspace_id"), "cloud last_workspace_id must not be removed")
    require(!planSame.remove.contains("last_workspace_flavour"), "cloud last_workspace_flavour must not be removed")

    // Clearing local workspaces removes ws-a but must NOT clear cloud-C.
    try coordinator.applyLocalWorkspaceAllowlist([])
    let planEmpty = try coordinator.buildRollbackWriteBackPlan()
    require(planEmpty.set["affine-local-workspace"] == "[]", "local allowlist must write []")
    require(planEmpty.set["last_workspace_id"] == "cloud-C", "cloud last_workspace_id must stay in set after clearing local allowlist")
    require(planEmpty.set["last_workspace_flavour"] == "affine-cloud", "cloud last_workspace_flavour must stay in set after clearing local allowlist")
    require(!planEmpty.remove.contains("last_workspace_id"), "cloud last_workspace_id must not be removed after clearing local allowlist")
    require(!planEmpty.remove.contains("last_workspace_flavour"), "cloud last_workspace_flavour must not be removed after clearing local allowlist")

    // Same-ID workspace promoted from local ("ws-same") to affine-cloud ("ws-same" / "affine-cloud"):
    // deleting the local copy must preserve the cloud last_workspace_id & flavour.
    let sameIdSnap = LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost",
      length: 3,
      keys: ["affine-local-workspace", "last_workspace_id", "last_workspace_flavour"],
      entries: [
        "affine-local-workspace": "[\"ws-same\"]",
        "last_workspace_id": "ws-same",
        "last_workspace_flavour": "affine-cloud",
      ],
      idbAccessCount: 0
    )
    try coordinator.applyLocalWorkspaceAllowlist(["ws-same"])
    _ = try coordinator.applySnapshot(sameIdSnap)
    try coordinator.applyLocalWorkspaceAllowlist([])
    let planSameId = try coordinator.buildRollbackWriteBackPlan()
    require(planSameId.set["last_workspace_id"] == "ws-same", "same-ID affine-cloud workspace must survive local copy removal")
    require(planSameId.set["last_workspace_flavour"] == "affine-cloud", "same-ID affine-cloud flavour must survive local copy removal")
    coordinator.closeAll()
    print("PASS [10/11]: cloud last_workspace_id & flavour preserved across local allowlist updates (including same-ID promotion)")
  }

  /// 11. Partial mount failures block buildRollbackWriteBackPlan() until allowlist is reconciled cleanly.
  @MainActor
  static func testPartialMountFailureGatesRollbackWriteBackUntilResolved() async throws {
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("s2-ios-swift-r6-gate-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }

    let coordinator = HostBootstrapCoordinator(documentsDirectory: tmpDir)
    try coordinator.applyLocalWorkspaceAllowlist(["ws-b", "ws-c"])
    let partialSnap = LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost",
      length: 1,
      keys: ["affine-local-workspace"],
      entries: ["affine-local-workspace": "[\"ws-b\",\"../bad\",\"ws-c\"]"],
      idbAccessCount: 0
    )
    do {
      _ = try coordinator.applySnapshot(partialSnap)
      require(false, "applySnapshot with ../bad must throw mountFailures")
    } catch HostBootstrapError.mountFailures(let failed) {
      require(failed == ["../bad"], "expected failed=[\"../bad\"], got \(failed)")
    }
    require(coordinator.workspace(id: "ws-b") != nil, "ws-b must be mounted")
    require(coordinator.workspace(id: "ws-c") != nil, "ws-c must be mounted")
    require(coordinator.lastFailedMountIds == ["../bad"], "lastFailedMountIds must record ../bad")

    // Rollback write-back must be blocked while mount failures remain unresolved.
    do {
      _ = try coordinator.buildRollbackWriteBackPlan()
      require(false, "buildRollbackWriteBackPlan must throw while lastFailedMountIds is non-empty")
    } catch HostBootstrapError.mountFailures(let failed) {
      require(failed == ["../bad"], "expected rollback gate failed=[\"../bad\"], got \(failed)")
    }

    // Reconciling allowlist to valid workspaces clears lastFailedMountIds and unblocks rollback planning.
    try coordinator.applyLocalWorkspaceAllowlist(["ws-b", "ws-c"])
    require(coordinator.lastFailedMountIds.isEmpty, "lastFailedMountIds must clear after clean reconcile")
    let plan = try coordinator.buildRollbackWriteBackPlan()
    require(plan.set["affine-local-workspace"] == "[\"ws-b\",\"ws-c\"]", "reconciled rollback plan must emit [\"ws-b\",\"ws-c\"], got \(String(describing: plan.set["affine-local-workspace"]))")
    coordinator.closeAll()
    print("PASS [11/11]: partial mount failure gated rollback write-back until allowlist resolved")
  }
}
