import Foundation
import UIKit

enum ExportOutcome: Int32 {
  case failed = 0
  case completed = 1
  case dismissed = 2
}

private enum DocumentExportError: Error {
  case invalidPayload
  case emptyDocument
  case cannotCreatePDF
  case cancelled
}

struct DocumentExportRequest: Sendable {
  let generation: UInt64
  let filename: String
  let content: Data
  let originalMime: String?

  var needsPrint: Bool {
    originalMime == nil && (filename as NSString).pathExtension == "pdf"
  }

  init?(wire: Data) {
    guard wire.count > 9 else { return nil }
    let generation = wire.prefix(8).reduce(UInt64(0)) { ($0 << 8) | UInt64($1) }
    var offset = wire.startIndex + 8
    func readString() -> String? {
      guard offset < wire.endIndex else { return nil }
      let count = Int(wire[offset])
      offset += 1
      guard count > 0, offset + count < wire.endIndex else { return nil }
      defer { offset += count }
      return String(data: wire[offset..<(offset + count)], encoding: .utf8)
    }
    let original = wire[offset] == 0
    if original {
      guard generation > 0 else { return nil }
      offset += 1
      guard let mime = readString(), mime.contains("/") else { return nil }
      originalMime = mime
    } else {
      originalMime = nil
    }
    // Validate original names in prepare so a rejected name completes the pending save.
    guard let filename = readString(), original || DocumentExportFiles.isValid(filename)
    else { return nil }
    self.generation = generation
    self.filename = filename
    content = Data(wire[offset...])
  }
}

enum DocumentExportFiles {
  static let ttl: TimeInterval = 24 * 60 * 60
  static var root: URL {
    FileManager.default.temporaryDirectory.appendingPathComponent("affine-exports", isDirectory: true)
  }

  static func isValid(_ filename: String, original: Bool = false) -> Bool {
    let separators = CharacterSet(charactersIn: "/\\:")
    guard !filename.isEmpty, filename.utf8.count <= (original ? 255 : 124),
      !filename.hasPrefix("."), !filename.contains(".."), filename.rangeOfCharacter(from: separators) == nil
    else { return false }
    if original {
      // Match Rust's control and bidi checks without rejecting emoji joiners.
      return filename.unicodeScalars.allSatisfy {
        $0.properties.generalCategory != .control &&
          !(0x202A...0x202E).contains($0.value) && !(0x2066...0x2069).contains($0.value)
      }
    }
    return filename.rangeOfCharacter(from: .controlCharacters) == nil &&
      ["md", "pdf", "png"].contains((filename as NSString).pathExtension)
  }

  static func clean(in root: URL, now: Date) {
    let fm = FileManager.default
    let keys: Set<URLResourceKey> = [.contentModificationDateKey, .isDirectoryKey, .isSymbolicLinkKey]
    guard let rootValues = try? root.resourceValues(forKeys: keys),
      rootValues.isDirectory == true, rootValues.isSymbolicLink == false,
      let dirs = try? fm.contentsOfDirectory(at: root, includingPropertiesForKeys: Array(keys))
    else { return }
    for dir in dirs {
      guard UUID(uuidString: dir.lastPathComponent) != nil,
        let values = try? dir.resourceValues(forKeys: keys),
        values.isDirectory == true, values.isSymbolicLink == false,
        let changed = values.contentModificationDate, now.timeIntervalSince(changed) > ttl
      else { continue }
      try? fm.removeItem(at: dir)
    }
  }

  static func prepare(_ request: DocumentExportRequest) throws -> URL {
    guard isValid(request.filename, original: request.originalMime != nil) else { throw DocumentExportError.invalidPayload }
    let fm = FileManager.default
    clean(in: root, now: Date())
    try fm.createDirectory(at: root, withIntermediateDirectories: true)
    let values = try root.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
    guard values.isDirectory == true, values.isSymbolicLink == false else {
      throw DocumentExportError.invalidPayload
    }
    let dir = root.appendingPathComponent(UUID().uuidString, isDirectory: true)
    try fm.createDirectory(at: dir, withIntermediateDirectories: false)
    let file = dir.appendingPathComponent(request.filename, isDirectory: false)
    do {
      if !request.needsPrint {
        try request.content.write(to: file, options: .atomic)
      }
    } catch {
      discard(file)
      throw error
    }
    return file
  }

  static func refresh(_ file: URL) throws {
    try FileManager.default.setAttributes(
      [.modificationDate: Date()],
      ofItemAtPath: file.deletingLastPathComponent().path
    )
  }

  static func discard(_ file: URL) {
    try? FileManager.default.removeItem(at: file.deletingLastPathComponent())
  }
}

private struct DocumentPrintPayload: Decodable {
  struct Paragraph: Decodable {
    let kind: String
    let text: String
  }

  let paragraphs: [Paragraph]

  static func html(from input: Data) throws -> String {
    let document = try JSONDecoder().decode(Self.self, from: input)
    guard !document.paragraphs.isEmpty else { throw DocumentExportError.emptyDocument }
    var html = """
      <!doctype html><html><head><meta charset="utf-8"><style>
      body { color: #111; font: 12pt -apple-system, sans-serif; }
      p { white-space: pre-wrap; overflow-wrap: anywhere; margin: 0 0 9pt; }
      .title { font-weight: bold; font-size: 24pt; }
      .heading { font-weight: bold; font-size: 17pt; }
      .quote { font-style: italic; padding-inline-start: 12pt; border-inline-start: 1pt solid #aaa; }
      .code, .table { font: 10pt monospace; }
      .list { margin-bottom: 3pt; }
      </style></head><body>
      """
    for paragraph in document.paragraphs {
      let cssClass: String
      switch paragraph.kind {
      case "title", "heading", "quote", "code", "list", "table": cssClass = paragraph.kind
      default: cssClass = "body"
      }
      let escaped = paragraph.text
        .replacingOccurrences(of: "&", with: "&amp;")
        .replacingOccurrences(of: "<", with: "&lt;")
        .replacingOccurrences(of: ">", with: "&gt;")
      html += "<p dir=\"auto\" class=\"\(cssClass)\">\(escaped)</p>"
    }
    return html + "</body></html>"
  }
}

@MainActor
private final class A4PrintRenderer: UIPrintPageRenderer {
  override var paperRect: CGRect { CGRect(x: 0, y: 0, width: 595, height: 842) }
  override var printableRect: CGRect { paperRect.insetBy(dx: 42, dy: 42) }
}

@MainActor
enum DocumentExportPDF {
  static func write(
    _ content: Data,
    to url: URL,
    isCurrent: () -> Bool
  ) async throws {
    let markup = try await Task.detached(priority: .userInitiated) {
      try DocumentPrintPayload.html(from: content)
    }.value
    guard isCurrent() else { throw DocumentExportError.cancelled }
    let renderer = A4PrintRenderer()
    let formatter = UIMarkupTextPrintFormatter(markupText: markup)
    renderer.addPrintFormatter(formatter, startingAtPageAt: 0)
    let pages = renderer.numberOfPages
    guard pages > 0 else { throw DocumentExportError.cannotCreatePDF }
    renderer.prepare(forDrawingPages: NSRange(location: 0, length: pages))

    var bounds = renderer.paperRect
    guard let pdf = CGContext(url as CFURL, mediaBox: &bounds, nil) else {
      throw DocumentExportError.cannotCreatePDF
    }
    defer { pdf.closePDF() }
    for index in 0..<pages {
      guard isCurrent() else { throw DocumentExportError.cancelled }
      pdf.beginPDFPage(nil)
      pdf.saveGState()
      pdf.translateBy(x: 0, y: bounds.height)
      pdf.scaleBy(x: 1, y: -1)
      UIGraphicsPushContext(pdf)
      renderer.drawPage(at: index, in: renderer.printableRect)
      UIGraphicsPopContext()
      pdf.restoreGState()
      pdf.endPDFPage()
      await Task.yield()
    }
  }
}

// The activity holds the reply until completion. If UIKit refuses the presentation,
// releasing the activity also releases the file and ends the pending request.
@MainActor
private final class OriginalShare {
  private var reply: (@MainActor (ExportOutcome) -> Void)?

  init(reply: @escaping @MainActor (ExportOutcome) -> Void) {
    self.reply = reply
  }

  func finish(_ error: Error?) {
    guard let reply else { return }
    self.reply = nil
    if let error, (error as? CocoaError)?.code != .userCancelled {
      reply(.failed)
    } else {
      reply(.dismissed)
    }
  }

  deinit {
    if let reply {
      Task { @MainActor in reply(.failed) }
    }
  }
}

@MainActor
enum NativeDocumentExport {
  static func clean() {
    Task.detached(priority: .utility) {
      DocumentExportFiles.clean(in: DocumentExportFiles.root, now: Date())
    }
  }

  static func shareController(for file: URL, in view: UIView) -> UIActivityViewController {
    let controller = UIActivityViewController(activityItems: [file], applicationActivities: nil)
    if let popover = controller.popoverPresentationController {
      popover.sourceView = view
      popover.sourceRect = CGRect(x: view.bounds.midX, y: view.bounds.midY, width: 1, height: 1)
      popover.permittedArrowDirections = []
    }
    return controller
  }

  static func submit(
    _ request: DocumentExportRequest,
    presenter: UIViewController,
    isCurrent: @escaping (UInt64) -> Bool,
    finish: @escaping (UInt64, ExportOutcome) -> Void
  ) {
    Task { [weak presenter] in
      var prepared: URL?
      do {
        let file = try await Task.detached(priority: .userInitiated) {
          try DocumentExportFiles.prepare(request)
        }.value
        prepared = file
        if request.needsPrint {
          try await DocumentExportPDF.write(request.content, to: file) {
            isCurrent(request.generation)
          }
        }
        guard isCurrent(request.generation) else { throw DocumentExportError.cancelled }
        guard let presenter, let source = presenter.viewIfLoaded, let window = source.window,
          window.windowScene?.activationState == .foregroundActive,
          presenter.presentedViewController == nil
        else { throw DocumentExportError.cancelled }
        try DocumentExportFiles.refresh(file)
        let controller = shareController(for: file, in: source)
        if request.originalMime == nil {
          presenter.present(controller, animated: true)
          finish(request.generation, .completed)
          return
        }
        guard !presenter.isBeingDismissed, !presenter.isBeingPresented else {
          throw DocumentExportError.cancelled
        }
        let generation = request.generation
        let share = OriginalShare { outcome in
          Task.detached(priority: .utility) { DocumentExportFiles.discard(file) }
          if isCurrent(generation) { finish(generation, outcome) }
        }
        controller.completionWithItemsHandler = { _, _, _, error in
          share.finish(error)
        }
        presenter.present(controller, animated: true)
      } catch {
        if let prepared {
          Task.detached(priority: .utility) { DocumentExportFiles.discard(prepared) }
        }
        if isCurrent(request.generation) { finish(request.generation, .failed) }
      }
    }
  }
}
