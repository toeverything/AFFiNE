import Capacitor
import Foundation
import UIKit
import UniformTypeIdentifiers

/// Saves files the web layer hands over. WKWebView ignores `<a download>`,
/// so the file is staged in a temporary directory in base64 chunks and then
/// offered through the share sheet, which includes "Save to Files".
@objc(FileSaverPlugin)
public class FileSaverPlugin: CAPPlugin, CAPBridgedPlugin {
  public let identifier = "FileSaverPlugin"
  public let jsName = "FileSaver"
  public let pluginMethods: [CAPPluginMethod] = [
    CAPPluginMethod(name: "begin", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "append", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "save", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "discard", returnType: CAPPluginReturnPromise),
  ]

  /// Serializes all access to `stagedFiles` and the staging directory.
  private let queue = DispatchQueue(label: "app.affine.pro.file-saver")
  private var stagedFiles: [String: URL] = [:]

  private static var stagingRoot: URL {
    FileManager.default.temporaryDirectory
      .appendingPathComponent("file-saver", isDirectory: true)
  }

  @objc func begin(_ call: CAPPluginCall) {
    queue.async {
      do {
        // Nothing is in flight, so anything left here was abandoned.
        if self.stagedFiles.isEmpty {
          try? FileManager.default.removeItem(at: Self.stagingRoot)
        }

        let id = UUID().uuidString
        let directory = Self.stagingRoot.appendingPathComponent(id, isDirectory: true)
        try FileManager.default.createDirectory(
          at: directory,
          withIntermediateDirectories: true
        )
        let fileName = Self.fileName(
          call.getString("name"),
          mimeType: call.getString("mimeType")
        )
        let url = directory.appendingPathComponent(fileName, isDirectory: false)
        guard FileManager.default.createFile(atPath: url.path, contents: nil) else {
          throw Self.error("Failed to create the file.")
        }

        self.stagedFiles[id] = url
        call.resolve(["id": id])
      } catch {
        call.reject("Failed to prepare the file.", nil, error)
      }
    }
  }

  @objc func append(_ call: CAPPluginCall) {
    queue.async {
      guard let id = call.getString("id"), let url = self.stagedFiles[id] else {
        call.reject("Unknown file.")
        return
      }
      guard let base64 = call.getString("data"),
            let data = Data(base64Encoded: base64)
      else {
        call.reject("Invalid file data.")
        return
      }

      do {
        let handle = try FileHandle(forWritingTo: url)
        defer { try? handle.close() }
        try handle.seekToEnd()
        try handle.write(contentsOf: data)
        call.resolve()
      } catch {
        call.reject("Failed to write the file.", nil, error)
      }
    }
  }

  @objc func save(_ call: CAPPluginCall) {
    queue.async {
      // The entry stays until the sheet is done, so a concurrent `begin`
      // does not clear the file that is being shared.
      guard let id = call.getString("id"), let url = self.stagedFiles[id] else {
        call.reject("Unknown file.")
        return
      }

      DispatchQueue.main.async {
        // UIKit refuses to present over a controller that is still being
        // dismissed, and the completion handler would then never run.
        guard let presenter = self.topViewController(),
              presenter.presentedViewController == nil
        else {
          self.removeStagedFile(id: id)
          call.reject("No view controller available to present the share sheet.")
          return
        }

        let activity = UIActivityViewController(
          activityItems: [url],
          applicationActivities: nil
        )
        var finished = false
        activity.completionWithItemsHandler = { [weak self] _, completed, _, _ in
          guard !finished else { return }
          finished = true
          self?.removeStagedFile(id: id)
          call.resolve(["saved": completed])
        }
        // iPad presents the share sheet as a popover, which needs an anchor.
        if let popover = activity.popoverPresentationController {
          popover.sourceView = presenter.view
          popover.sourceRect = CGRect(
            x: presenter.view.bounds.midX,
            y: presenter.view.bounds.midY,
            width: 0,
            height: 0
          )
          popover.permittedArrowDirections = []
        }
        presenter.present(activity, animated: true)
      }
    }
  }

  @objc func discard(_ call: CAPPluginCall) {
    if let id = call.getString("id") {
      removeStagedFile(id: id)
    }
    call.resolve()
  }

  private func topViewController() -> UIViewController? {
    var controller = bridge?.viewController
    while let presented = controller?.presentedViewController, !presented.isBeingDismissed {
      controller = presented
    }
    return controller
  }

  private func removeStagedFile(id: String) {
    queue.async {
      if let url = self.stagedFiles.removeValue(forKey: id) {
        try? FileManager.default.removeItem(at: url.deletingLastPathComponent())
      }
    }
  }

  /// Keeps only the last path component and adds an extension for the MIME
  /// type when the name has none, so the receiving app recognises the file.
  static func fileName(_ name: String?, mimeType: String?) -> String {
    let base = (name ?? "")
      .components(separatedBy: CharacterSet(charactersIn: "/\\:\0"))
      .joined(separator: "_")
      .trimmingCharacters(in: .whitespacesAndNewlines)
    var fileName = base.isEmpty || base == "." || base == ".." ? "file" : base
    if (fileName as NSString).pathExtension.isEmpty,
       let mimeType,
       let ext = UTType(mimeType: mimeType)?.preferredFilenameExtension
    {
      fileName += ".\(ext)"
    }
    return fileName
  }

  private static func error(_ message: String) -> NSError {
    NSError(
      domain: "FileSaverPlugin",
      code: 1,
      userInfo: [NSLocalizedDescriptionKey: message]
    )
  }
}
