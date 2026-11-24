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
    try await testPrintAndShare(in: root)
    print("PASS: export TTL, unsafe names, multi-page PDF text, and share popover anchor")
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
