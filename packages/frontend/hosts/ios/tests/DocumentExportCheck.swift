import Foundation
import PDFKit
import UIKit

@main
struct DocumentExportCheck {
  @MainActor
  static func main() async throws {
    let fm = FileManager.default
    let root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
    try fm.createDirectory(at: root, withIntermediateDirectories: false)
    defer { try? fm.removeItem(at: root) }
    try testTemporaryFiles(in: root)
    try await testOriginalFiles()
    try await testPrintAndShare(in: root)
    print("PASS: original bytes, unavailable presenter, export TTL, unsafe names, multi-page PDF text, and share popover anchor")
  }

  @MainActor
  static func testOriginalFiles() async throws {
    let content = Data([0x25, 0x50, 0x44, 0x46, 0, 255])
    let cases = [
      ("../file", "text/plain", false), ("a\u{0000}b", "text/plain", false),
      ("👩‍💻.png", "image/png", true), ("原件.pdf", "application/pdf", true),
      ("示例.txt", "text/plain", true), ("照片.jpg", "image/jpeg", true),
    ]
    var replies: [UInt64] = []
    for (index, (name, mime, valid)) in cases.enumerated() {
      let id = UInt64(index + 1)
      var wire = Data([0, 0, 0, 0, 0, 0, 0, UInt8(id), 0, UInt8(mime.utf8.count)])
      wire.append(contentsOf: mime.utf8)
      wire.append(UInt8(name.utf8.count))
      wire.append(contentsOf: name.utf8)
      precondition(DocumentExportRequest(wire: wire) == nil)
      wire.append(content)
      wire[7] = 0
      precondition(DocumentExportRequest(wire: wire) == nil)
      wire[7] = UInt8(id)
      guard let request = DocumentExportRequest(wire: wire) else { preconditionFailure("Missing original") }
      precondition(request.generation == id && request.originalMime == mime && !request.needsPrint)
      let root = DocumentExportFiles.root.path
      let before = valid ? nil : FileManager.default.subpaths(atPath: root)?.sorted()
      if valid {
        let file = try DocumentExportFiles.prepare(request)
        defer { DocumentExportFiles.discard(file) }
        let saved = try Data(contentsOf: file)
        precondition(file.lastPathComponent.utf8.elementsEqual(name.utf8) && saved == content)
      } else {
        precondition((try? DocumentExportFiles.prepare(request)) == nil)
      }
      let result: ExportOutcome = await withCheckedContinuation { reply in
        NativeDocumentExport.submit(request, presenter: UIViewController(), isCurrent: { $0 == id }) {
          generation, outcome in
          precondition(generation == id)
          replies.append(generation)
          reply.resume(returning: outcome)
        }
      }
      precondition(result == .failed && replies.count == index + 1)
      if !valid { precondition(FileManager.default.subpaths(atPath: root)?.sorted() == before) }
      print("Original \(id) \(name.debugDescription) valid=\(valid) outcome=\(result) replies=\(replies.count)")
    }
    for name in ["", "..", "../file", "/tmp/file", "a:b", "a\\b", ".hidden", "a\u{0000}b", "a\u{202E}b"] {
      precondition(!DocumentExportFiles.isValid(name, original: true))
    }
  }

  static func testTemporaryFiles(in root: URL) throws {
    let now = Date(timeIntervalSince1970: 1_800_000_000)
    for (age, remains) in [(DocumentExportFiles.ttl + 1, false), (DocumentExportFiles.ttl - 1, true)] {
      let dir = root.appendingPathComponent(UUID().uuidString, isDirectory: true)
      try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false)
      let file = dir.appendingPathComponent("notes.md")
      try Data("notes".utf8).write(to: file)
      try FileManager.default.setAttributes([.modificationDate: now.addingTimeInterval(-age)], ofItemAtPath: dir.path)
      DocumentExportFiles.clean(in: root, now: now)
      precondition(FileManager.default.fileExists(atPath: file.path) == remains)
    }
    for name in ["../secret.md", "a/b.md", "a\\b.pdf", ".hidden.md", "a\u{0000}.png", "wrong.exe"] {
      precondition(!DocumentExportFiles.isValid(name))
    }
    precondition(DocumentExportFiles.isValid("笔记.md"))
  }

  @MainActor
  static func testPrintAndShare(in root: URL) async throws {
    let file = root.appendingPathComponent("print.pdf")
    var paragraphs = [["kind": "title", "text": "Export check <plain> & readable"]]
    paragraphs += (1...180).map { ["kind": "body", "text": "Selectable line \($0)."] }
    let content = try JSONSerialization.data(withJSONObject: ["paragraphs": paragraphs])
    try await DocumentExportPDF.write(content, to: file, isCurrent: { true })
    guard let document = PDFDocument(url: file), let page = document.page(at: 0) else {
      preconditionFailure("Cannot open the export.")
    }
    precondition(document.pageCount > 1)
    precondition(page.bounds(for: .mediaBox).size == CGSize(width: 595, height: 842))
    precondition(document.string?.contains("Export check <plain> & readable") == true)
    precondition(document.string?.contains("Selectable line 180.") == true)
    let view = UIView(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    let share = NativeDocumentExport.shareController(for: file, in: view)
    if UIDevice.current.userInterfaceIdiom == .pad {
      guard let popover = share.popoverPresentationController else {
        preconditionFailure("iPad requires a share popover.")
      }
      precondition(popover.sourceView === view && popover.sourceRect == CGRect(x: 195, y: 422, width: 1, height: 1))
    }
  }
}
