import CryptoKit
import Foundation

/// 1:1 mirror of `packages/frontend/apps/ios/App/Shared/ShareInbox/ShareInboxModels.swift`
/// so the thin iOS host consumes the exact files written by the shipping ShareExtension
/// under `<AppGroup:group.app.affine.pro>/ShareInbox/<id>.json` and
/// `ShareInbox/Attachments/<id>/<fileName>`.
struct ShareInboxAttachment: Codable, Equatable {
  var fileName: String
  var mimeType: String
  /// Relative to `ShareInbox/Attachments/` (i.e. `"<item.id>/<fileName>"`).
  var relativePath: String
}

enum ShareInboxContentKind: String, Codable {
  case url
  case text
  case image
  case pdf
}

struct ShareInboxContent: Codable, Equatable {
  var kind: ShareInboxContentKind
  var url: String?
  var text: String?
}

struct ShareInboxTarget: Codable, Equatable {
  var workspaceId: String
  var workspaceFlavour: String
  var tagIds: [String]
  var collectionId: String?
}

struct ShareInboxResult: Codable, Equatable {
  var docId: String
  var committedAt: Date
}

struct ShareInboxItem: Codable, Equatable {
  static let currentSchemaVersion = 2

  var schemaVersion: Int
  var importAttemptId: String
  var id: String
  var documentId: String
  var createdAt: Date
  var title: String
  var content: ShareInboxContent
  var target: ShareInboxTarget?
  var previewRoute: String?
  var previewText: String?
  var attachments: [ShareInboxAttachment]
  var result: ShareInboxResult?
  var lastError: String?

  enum CodingKeys: String, CodingKey {
    case schemaVersion
    case importAttemptId
    case id
    case documentId
    case createdAt
    case title
    case content
    case target
    case previewRoute
    case previewText
    case attachments
    case result
    case lastError
  }

  init(
    id: String = UUID().uuidString,
    documentId: String = UUID().uuidString,
    importAttemptId: String = UUID().uuidString,
    createdAt: Date = Date(),
    title: String,
    content: ShareInboxContent,
    target: ShareInboxTarget? = nil,
    previewRoute: String? = "deferred",
    previewText: String? = nil,
    attachments: [ShareInboxAttachment] = [],
    result: ShareInboxResult? = nil,
    lastError: String? = nil
  ) {
    self.schemaVersion = Self.currentSchemaVersion
    self.importAttemptId = importAttemptId
    self.id = id
    self.documentId = documentId
    self.createdAt = createdAt
    self.title = title
    self.content = content
    self.target = target
    self.previewRoute = previewRoute
    self.previewText = previewText
    self.attachments = attachments
    self.result = result
    self.lastError = lastError
  }

  /// Matches `ShareInboxModels.swift:123-152`: supports schemaVersion 1 (defaults missing
  /// `importAttemptId` & optional fields) and schemaVersion 2 (requires non-empty `importAttemptId`).
  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    let schemaVersion = try container.decodeIfPresent(Int.self, forKey: .schemaVersion) ?? 1
    self.schemaVersion = schemaVersion
    if schemaVersion == 1 {
      importAttemptId = UUID().uuidString
    } else {
      let importAttemptId = try container.decode(String.self, forKey: .importAttemptId)
      guard !importAttemptId.isEmpty else {
        throw DecodingError.dataCorruptedError(
          forKey: .importAttemptId,
          in: container,
          debugDescription: "importAttemptId must not be empty"
        )
      }
      self.importAttemptId = importAttemptId
    }
    id = try container.decode(String.self, forKey: .id)
    documentId = try container.decode(String.self, forKey: .documentId)
    createdAt = try container.decode(Date.self, forKey: .createdAt)
    title = try container.decode(String.self, forKey: .title)
    content = try container.decode(ShareInboxContent.self, forKey: .content)
    target = try container.decodeIfPresent(ShareInboxTarget.self, forKey: .target)
    previewRoute = (try? container.decodeIfPresent(String.self, forKey: .previewRoute)) ?? "deferred"
    previewText = try container.decodeIfPresent(String.self, forKey: .previewText)
    attachments =
      try container.decodeIfPresent([ShareInboxAttachment].self, forKey: .attachments) ?? []
    result = try container.decodeIfPresent(ShareInboxResult.self, forKey: .result)
    lastError = try container.decodeIfPresent(String.self, forKey: .lastError)
  }
}

private struct ShareIngestAttachmentSpecPayload: Encodable {
  let blob_key: String
  let file_name: String
  let mime_type: String
  let byte_offset: Int
  let byte_len: Int
}

private struct ShareIngestRequestPayload: Encodable {
  let share_id: String
  let import_attempt_id: String
  let doc_id: String
  let kind: String
  let title: String
  let text_or_url: String
  let secondary_text: String
  let tag_ids: [String]
  let collection_id: String?
  let attachments: [ShareIngestAttachmentSpecPayload]
  let client_id: UInt64
  let now_ms: Int64
}

private struct ShareIngestOutcomePayload: Decodable {
  let already_committed: Bool
  let doc_id: String
  let inserted_text: String
  let blob_keys: [String]
}

/// Zero-CocoaPods App Group ShareExtension inbox coordinator.
/// Consumes `<AppGroup:group.app.affine.pro>/ShareInbox/<id>.json` and
/// `ShareInbox/Attachments/<id>/<fileName>` through a single atomic Rust SQLite transaction
/// (`blobs` + `updates` + `clocks` + `db$docProperties` + `share_ingest_receipts`).
final class ShareExtensionBridge: @unchecked Sendable {
  typealias ShellIngest = @Sendable (_ spaceId: String, _ request: String, _ blob: Data) -> String?
  static let appGroupIdentifier = "group.app.affine.pro"
  static let unbundledStorageDirectory = FileManager.default.temporaryDirectory
    .appendingPathComponent("affine-ios-\(UUID().uuidString)", isDirectory: true)

  static let inboxDirectoryName = "ShareInbox"
  static let attachmentsDirectoryName = "Attachments"
  static let invalidDirectoryName = "Invalid"
  static let maxShareAttachmentBytes = 64 * 1024 * 1024
  /// Cooldown before retrying an unchanged failing manifest within the same foreground stay;
  /// `resetFailedBackoff()` clears it immediately on foreground entry or workspace mount change.
  static let failureRetryCooldownSec: TimeInterval = 5.0

  private let inboxDirectory: URL
  private let lock = NSLock()
  private var drainInFlight = false
  /// Tracks `(manifestPath -> (modDate, failedAt))` so large failing attachments are not tight-looped
  /// within the same 5 s window while still recovering automatically after cooldown or foreground re-entry.
  private var failedManifestBackoff: [String: (modDate: Date, failedAt: Date)] = [:]

  /// Optional test hook overriding the post-commit passive WAL checkpoint step.
  var checkpointHook: ((WorkspaceStorageBridge) -> Bool)?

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

  /// Computes 44-char padded base64url SHA-256 matching `0.27.5` `blobSync.set` (`import.ts:212`).
  static func sha256Base64Url(_ data: Data) -> String {
    let digest = SHA256.hash(data: data)
    return Data(digest)
      .base64EncodedString()
      .replacingOccurrences(of: "+", with: "-")
      .replacingOccurrences(of: "/", with: "_")
  }

  init(inboxDirectory: URL? = nil) {
    if let inboxDirectory {
      self.inboxDirectory = inboxDirectory
    } else if Bundle.main.bundleIdentifier == nil {
      self.inboxDirectory = Self.unbundledStorageDirectory
        .appendingPathComponent(Self.inboxDirectoryName, isDirectory: true)
    } else if let groupUrl = FileManager.default.containerURL(
      forSecurityApplicationGroupIdentifier: Self.appGroupIdentifier
    ) {
      self.inboxDirectory = groupUrl.appendingPathComponent(
        Self.inboxDirectoryName,
        isDirectory: true
      )
    } else {
      self.inboxDirectory = FileManager.default.temporaryDirectory
        .appendingPathComponent(Self.inboxDirectoryName, isDirectory: true)
    }
  }

  var attachmentsDirectory: URL {
    inboxDirectory.appendingPathComponent(Self.attachmentsDirectoryName, isDirectory: true)
  }

  var invalidDirectory: URL {
    inboxDirectory.appendingPathComponent(Self.invalidDirectoryName, isDirectory: true)
  }

  /// Clears in-memory failed-manifest backoff (used on foreground entry, workspace mounts, or retry tests).
  func resetFailedBackoff() {
    lock.lock()
    failedManifestBackoff.removeAll()
    lock.unlock()
  }

  /// Resolves an attachment `relativePath` (relative to `ShareInbox/Attachments/`,
  /// e.g. `"<item.id>/<fileName>"`) and enforces strict symlink-resolved containment.
  func safeAttachmentURL(relativePath: String) -> URL? {
    let cleaned = relativePath.trimmingCharacters(in: .whitespacesAndNewlines)
    guard
      !cleaned.isEmpty,
      !cleaned.hasPrefix("/"),
      !cleaned.split(separator: "/").contains("..")
    else {
      return nil
    }
    let base = attachmentsDirectory.standardizedFileURL
    let candidate = base.appendingPathComponent(cleaned).standardizedFileURL
    let resolvedBase = base.resolvingSymlinksInPath().standardizedFileURL
    let resolvedCandidate = candidate.resolvingSymlinksInPath().standardizedFileURL
    guard
      candidate.path.hasPrefix(base.path + "/"),
      resolvedCandidate.path.hasPrefix(resolvedBase.path + "/")
    else {
      return nil
    }
    return candidate
  }

  private func itemAttachmentsDirectory(itemId: String) -> URL? {
    let cleaned = itemId.trimmingCharacters(in: .whitespacesAndNewlines)
    guard
      !cleaned.isEmpty,
      !cleaned.contains("/"),
      cleaned != ".",
      cleaned != ".."
    else {
      return nil
    }
    return attachmentsDirectory.appendingPathComponent(cleaned, isDirectory: true)
  }

  /// Atomically writes one canonical `ShareInbox/<id>.json` item and optional attachments
  /// under `ShareInbox/Attachments/<relativePath>` (`"<item.id>/<fileName>"`).
  func stageItem(_ item: ShareInboxItem, attachmentBlobs: [String: Data] = [:]) throws -> URL {
    let fm = FileManager.default
    try fm.createDirectory(at: inboxDirectory, withIntermediateDirectories: true)
    if !attachmentBlobs.isEmpty {
      try fm.createDirectory(at: attachmentsDirectory, withIntermediateDirectories: true)
      for (relativePath, blob) in attachmentBlobs {
        guard let dest = safeAttachmentURL(relativePath: relativePath) else {
          continue
        }
        try fm.createDirectory(
          at: dest.deletingLastPathComponent(),
          withIntermediateDirectories: true
        )
        try blob.write(to: dest, options: .atomic)
      }
    }
    let sanitizedId = item.id.replacingOccurrences(of: "/", with: "_")
    let target = inboxDirectory.appendingPathComponent("\(sanitizedId).json")
    let data = try Self.makeEncoder().encode(item)
    try data.write(to: target, options: .atomic)
    lock.lock()
    failedManifestBackoff.removeValue(forKey: target.path)
    lock.unlock()
    return target
  }

  private static func peekSchemaVersion(from data: Data) -> Int? {
    guard
      let obj = try? JSONSerialization.jsonObject(with: data, options: []),
      let dict = obj as? [String: Any]
    else {
      return nil
    }
    if let version = dict["schemaVersion"] as? Int {
      return version
    }
    if dict["schemaVersion"] == nil {
      return 1
    }
    return nil
  }

  private func quarantineManifest(at url: URL) {
    let fm = FileManager.default
    try? fm.createDirectory(at: invalidDirectory, withIntermediateDirectories: true)
    let dest = invalidDirectory.appendingPathComponent(url.lastPathComponent)
    try? fm.removeItem(at: dest)
    do {
      try fm.moveItem(at: url, to: dest)
    } catch {
      try? fm.removeItem(at: url)
    }
  }

  private func cleanupConsumedItem(manifestUrl: URL, item: ShareInboxItem) {
    let fm = FileManager.default
    lock.lock()
    failedManifestBackoff.removeValue(forKey: manifestUrl.path)
    lock.unlock()
    try? fm.removeItem(at: manifestUrl)
    if let itemAttDir = itemAttachmentsDirectory(itemId: item.id),
      fm.fileExists(atPath: itemAttDir.path)
    {
      try? fm.removeItem(at: itemAttDir)
    } else {
      for att in item.attachments {
        if let attUrl = safeAttachmentURL(relativePath: att.relativePath) {
          try? fm.removeItem(at: attUrl)
        }
      }
    }
  }

  /// Drains pending `ShareInbox` items on a background utility queue so file I/O (up to 64 MiB)
  /// and SQLite `BEGIN IMMEDIATE ... COMMIT` + WAL checkpoint never block the UI main thread.
  func drainInBackground(
    workspace: WorkspaceStorageBridge?,
    mountedWorkspaces: [String: WorkspaceStorageBridge] = [:],
    shellIngest: ShellIngest? = nil,
    onMainThreadCompletion: @escaping @MainActor @Sendable (Int) -> Void
  ) {
    guard workspace != nil || !mountedWorkspaces.isEmpty else {
      Task { @MainActor in onMainThreadCompletion(0) }
      return
    }
    let bridge = self
    Task.detached(priority: .utility) {
      let count = bridge.drainAndIngestIntoHost(
        nil,
        workspace: workspace,
        resolveWorkspace: mountedWorkspaces.isEmpty ? nil : { wsId in mountedWorkspaces[wsId] },
        shellIngest: shellIngest
      )
      await onMainThreadCompletion(count)
    }
  }

  /// Atomically ingests pending `ShareInbox/<id>.json` items into their target local `workspace`
  /// SQLite (`blobs` + `updates` + `clocks` + `db$docProperties` + `share_ingest_receipts`).
  @discardableResult
  func drainAndIngestIntoHost(
    _ host: OpaquePointer?,
    workspace: WorkspaceStorageBridge?,
    resolveWorkspace: ((String) -> WorkspaceStorageBridge?)? = nil,
    docId overrideDocId: String? = nil,
    shellIngest: ShellIngest? = nil
  ) -> Int {
    guard workspace != nil || resolveWorkspace != nil else {
      return 0
    }
    lock.lock()
    if drainInFlight {
      lock.unlock()
      return 0
    }
    drainInFlight = true
    lock.unlock()
    defer {
      lock.lock()
      drainInFlight = false
      lock.unlock()
    }

    let fm = FileManager.default
    let decoder = Self.makeDecoder()
    guard let urls = try? fm.contentsOfDirectory(
      at: inboxDirectory,
      includingPropertiesForKeys: [.contentModificationDateKey],
      options: [.skipsHiddenFiles]
    ) else {
      return 0
    }
    let manifestUrls = urls
      .filter { $0.pathExtension.lowercased() == "json" }
      .sorted { $0.lastPathComponent < $1.lastPathComponent }

    var decodedEntries: [(url: URL, modDate: Date?, item: ShareInboxItem)] = []
    for url in manifestUrls {
      let modDate = (try? url.resourceValues(forKeys: [.contentModificationDateKey]))?
        .contentModificationDate
      let now = Date()
      lock.lock()
      let skipUnchangedFailure: Bool
      if let modDate, let record = failedManifestBackoff[url.path], record.modDate == modDate {
        skipUnchangedFailure = now.timeIntervalSince(record.failedAt) < Self.failureRetryCooldownSec
      } else {
        skipUnchangedFailure = false
      }
      lock.unlock()
      if skipUnchangedFailure {
        continue
      }
      guard let data = try? Data(contentsOf: url) else {
        continue
      }
      guard let schemaVersion = Self.peekSchemaVersion(from: data) else {
        quarantineManifest(at: url)
        continue
      }
      if schemaVersion > ShareInboxItem.currentSchemaVersion {
        continue
      }
      guard let item = try? decoder.decode(ShareInboxItem.self, from: data) else {
        quarantineManifest(at: url)
        continue
      }
      decodedEntries.append((url, modDate, item))
    }

    decodedEntries.sort { $0.item.createdAt < $1.item.createdAt }

    var newlyIngested = 0

    for entry in decodedEntries {
      let item = entry.item
      if item.result != nil {
        cleanupConsumedItem(manifestUrl: entry.url, item: item)
        continue
      }

      let targetWorkspace: WorkspaceStorageBridge?
      if let target = item.target {
        let flavour = target.workspaceFlavour.trimmingCharacters(in: .whitespacesAndNewlines)
        if !flavour.isEmpty && flavour != "local" {
          continue
        }
        let requestedId = target.workspaceId.trimmingCharacters(in: .whitespacesAndNewlines)
        if requestedId.isEmpty {
          targetWorkspace = workspace
        } else if let resolved = resolveWorkspace?(requestedId) {
          targetWorkspace = resolved
        } else if let workspace, workspace.spaceId == requestedId {
          targetWorkspace = workspace
        } else {
          continue
        }
      } else {
        targetWorkspace = workspace
      }
      guard let targetWorkspace else {
        continue
      }

      let targetDocId = (overrideDocId?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap {
        $0.isEmpty ? nil : $0
      } ?? item.documentId

      var blobBuffer = Data()
      var attachmentSpecs: [ShareIngestAttachmentSpecPayload] = []
      var attachmentsValid = true

      for att in item.attachments {
        guard
          !att.fileName.isEmpty,
          att.fileName == (att.fileName as NSString).lastPathComponent,
          att.fileName != ".",
          att.fileName != "..",
          att.relativePath == "\(item.id)/\(att.fileName)",
          let attUrl = safeAttachmentURL(relativePath: att.relativePath),
          let values = try? attUrl.resourceValues(
            forKeys: [.isRegularFileKey, .isSymbolicLinkKey, .fileSizeKey]
          ),
          values.isSymbolicLink != true,
          values.isRegularFile == true,
          let fileSize = values.fileSize,
          fileSize > 0,
          fileSize <= Self.maxShareAttachmentBytes,
          blobBuffer.count + fileSize <= Self.maxShareAttachmentBytes,
          let bytes = try? Data(contentsOf: attUrl),
          !bytes.isEmpty,
          bytes.count <= Self.maxShareAttachmentBytes,
          blobBuffer.count + bytes.count <= Self.maxShareAttachmentBytes
        else {
          attachmentsValid = false
          break
        }
        let offset = blobBuffer.count
        blobBuffer.append(bytes)
        let blobKey = Self.sha256Base64Url(bytes)
        attachmentSpecs.append(
          ShareIngestAttachmentSpecPayload(
            blob_key: blobKey,
            file_name: att.fileName,
            mime_type: att.mimeType,
            byte_offset: offset,
            byte_len: bytes.count
          )
        )
      }

      if !attachmentsValid {
        quarantineManifest(at: entry.url)
        continue
      }

      let textOrUrl: String
      let secondaryText: String
      switch item.content.kind {
      case .url:
        let rawUrl = (item.content.url ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard rawUrl.hasPrefix("https://") || rawUrl.hasPrefix("http://") else {
          quarantineManifest(at: entry.url)
          continue
        }
        textOrUrl = rawUrl
        secondaryText = (item.content.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
      case .text:
        let rawText = (item.content.text ?? item.previewText ?? "").trimmingCharacters(
          in: .whitespacesAndNewlines
        )
        guard !rawText.isEmpty else {
          quarantineManifest(at: entry.url)
          continue
        }
        textOrUrl = rawText
        secondaryText = (item.content.url ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
      case .image, .pdf:
        guard !attachmentSpecs.isEmpty else {
          quarantineManifest(at: entry.url)
          continue
        }
        textOrUrl = (item.content.url ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        secondaryText = (item.content.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
      }

      let request = ShareIngestRequestPayload(
        share_id: item.id,
        import_attempt_id: item.importAttemptId,
        doc_id: targetDocId,
        kind: item.content.kind.rawValue,
        title: item.title,
        text_or_url: textOrUrl,
        secondary_text: secondaryText,
        tag_ids: item.target?.tagIds ?? [],
        collection_id: item.target?.collectionId,
        attachments: attachmentSpecs,
        client_id: UInt64(UInt32.random(in: 1...UInt32.max)),
        now_ms: Int64(Date().timeIntervalSince1970 * 1000.0)
      )
      let outcomeJson: String? = (try? JSONEncoder().encode(request)).flatMap { reqData in
        let reqJson = String(decoding: reqData, as: UTF8.self)
        if let shellIngest {
          return shellIngest(targetWorkspace.spaceId, reqJson, blobBuffer)
        }
        return targetWorkspace.ingestShareItem(requestJson: reqJson, blobBytes: blobBuffer)
      }
      guard let outcomeJson,
        let outcomeData = outcomeJson.data(using: .utf8),
        let outcome = try? JSONDecoder().decode(ShareIngestOutcomePayload.self, from: outcomeData)
      else {
        if let modDate = entry.modDate {
          lock.lock()
          failedManifestBackoff[entry.url.path] = (modDate: modDate, failedAt: Date())
          lock.unlock()
        }
        continue
      }

      if !outcome.already_committed {
        newlyIngested += 1
      }

      // The shell returns its receipt only after the detached SQLite transaction commits.
      let checkpointOk = checkpointHook?(targetWorkspace)
        ?? (shellIngest != nil || targetWorkspace.checkpointPassive())
      guard checkpointOk else {
        continue
      }

      cleanupConsumedItem(manifestUrl: entry.url, item: item)
    }

    if let host, newlyIngested > 0 {
      affine_ios_host_request_frame(host)
    }

    return newlyIngested
  }
}
