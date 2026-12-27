import AVFoundation
import CoreFoundation
import CoreGraphics
import Foundation
import ImageIO
import Network
import PDFKit
import SQLite3
import UIKit
import WebKit

/// Monotonic smoke clock. Each log line shows the time since the first line
/// and the time since the previous line, then flushes stdout.
nonisolated(unsafe) private var smokeClockStart: TimeInterval?
nonisolated(unsafe) private var smokeClockLast: TimeInterval = 0

func smokeLog(_ message: String) {
  let now = ProcessInfo.processInfo.systemUptime
  let start = smokeClockStart ?? now
  if smokeClockStart == nil {
    smokeClockStart = now
    smokeClockLast = now
  }
  let sinceStartMs = Int(((now - start) * 1000).rounded())
  let elapsedMs = Int(((now - smokeClockLast) * 1000).rounded())
  smokeClockLast = now
  print("[t=\(sinceStartMs)ms elapsed_ms=\(elapsedMs)] \(message)")
  fflush(stdout)
}

func requireS3(_ condition: Bool, _ message: String) {
  if !condition {
    fputs("FAIL: \(message)\n", stderr)
    smokeLog("FAIL: \(message)")
    fflush(stderr)
    _exit(1)
  }
}

/// Build a valid 4-page PDF 1.4 document with exact quadrant colors:
/// - Page 0: Normal 200x300 MediaBox [0 0 200 300]
/// - Page 1: /Rotate 90 on 200x300 (displayed size 300x200)
/// - Page 2: Non-zero MediaBox origin [100 100 300 400] (size 200x300)
/// - Page 3: CropBox top-right quarter [100 150 200 300] (size 100x150, pure yellow)
func buildFourPageGeometryTestPdf() -> Data {
  func quadrantStream(originX: Int, originY: Int) -> String {
    let x0 = originX
    let x1 = originX + 100
    let y0 = originY
    let y1 = originY + 150
    // Bottom-left: Red, Bottom-right: Green, Top-left: Blue, Top-right: Yellow
    return """
      1 0 0 rg \(x0) \(y0) 100 150 re f
      0 1 0 rg \(x1) \(y0) 100 150 re f
      0 0 1 rg \(x0) \(y1) 100 150 re f
      1 1 0 rg \(x1) \(y1) 100 150 re f
      """
  }

  let s0 = quadrantStream(originX: 0, originY: 0)
  let s1 = quadrantStream(originX: 0, originY: 0)
  let s2 = quadrantStream(originX: 100, originY: 100)
  let s3 = quadrantStream(originX: 0, originY: 0)

  let objects: [String] = [
    "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
    "2 0 obj\n<< /Type /Pages /Kids [3 0 R 5 0 R 7 0 R 9 0 R] /Count 4 >>\nendobj\n",
    "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R >>\nendobj\n",
    "4 0 obj\n<< /Length \(s0.utf8.count) >>\nstream\n\(s0)\nendstream\nendobj\n",
    "5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Rotate 90 /Contents 6 0 R >>\nendobj\n",
    "6 0 obj\n<< /Length \(s1.utf8.count) >>\nstream\n\(s1)\nendstream\nendobj\n",
    "7 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [100 100 300 400] /Contents 8 0 R >>\nendobj\n",
    "8 0 obj\n<< /Length \(s2.utf8.count) >>\nstream\n\(s2)\nendstream\nendobj\n",
    "9 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /CropBox [100 150 200 300] /Contents 10 0 R >>\nendobj\n",
    "10 0 obj\n<< /Length \(s3.utf8.count) >>\nstream\n\(s3)\nendstream\nendobj\n",
  ]

  var pdf = "%PDF-1.4\n"
  var offsets: [Int] = [0]
  for obj in objects {
    offsets.append(pdf.utf8.count)
    pdf += obj
  }
  let xrefStart = pdf.utf8.count
  pdf += "xref\n0 \(objects.count + 1)\n"
  pdf += "0000000000 65535 f \n"
  for off in offsets.dropFirst() {
    pdf += String(format: "%010d 00000 n \n", off)
  }
  pdf += "trailer\n<< /Size \(objects.count + 1) /Root 1 0 R >>\nstartxref\n\(xrefStart)\n%%EOF\n"
  return Data(pdf.utf8)
}

func pixelAt(_ rgba: Data, width: Int, x: Int, y: Int) -> (UInt8, UInt8, UInt8, UInt8) {
  let base = (y * width + x) * 4
  return rgba.withUnsafeBytes { raw in
    let bytes = raw.bindMemory(to: UInt8.self)
    return (bytes[base], bytes[base + 1], bytes[base + 2], bytes[base + 3])
  }
}

func assertColor(_ px: (UInt8, UInt8, UInt8, UInt8), r: Bool, g: Bool, b: Bool, _ label: String) {
  let okR = r ? px.0 > 200 : px.0 < 55
  let okG = g ? px.1 > 200 : px.1 < 55
  let okB = b ? px.2 > 200 : px.2 < 55
  requireS3(okR && okG && okB && px.3 == 255, "\(label): unexpected RGBA \(px)")
}

/// Keeps one neutral WKWebView alive in a hidden non-key window so the WebContent XPC
/// process stays warm across the legacy storage probe steps without touching capacitor://localhost.
@MainActor
private final class WebViewWarmupHelper: NSObject, WKNavigationDelegate {
  private struct WarmupError: Error, CustomStringConvertible {
    let description: String
  }

  private var warmupWindow: UIWindow?
  private var webView: WKWebView?
  private var continuation: CheckedContinuation<Void, Error>?
  private var cancelTimeout: (() -> Void)?
  private var startedAt: TimeInterval = 0

  init(hostWindow: UIWindow) {
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 1, height: 1))
    window.windowScene = hostWindow.windowScene
    window.rootViewController = UIViewController()
    window.alpha = 0.01
    window.isUserInteractionEnabled = false
    window.isHidden = false
    self.warmupWindow = window
    super.init()
  }

  func warmUp(timeoutSeconds: TimeInterval = 60.0) async throws {
    guard let warmupWindow else {
      throw WarmupError(description: "WKWebView warmup failed after 0ms: window is released")
    }
    startedAt = ProcessInfo.processInfo.systemUptime
    let configuration = WKWebViewConfiguration()
    configuration.websiteDataStore = .default()
    let view = WKWebView(frame: CGRect(x: 0, y: 0, width: 1, height: 1), configuration: configuration)
    view.alpha = 0.0
    view.isUserInteractionEnabled = false
    view.accessibilityElementsHidden = true
    view.navigationDelegate = self
    warmupWindow.addSubview(view)
    self.webView = view

    try await runStep(timeoutSeconds: timeoutSeconds, phase: "navigation") {
      view.loadHTMLString("<!doctype html><html><body></body></html>", baseURL: nil)
    }
    let remaining = max(1.0, timeoutSeconds - (ProcessInfo.processInfo.systemUptime - startedAt))
    try await runStep(timeoutSeconds: remaining, phase: "evaluateJavaScript") {
      Task { @MainActor [weak self, weak view] in
        guard let self, let view else { return }
        do {
          let result = try await view.evaluateJavaScript("1")
          guard (result as? NSNumber)?.intValue == 1 else {
            self.resolve(.failure(WarmupError(description: "unexpected JS result \(String(describing: result))")))
            return
          }
          self.resolve(.success(()))
        } catch {
          self.resolve(.failure(error))
        }
      }
    }
    smokeLog("iOS smoke [7/12]: WKWebView warmup ready in \(elapsedMs())ms")
  }

  func tearDown() {
    resolve(.failure(WarmupError(description: "WKWebView warmup stopped after \(elapsedMs())ms")))
    webView?.stopLoading()
    webView?.navigationDelegate = nil
    webView?.removeFromSuperview()
    webView = nil
    warmupWindow?.isHidden = true
    warmupWindow?.rootViewController = nil
    warmupWindow = nil
  }

  private func elapsedMs() -> Int {
    startedAt > 0 ? Int(((ProcessInfo.processInfo.systemUptime - startedAt) * 1000).rounded()) : 0
  }

  private func runStep(timeoutSeconds: TimeInterval, phase: String, start: () -> Void) async throws {
    do {
      try await withCheckedThrowingContinuation { continuation in
        self.continuation = continuation
        let task = Task { @MainActor [weak self] in
          try? await Task.sleep(nanoseconds: UInt64(max(0.1, timeoutSeconds) * 1_000_000_000))
          guard !Task.isCancelled, let self else { return }
          self.resolve(.failure(WarmupError(description: "timed out during \(phase)")))
        }
        cancelTimeout = { task.cancel() }
        start()
      }
    } catch {
      throw WarmupError(description: "WKWebView warmup failed during \(phase) after \(elapsedMs())ms: \(error)")
    }
  }

  private func resolve(_ result: Result<Void, Error>) {
    guard let pending = continuation else { return }
    continuation = nil
    cancelTimeout?()
    cancelTimeout = nil
    pending.resume(with: result)
  }

  func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
    resolve(.success(()))
  }

  func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
    resolve(.failure(error))
  }

  func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
    resolve(.failure(error))
  }

  func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
    resolve(.failure(WarmupError(description: "WebContent process terminated")))
  }
}

@main
struct IosHostS3SmokeTest {
  @MainActor
  static func main() {
    DispatchQueue.main.async {
      Task { @MainActor in
        await runSmokeTests()
      }
    }
    CFRunLoopRun()
    requireS3(false, "The main run loop stopped before the smoke tests ended")
  }

  @MainActor
  private static func testControllerRetriesShellMountAfterClosingBootstrapStore() throws {
    let directory = FileManager.default.temporaryDirectory
      .appendingPathComponent("bootstrap-shell-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: directory) }
    let workspaceID = try prepareLocalWorkspace(directory)
    let key = "affine-local-workspace"
    let bootstrap = HostBootstrapCoordinator(documentsDirectory: directory)
    _ = try bootstrap.applySnapshot(LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost",
      length: 1,
      keys: [key],
      entries: [key: "[\"\(workspaceID)\"]"],
      idbAccessCount: 0
    ))
    guard let probe = bootstrap.workspace(id: workspaceID) else {
      requireS3(false, "The allowlist must open the bootstrap workspace")
      return
    }
    requireS3(probe.checkpointPassive(), "The bootstrap workspace must start open")

    var emptyRosterCalls = 0
    var calls = 0
    var mountReady = false
    var mounted = false
    let controller = MetalHostViewController(bootstrapCoordinator: bootstrap) { handle, _, ids, now in
      if String(cString: ids) == "[]" {
        emptyRosterCalls += 1
        return directory.path.withCString { base in
          affine_ios_host_shell_mount_workspaces(handle, base, ids, now)
        }
      }
      calls += 1
      requireS3(!probe.checkpointPassive(), "Each shell attempt must start with its probe closed")
      guard mountReady else { return false }
      mounted = directory.path.withCString { base in
        affine_ios_host_shell_mount_workspaces(handle, base, ids, now)
      }
      return mounted
    }
    controller.loadViewIfNeeded()
    controller.retryBootstrapIfNeeded()
    requireS3(calls == 1 && !mounted, "The initial shell mount must fail once")

    mountReady = true
    controller.retryBootstrapIfNeeded()
    requireS3(calls == 2 && mounted, "The same controller must mount on its second attempt")
    controller.retryBootstrapIfNeeded()
    requireS3(emptyRosterCalls == 1, "The host must deliver the empty roster once")
    requireS3(calls == 2 && !probe.checkpointPassive(), "A successful mount must keep the probe closed")
    smokeLog("PASS: controller retries shell mount with its bootstrap store closed")
  }

  private static func prepareLocalWorkspace(_ base: URL) throws -> String {
    let id = UUID().uuidString.lowercased()
    let page = base.path.withCString { dir in
      id.withCString { affine_ios_host_prepare_first_workspace(dir, $0, 1_764_000_000_000) }
    }
    guard let page else { throw HostBootstrapError.firstWorkspacePreparationFailed }
    affine_ios_string_free(page)
    return id
  }

  @MainActor
  private static func testFirstLocalWorkspaceRequiresTrustedEmptyStateAndResumesReservation() throws {
    let root = FileManager.default.temporaryDirectory.appendingPathComponent("first-workspace-\(UUID())")
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: root) }
    let key = LegacyLocalStorageProbe.localWorkspaceKey
    func snapshot(_ entries: [String: String] = [:]) -> LegacyLocalStorageSnapshot {
      LegacyLocalStorageSnapshot(
        origin: "capacitor://localhost", length: entries.count,
        keys: entries.keys.sorted(), entries: entries, idbAccessCount: 0
      )
    }
    func createDirectory(_ label: String) throws -> URL {
      let directory = root.appendingPathComponent(label)
      try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
      return directory
    }
    for (label, legacy, cloudIsClear) in [
      ("explicit-empty", snapshot([key: "[]"]), true),
      ("corrupt-allowlist", snapshot([key: "{"]), true),
      ("cloud-unresolved", snapshot(), false),
      ("old-directory", snapshot(), true),
    ] {
      let directory = try createDirectory(label)
      if label == "old-directory" {
        try FileManager.default.createDirectory(
          at: directory.appendingPathComponent("workspaces"), withIntermediateDirectories: false
        )
      }
      let before = try FileManager.default.contentsOfDirectory(atPath: directory.path)
      let coordinator = HostBootstrapCoordinator(documentsDirectory: directory)
      _ = try coordinator.applySnapshot(legacy)
      try coordinator.createFirstLocalWorkspaceIfNeeded(nowMs: 10, cloudIsClear: cloudIsClear)
      let after = try FileManager.default.contentsOfDirectory(atPath: directory.path)
      requireS3(coordinator.allowlistedLocalIds.isEmpty && before == after, "\(label) must create nothing")
    }

    let directory = try createDirectory("resume")
    let id = try prepareLocalWorkspace(directory)
    let roster = directory.appendingPathComponent("affine-local-workspaces.json")
    let reservation = try JSONSerialization.data(withJSONObject: ["preparing": ["_0": id]])
    try reservation.write(to: roster, options: .atomic)
    let resumed = HostBootstrapCoordinator(documentsDirectory: directory)
    _ = try resumed.applySnapshot(snapshot())
    try resumed.createFirstLocalWorkspaceIfNeeded(nowMs: 20, cloudIsClear: true)
    requireS3(resumed.allowlistedLocalIds == [id], "an interrupted seed must reuse its reserved ID")
    resumed.closeAll()
    let reopened = HostBootstrapCoordinator(documentsDirectory: directory)
    _ = try reopened.applySnapshot(snapshot())
    requireS3(reopened.allowlistedLocalIds == [id], "the native roster must reopen after an empty sentinel")
    reopened.closeAll()
    _ = try reopened.applySnapshot(snapshot([key: "[]"]))
    requireS3(reopened.allowlistedLocalIds.isEmpty, "explicit legacy empty takes precedence on this launch")
    smokeLog("PASS: first local workspace trusts the probe and resumes the same reserved ID")
  }

  @MainActor
  private static func runSmokeTests() async {
    do {
      smokeLog("START [1/12]: PDFKit geometry and guards")
      try testPdfKitFourPageGeometryAndGuards()
      smokeLog("START [2/12]: touch ownership and readonly positions pid=\(getpid())")
      testTouchOwnershipPartitionAndReadonlyDocPositions()
      smokeLog("START [3/12]: keyboard avoidance")
      testKeyboardAvoidancePerFrameSlideOverAndBackgroundResume()
      smokeLog("START [4/12]: haptics and audio session bridges")
      testHapticsBridgeDispatchAndBoundedHistory()
      testAudioSessionBridgeLifecyclePausesAndDeactivates()
      smokeLog("START [5/12]: MetalHostViewController end to end")
      testMetalHostViewControllerEndToEndTextSelectionDragCopyAndMenu()
      testSelectionSyncKeepsDismissedKeyboardHidden()
      testOnlyTextInteractionTapRestoresDismissedKeyboard()
      try await testSheetExpiresMenuRequestsAndKeepsSelection()
      try testControllerRetriesShellMountAfterClosingBootstrapStore()
      try testFirstLocalWorkspaceRequiresTrustedEmptyStateAndResumesReservation()
      smokeLog("START [6/12]: native GPU editor mount and IME")
      try await testS6NativeEditorMountImeAndStageOneReadonly()
      smokeLog("START [7/12]: WKWebView and SQLite upgrade drill")
      try await test0275SameSignatureWebViewAndSqliteUpgradeRollbackDrill()
      smokeLog("START [8/12]: mobile shell root routes, UITextInput, Search, back, and SQLite reopen")
      try await testMobileShellRootRoutesTextInputSearchBackAndSqliteReopen()
      try await testShellAccessibilityElementsActionsScrollAndLayoutThrottle()
      testShellAccessibilityPageScrollAnnouncements()
      smokeLog("START [9/12]: cloud host bridge Keychain lock, sign-in callback routing, and sign-out")
      testCloudHostBridgeKeychainLockCallbackRoutingAndSignOut()
      smokeLog("START [10/12]: cloud host bridge socket messages up to 64 MiB")
      try testCloudHostBridgeSocketMessagesUpTo64MiB()
      smokeLog("START [11/12]: cloud host bridge event decode order, sign-in attempts, and close")
      try testCloudHostBridgeEventDecodeOrderSignInAttemptsAndClose()
      smokeLog("START [12/12]: shell PNG export through Metal readback")
      try await testShellExportsPageAsPngThroughMetalReadback()
      smokeLog("ALL 12 SWIFT+RUST IOS HOST SMOKE TESTS PASSED")
      fflush(stderr)
      _exit(0)
    } catch {
      fputs("UNHANDLED ERROR: \(error)\n", stderr)
      smokeLog("UNHANDLED ERROR: \(error)")
      fflush(stderr)
      _exit(1)
    }
  }

  /// 1. Real PDFKit 4-page geometry (Normal, /Rotate 90, non-zero MediaBox, CropBox),
  ///    URL scheme guard, 64-bit overflow guard, and zero-copy C-ABI provider.
  static func testPdfKitFourPageGeometryAndGuards() throws {
    let pdfBytes = buildFourPageGeometryTestPdf()
    let bridge = PdfRendererBridge()

    let handle = try bridge.open(data: pdfBytes)
    requireS3(handle.pageCount == 4, "expected pageCount == 4, got \(handle.pageCount)")

    // Page 0: Normal 200x300 (top-left Blue, top-right Yellow, bottom-left Red, bottom-right Green).
    let size0 = try bridge.pageSizePoints(of: handle, pageIndex: 0)
    requireS3(abs(size0.width - 200) < 0.5 && abs(size0.height - 300) < 0.5, "page 0 size \(size0)")
    let p0 = try bridge.renderPageRgba8(of: handle, pageIndex: 0, targetWidthPx: 100, targetHeightPx: 150)
    assertColor(pixelAt(p0.rgba8, width: 100, x: 25, y: 37), r: false, g: false, b: true, "page0 top-left blue")
    assertColor(pixelAt(p0.rgba8, width: 100, x: 75, y: 37), r: true, g: true, b: false, "page0 top-right yellow")
    assertColor(pixelAt(p0.rgba8, width: 100, x: 25, y: 112), r: true, g: false, b: false, "page0 bottom-left red")
    assertColor(pixelAt(p0.rgba8, width: 100, x: 75, y: 112), r: false, g: true, b: false, "page0 bottom-right green")

    // Page 1: /Rotate 90 -> displayed size 300x200; 90 deg CW:
    // top-left=Red, top-right=Blue, bottom-left=Green, bottom-right=Yellow.
    let size1 = try bridge.pageSizePoints(of: handle, pageIndex: 1)
    requireS3(abs(size1.width - 300) < 0.5 && abs(size1.height - 200) < 0.5, "page 1 rotated size \(size1)")
    let p1 = try bridge.renderPageRgba8(of: handle, pageIndex: 1, targetWidthPx: 150, targetHeightPx: 100)
    assertColor(pixelAt(p1.rgba8, width: 150, x: 37, y: 25), r: true, g: false, b: false, "page1 rotated top-left red")
    assertColor(pixelAt(p1.rgba8, width: 150, x: 112, y: 25), r: false, g: false, b: true, "page1 rotated top-right blue")
    assertColor(pixelAt(p1.rgba8, width: 150, x: 37, y: 75), r: false, g: true, b: false, "page1 rotated bottom-left green")
    assertColor(pixelAt(p1.rgba8, width: 150, x: 112, y: 75), r: true, g: true, b: false, "page1 rotated bottom-right yellow")

    // Page 2: Non-zero MediaBox origin (100, 100) -> all 4 quadrants must match Page 0 (not all-white!).
    let size2 = try bridge.pageSizePoints(of: handle, pageIndex: 2)
    requireS3(abs(size2.width - 200) < 0.5 && abs(size2.height - 300) < 0.5, "page 2 size \(size2)")
    let p2 = try bridge.renderPageRgba8(of: handle, pageIndex: 2, targetWidthPx: 100, targetHeightPx: 150)
    assertColor(pixelAt(p2.rgba8, width: 100, x: 25, y: 37), r: false, g: false, b: true, "page2 origin top-left blue")
    assertColor(pixelAt(p2.rgba8, width: 100, x: 75, y: 37), r: true, g: true, b: false, "page2 origin top-right yellow")
    assertColor(pixelAt(p2.rgba8, width: 100, x: 25, y: 112), r: true, g: false, b: false, "page2 origin bottom-left red")
    assertColor(pixelAt(p2.rgba8, width: 100, x: 75, y: 112), r: false, g: true, b: false, "page2 origin bottom-right green")

    // Page 3: CropBox [100 150 200 300] -> size 100x150, entire page is yellow.
    let size3 = try bridge.pageSizePoints(of: handle, pageIndex: 3)
    requireS3(abs(size3.width - 100) < 0.5 && abs(size3.height - 150) < 0.5, "page 3 cropBox size \(size3)")
    let p3 = try bridge.renderPageRgba8(of: handle, pageIndex: 3, targetWidthPx: 60, targetHeightPx: 90)
    assertColor(pixelAt(p3.rgba8, width: 60, x: 15, y: 20), r: true, g: true, b: false, "page3 cropBox top-left yellow")
    assertColor(pixelAt(p3.rgba8, width: 60, x: 45, y: 70), r: true, g: true, b: false, "page3 cropBox bottom-right yellow")

    // Controlled local file open + non-file URL scheme guard + path traversal guard.
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("s3-ios-pdf-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }
    let fileURL = tmpDir.appendingPathComponent("sample.pdf")
    try pdfBytes.write(to: fileURL)
    let fileHandle = try bridge.open(fileURL: fileURL, allowedDirectory: tmpDir)
    requireS3(fileHandle.pageCount == 4, "file-opened PDF must have pageCount == 4")

    do {
      _ = try bridge.open(fileURL: URL(string: "https://example.com/a.pdf")!, allowedDirectory: tmpDir)
      requireS3(false, "non-file URL must be rejected")
    } catch PdfRendererError.invalidArgument {}

    do {
      _ = try bridge.open(fileURL: tmpDir.appendingPathComponent("../escape.pdf"), allowedDirectory: tmpDir)
      requireS3(false, "path outside allowed directory must be rejected")
    } catch PdfRendererError.pathOutsideAllowedDirectory {}

    // Error guards: negative page index -> pageOutOfRange, >UInt32.max dimension -> pixelLimitExceeded.
    do {
      _ = try bridge.renderPageRgba8(of: handle, pageIndex: -1, targetWidthPx: 64, targetHeightPx: 64)
      requireS3(false, "negative pageIndex must throw pageOutOfRange")
    } catch PdfRendererError.pageOutOfRange {}

    do {
      _ = try bridge.renderPageRgba8(of: handle, pageIndex: 0, targetWidthPx: Int(UInt32.max) + 10, targetHeightPx: 64)
      requireS3(false, "64-bit overflow width must throw pixelLimitExceeded without trapping")
    } catch PdfRendererError.pixelLimitExceeded {}

    do {
      _ = try bridge.open(data: Data())
      requireS3(false, "empty PDF must fail")
    } catch PdfRendererError.emptyDocument {}

    // Zero-copy C-ABI roundtrip via registered AffinePdfProvider.
    let host = affine_ios_host_create(nil, 390.0, 844.0, 3.0)
    requireS3(host != nil, "host create failed")
    defer {
      bridge.detach(from: host!)
      affine_ios_host_destroy(host)
    }
    bridge.attach(to: host!)
    var errCode: UInt32 = 99
    let cCount = pdfBytes.withUnsafeBytes { raw in
      affine_ios_host_pdf_page_count(host, raw.bindMemory(to: UInt8.self).baseAddress, pdfBytes.count, &errCode)
    }
    requireS3(errCode == 0 && cCount == 4, "C-ABI pdf_page_count expected 4, got \(cCount) (err \(errCode))")

    let cBuf = pdfBytes.withUnsafeBytes { raw in
      affine_ios_host_pdf_render_page_rgba8(
        host,
        raw.bindMemory(to: UInt8.self).baseAddress,
        pdfBytes.count,
        1,
        150,
        100,
        &errCode
      )
    }
    defer { affine_ios_bytes_free(cBuf) }
    requireS3(errCode == 0 && cBuf.len == 150 * 100 * 4 && cBuf.ptr != nil, "C-ABI rotated render failed")
    let cRgba = Data(bytes: cBuf.ptr!, count: cBuf.len)
    assertColor(pixelAt(cRgba, width: 150, x: 37, y: 25), r: true, g: false, b: false, "C-ABI page1 rotated top-left red")

    // ABA / same-length, identical-header-and-tail, different-middle-stream cache isolation test.
    func makeSingleColorPdf(colorOp: String) -> Data {
      let padding = String(repeating: " ", count: 80)
      let stream = "\(padding)\n\(colorOp) 0 0 100 100 re f\n\(padding)"
      let objs = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>\nendobj\n",
        "4 0 obj\n<< /Length \(stream.utf8.count) >>\nstream\n\(stream)\nendstream\nendobj\n",
      ]
      var out = "%PDF-1.4\n"
      var offs = [0]
      for o in objs {
        offs.append(out.utf8.count)
        out += o
      }
      let xrefPos = out.utf8.count
      out += "xref\n0 5\n0000000000 65535 f \n"
      for off in offs.dropFirst() {
        out += String(format: "%010d 00000 n \n", off)
      }
      out += "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n\(xrefPos)\n%%EOF\n"
      return Data(out.utf8)
    }

    let pdfRed = makeSingleColorPdf(colorOp: "1 0 0 rg")
    let pdfBlue = makeSingleColorPdf(colorOp: "0 0 1 rg")
    requireS3(pdfRed.count == pdfBlue.count, "ABA test PDFs must have identical byte length")
    requireS3(pdfRed.prefix(64) == pdfBlue.prefix(64) && pdfRed.suffix(64) == pdfBlue.suffix(64), "ABA test PDFs must share identical first & last 64 bytes")

    // Explicit PDF handle lifecycle (open -> doc_page_count -> doc_page_size -> doc_render_page_rgba8 -> close).
    let docId = pdfBytes.withUnsafeBytes { raw in
      affine_ios_host_pdf_open(host, raw.bindMemory(to: UInt8.self).baseAddress, pdfBytes.count, &errCode)
    }
    requireS3(errCode == 0 && docId != 0 && bridge.openDocumentCount == 1, "explicit pdf_open failed")
    let docCount = affine_ios_host_pdf_doc_page_count(host, docId, &errCode)
    requireS3(errCode == 0 && docCount == 4, "explicit doc_page_count expected 4, got \(docCount)")
    var docPageSize = AffinePdfPageSize()
    let gotSize = affine_ios_host_pdf_doc_page_size(host, docId, 1, &docPageSize, &errCode)
    requireS3(gotSize && errCode == 0 && abs(docPageSize.width_pt - 300) < 0.5 && abs(docPageSize.height_pt - 200) < 0.5, "explicit doc_page_size rotated mismatch")
    let docBuf = affine_ios_host_pdf_doc_render_page_rgba8(host, docId, 1, 150, 100, &errCode)
    defer { affine_ios_bytes_free(docBuf) }
    requireS3(errCode == 0 && docBuf.len == 150 * 100 * 4 && docBuf.ptr != nil, "explicit doc_render failed")
    assertColor(pixelAt(Data(bytes: docBuf.ptr!, count: docBuf.len), width: 150, x: 37, y: 25), r: true, g: false, b: false, "explicit doc page1 rotated top-left red")
    affine_ios_host_pdf_close(host, docId)
    requireS3(bridge.openDocumentCount == 0, "pdf_close must release PDFDocument immediately")

    // Reuse the exact same mutable buffer address across both stateless C-ABI calls to prove zero UAF / ABA collision.
    var sharedBuf = Array(pdfRed)
    let bufRed = sharedBuf.withUnsafeBufferPointer { ptr in
      affine_ios_host_pdf_render_page_rgba8(host, ptr.baseAddress, ptr.count, 0, 20, 20, &errCode)
    }
    defer { affine_ios_bytes_free(bufRed) }
    requireS3(errCode == 0 && bufRed.len == 20 * 20 * 4 && bufRed.ptr != nil, "ABA red render failed")
    assertColor(pixelAt(Data(bytes: bufRed.ptr!, count: bufRed.len), width: 20, x: 10, y: 10), r: true, g: false, b: false, "ABA PDF A red")

    sharedBuf.replaceSubrange(0..<sharedBuf.count, with: pdfBlue)
    let bufBlue = sharedBuf.withUnsafeBufferPointer { ptr in
      affine_ios_host_pdf_render_page_rgba8(host, ptr.baseAddress, ptr.count, 0, 20, 20, &errCode)
    }
    defer { affine_ios_bytes_free(bufBlue) }
    requireS3(errCode == 0 && bufBlue.len == 20 * 20 * 4 && bufBlue.ptr != nil, "ABA blue render failed")
    assertColor(pixelAt(Data(bytes: bufBlue.ptr!, count: bufBlue.len), width: 20, x: 10, y: 10), r: false, g: false, b: true, "ABA PDF B blue")
    requireS3(bridge.openDocumentCount == 0, "stateless pdf_render must leave zero retained documents")
    smokeLog("PASS [1/8]: PDFKit 4-page geometry, URL/overflow guards, explicit handle lifecycle, and ABA isolation passed")
  }

  /// 2. Single-owner `UITextInteractionDelegate` touch partition & side-effect-free document `UITextPosition` model.
  @MainActor
  static func testTouchOwnershipPartitionAndReadonlyDocPositions() {
    IosHostStartupTiming.enabled = true
    let vc = IosHostStartupTiming.measure("MetalHostViewController") { MetalHostViewController(root: .pageEditor) }
    smokeLog("[2/8] Constructed MetalHostViewController")
    vc.view.frame = CGRect(x: 0, y: 0, width: 390, height: 844)
    smokeLog("[2/8] Accessed the view and set its frame")
    vc.loadViewIfNeeded()
    vc.view.layoutIfNeeded()
    smokeLog("[2/8] Completed view layout")
    guard let handle = vc.hostPointer else {
      requireS3(false, "hostPointer must be initialized")
      return
    }
    IosHostStartupTiming.measure("first frame") {
      _ = affine_ios_host_render_frame(handle, 1.0)
    }
    IosHostStartupTiming.enabled = false
    smokeLog("[2/8] Rendered the first frame")
    let textInteraction = vc.textHostView.interactions.compactMap { $0 as? UITextInteraction }.first
    smokeLog("[2/8] Read the text interaction")
    requireS3(textInteraction != nil && textInteraction?.delegate === vc, "UITextInteraction must bind delegate to MetalHostViewController")

    // Topbar buttons (`Page` / `Edgeless` / `Theme` at y = 26) must bypass UITextInteraction (`interactionShouldBegin == false`).
    requireS3(
      !vc.shouldLetTextInteractionOwnTouch(at: CGPoint(x: 252, y: 26))
        && !vc.shouldLetTextInteractionOwnTouch(at: CGPoint(x: 380, y: 26)),
      "Topbar controls must not be claimed by UITextInteraction"
    )
    // Editable prose in body paragraph (`y = 330`) must be owned by UITextInteraction (`interactionShouldBegin == true`).
    requireS3(
      vc.shouldLetTextInteractionOwnTouch(at: CGPoint(x: 200, y: 330)),
      "Editable prose must be owned by UITextInteraction"
    )

    // Side-effect-free `closestPosition(to:)`: probing `(0, 0)` or another block must NEVER mutate focused block or selection!
    affine_ios_host_reset_empty_doc(handle)
    vc.textHostView.insertText("First block\nSecond block")
    _ = affine_ios_host_render_frame(handle, 1.1)
    let focusedBefore = affine_ios_host_focused_block_order(handle)
    let selBefore = vc.textHostView.currentSelectedUtf16Range
    let probeZero = vc.textHostView.closestPosition(to: .zero) as? AffineTextPosition
    requireS3(
      probeZero != nil
        && affine_ios_host_focused_block_order(handle) == focusedBefore
        && vc.textHostView.currentSelectedUtf16Range == selBefore,
      "closestPosition(to: .zero) must never mutate focused block or selection"
    )

    // Cross-block monotonic comparison: earlier block < later block regardless of block-local utf16Offset.
    let earlierPos = AffineTextPosition(utf16Offset: 10, blockOrder: 1, endpointToken: 0)
    let laterPos = AffineTextPosition(utf16Offset: 2, blockOrder: 2, endpointToken: 0)
    requireS3(
      vc.textHostView.compare(earlierPos, to: laterPos) == .orderedAscending
        && vc.textHostView.compare(laterPos, to: earlierPos) == .orderedDescending,
      "AffineTextPosition.compare must order cross-block positions monotonically"
    )
    smokeLog("PASS [2/8]: UITextInteractionDelegate touch partition & side-effect-free document UITextPosition model passed")
  }

  /// 3. KeyboardAvoidanceCoordinator: ui::WindowInsets contract, slide-over overlap_w guard, and background resume timestamp.
  @MainActor
  static func testKeyboardAvoidancePerFrameSlideOverAndBackgroundResume() {
    let host = affine_ios_host_create(nil, 390.0, 844.0, 3.0)
    requireS3(host != nil, "host create failed")
    defer { affine_ios_host_destroy(host) }

    let hostView = UIView(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    let coordinator = KeyboardAvoidanceCoordinator()
    coordinator.hostView = hostView
    coordinator.hostHandle = host

    let safe = UIEdgeInsets(top: 59, left: 0, bottom: 34, right: 0)
    let windowBounds = CGRect(x: 0, y: 0, width: 390, height: 844)
    let dockedKb = CGRect(x: 0, y: 542, width: 390, height: 302)

    let metrics = coordinator.applyKeyboardFrame(
      windowBounds: windowBounds,
      keyboardFrameInView: dockedKb,
      safeAreaInsets: safe,
      isHidden: false,
      durationSec: 0.25,
      timestampSec: 10.0
    )
    requireS3(metrics.ime_bottom_pt == 302.0 && metrics.ime_above_safe_bottom_pt == 268.0 && metrics.effective_bottom_pt == 302.0, "docked metrics mismatch")
    let endFrame = coordinator.sampleDisplayLinkFrame(timestamp: 10.25, safeAreaInsets: safe)
    requireS3(endFrame.ime_bottom == 302.0 && affine_ios_host_ime_above_safe_bottom(host) == 268.0, "end frame mismatch")

    // Slide-over full-width keyboard intersecting only 10pt on the right edge must yield ime_bottom == 0.
    let slideOver = coordinator.applyKeyboardFrame(
      windowBounds: windowBounds,
      keyboardFrameInView: CGRect(x: 380, y: 544, width: 390, height: 300),
      safeAreaInsets: safe,
      isHidden: false,
      durationSec: 0.0,
      timestampSec: 11.0
    )
    requireS3(
      slideOver.is_floating_or_split && slideOver.ime_bottom_pt == 0.0 && slideOver.ime_above_safe_bottom_pt == 0.0,
      "slide-over partial horizontal overlap must yield ime_bottom == 0"
    )

    // Background resume: stale lastDisplayTimestamp = 11.0, now = 500.0; notification must start at 500.0 so frame at 500.05 eases smoothly instead of jumping to 302.
    coordinator.currentTimeProvider = { 500.0 }
    coordinator.startObserving()
    NotificationCenter.default.post(
      name: UIResponder.keyboardWillChangeFrameNotification,
      object: nil,
      userInfo: [
        UIResponder.keyboardFrameEndUserInfoKey: NSValue(cgRect: dockedKb),
        UIResponder.keyboardAnimationDurationUserInfoKey: 0.25,
      ]
    )
    coordinator.stopObserving()
    let firstFrameAfterResume = coordinator.sampleDisplayLinkFrame(timestamp: 500.05, safeAreaInsets: safe)
    requireS3(
      firstFrameAfterResume.ime_bottom > 10.0 && firstFrameAfterResume.ime_bottom < 280.0,
      "first frame after background resume must ease smoothly, got \(firstFrameAfterResume.ime_bottom)"
    )
    smokeLog("PASS [3/8]: KeyboardAvoidanceCoordinator WindowInsets contract, slide-over overlap_w guard, and background resume timestamp passed")
  }

  /// 4. HapticsBridge: all 7 patterns dispatch + bounded recordedPatterns ring buffer.
  @MainActor
  static func testHapticsBridgeDispatchAndBoundedHistory() {
    let host = affine_ios_host_create(nil, 390.0, 844.0, 3.0)
    requireS3(host != nil, "host create failed")
    defer { affine_ios_host_destroy(host) }

    let bridge = HapticsBridge()
    bridge.prepareAll()
    bridge.attach(to: host!)
    defer { bridge.detach(from: host!) }

    for pattern in AffineHapticPatternSwift.allCases {
      requireS3(affine_ios_host_trigger_haptic(host, pattern.rawValue), "trigger \(pattern) failed")
      requireS3(affine_ios_host_haptic_count(host, pattern.rawValue) == 1, "count mismatch for \(pattern)")
    }
    requireS3(!affine_ios_host_trigger_haptic(host, 99), "invalid pattern 99 must return false")
    requireS3(affine_ios_host_haptic_total_count(host) == 7, "expected total == 7")
    requireS3(bridge.dispatchedPatterns == AffineHapticPatternSwift.allCases, "recorded patterns mismatch")

    // Verify bounded history cap (never grows beyond maxRecordedPatterns = 64).
    for _ in 0..<80 {
      _ = affine_ios_host_trigger_haptic(host, AffineHapticPatternSwift.selectionChanged.rawValue)
    }
    requireS3(
      bridge.dispatchedPatterns.count == HapticsBridge.maxRecordedPatterns,
      "dispatchedPatterns must stay bounded at \(HapticsBridge.maxRecordedPatterns), got \(bridge.dispatchedPatterns.count)"
    )
    smokeLog("PASS [4/8]: HapticsBridge dispatched all 7 patterns and enforced bounded history cap (64)")
  }

  /// 4b. AudioSessionBridge: activation only on playback, deactivation on release, and a Rust
  ///     pause for each lifecycle notification that must stop sound.
  @MainActor
  static func testAudioSessionBridgeLifecyclePausesAndDeactivates() {
    requireS3(!affine_ios_host_audio_pause_active(), "An idle engine must pause nothing")
    let center = NotificationCenter()
    let bridge = AudioSessionBridge(center: center)
    let recorder = AudioSessionRecorder()
    var pauses = 0
    bridge.applySession = { try recorder.apply($0) }
    bridge.pauseActive = {
      pauses += 1
      return true
    }
    bridge.attach(registerCallback: false)
    defer { bridge.detach() }

    bridge.playbackActivityChanged(false)
    bridge.waitForSessionQueue()
    requireS3(recorder.applied.isEmpty, "An inactive session must not deactivate again")
    bridge.playbackActivityChanged(true)
    bridge.waitForSessionQueue()
    requireS3(recorder.applied == [true] && bridge.holdsSession, "Playback must activate the session")

    let began = AVAudioSession.InterruptionType.began.rawValue
    let ended = AVAudioSession.InterruptionType.ended.rawValue
    let lost = AVAudioSession.RouteChangeReason.oldDeviceUnavailable.rawValue
    let added = AVAudioSession.RouteChangeReason.newDeviceAvailable.rawValue
    let cases: [(Notification.Name, [AnyHashable: Any]?, Int)] = [
      (AVAudioSession.interruptionNotification, [AVAudioSessionInterruptionTypeKey: began], 1),
      (AVAudioSession.interruptionNotification, [AVAudioSessionInterruptionTypeKey: ended], 0),
      (AVAudioSession.routeChangeNotification, [AVAudioSessionRouteChangeReasonKey: lost], 1),
      (AVAudioSession.routeChangeNotification, [AVAudioSessionRouteChangeReasonKey: added], 0),
      (AVAudioSession.mediaServicesWereResetNotification, nil, 1),
    ]
    for (name, userInfo, expected) in cases {
      let before = pauses
      center.post(name: name, object: nil, userInfo: userInfo)
      requireS3(pauses - before == expected, "\(name.rawValue) \(userInfo ?? [:]) must pause \(expected) time(s)")
    }
    requireS3(!bridge.holdsSession, "A media services reset must drop the session flag")

    // After the reset the engine reports `false` and then `true` again. The `false` finds no
    // session to release, and a call from the playback worker thread activates the session
    // before it returns.
    bridge.playbackActivityChanged(false)
    bridge.waitForSessionQueue()
    requireS3(recorder.applied == [true], "The reset release must not deactivate a dropped session")
    let returned = DispatchSemaphore(value: 0)
    let appliedOnReturn = AudioSessionRecorder()
    Thread.detachNewThread {
      bridge.playbackActivityChanged(true)
      appliedOnReturn.record(recorder.applied)
      returned.signal()
    }
    returned.wait()
    requireS3(appliedOnReturn.applied == [true, true], "A worker activation must finish before it returns")
    bridge.playbackActivityChanged(false)
    bridge.waitForSessionQueue()
    requireS3(recorder.applied == [true, true, false], "The release must deactivate the session")

    // A failed activation can still leave the session active, so the release deactivates it.
    recorder.failActivation = true
    bridge.playbackActivityChanged(true)
    bridge.playbackActivityChanged(false)
    bridge.waitForSessionQueue()
    requireS3(recorder.applied == [true, true, false, true, false],
      "A release after a failed activation must still deactivate the session")
    bridge.handleDidEnterBackground()
    requireS3(pauses == 4, "Moving to the background must pause playback")
    smokeLog("PASS [4b]: AudioSessionBridge activates on playback and pauses on interruption, route loss, reset, and background")
  }

  /// 5. End-to-end MetalHostViewController: system UITextInteraction mounted (zero SelectionOverlayView
  ///    subview), document-level GPU selection snapshot, cross-block drag, multi-MIME UIPasteboard
  ///    copy/cut/paste, readonly action_mask gating, BiDi RTL/mixed selectionRects, soft-wrap, and keyboard scroll.
  @MainActor
  static func testMetalHostViewControllerEndToEndTextSelectionDragCopyAndMenu() {
    func makeEmptyEditorVC(width: CGFloat = 390, height: CGFloat = 844) -> MetalHostViewController {
      let controller = MetalHostViewController(root: .pageEditor)
      controller.view.frame = CGRect(x: 0, y: 0, width: width, height: height)
      controller.loadViewIfNeeded()
      controller.view.layoutIfNeeded()
      if let ptr = controller.hostPointer {
        affine_ios_host_reset_empty_doc(ptr)
      }
      return controller
    }

    let vc = makeEmptyEditorVC()
    let hostView = vc.textHostView
    guard let hostPtr = vc.hostPointer else {
      requireS3(false, "MetalHostViewController hostPointer must be initialized")
      return
    }

    // Verify system UITextInteraction is mounted and zero legacy subviews exist on MetalHostView.
    let hasTextInteraction = hostView.interactions.contains { $0 is UITextInteraction }
    requireS3(hasTextInteraction, "MetalHostView must mount system UITextInteraction")
    requireS3(hostView.subviews.isEmpty, "MetalHostView must mount zero custom overlay subviews")

    hostView.insertText("Hello world")
    hostView.selectedTextRange = AffineTextRange(utf16Range: NSRange(location: 0, length: 5))

    let snapBefore = affine_ios_host_document_selection_snapshot(hostPtr)
    requireS3(snapBefore.has_selection && !snapBefore.is_collapsed, "document snapshot must report active range selection")
    requireS3(snapBefore.start_visible && snapBefore.end_visible, "start and end carets must be visible")
    requireS3(
      snapBefore.start_caret.x > 0 && snapBefore.end_caret.x > snapBefore.start_caret.x + 20.0,
      "document carets must reflect real glyph advance (start=\(snapBefore.start_caret.x), end=\(snapBefore.end_caret.x))"
    )
    requireS3(vc.presentedMenuAnchorRect != nil, "menu anchor rect must be published on range selection")

    // Drag end handle to offset 7 ("Hello w") via document-level drag API.
    let targetCaret7 = hostView.caretRect(for: AffineTextPosition(utf16Offset: 7))
    requireS3(affine_ios_host_doc_selection_begin_drag(hostPtr, 2), "begin end-handle drag must succeed")
    requireS3(
      affine_ios_host_doc_selection_update_drag(hostPtr, Float(targetCaret7.midX), Float(targetCaret7.midY)),
      "update end-handle drag must succeed"
    )
    let snapDuring = affine_ios_host_document_selection_snapshot(hostPtr)
    requireS3(snapDuring.menu_suppressed_for_motion && !snapDuring.menu_anchor_visible, "menu must hide during drag")
    affine_ios_host_doc_selection_end_drag(hostPtr)

    let finalRange = (hostView.selectedTextRange as? AffineTextRange)?.utf16Range
    requireS3(
      finalRange == NSRange(location: 0, length: 7),
      "expected selectedTextRange [0, 7] ('Hello w'), got \(String(describing: finalRange))"
    )
    requireS3(hostView.canPerformAction(#selector(UIResponderStandardEditActions.copy(_:)), withSender: nil), "copy action must be enabled")
    hostView.copy(nil)
    requireS3(hostView.lastCopiedText == "Hello w", "expected copied text 'Hello w', got \(String(describing: hostView.lastCopiedText))")

    // Cut active selection [0, 7] ("Hello w"): remaining text is "orld", copy/cut disabled on collapsed caret.
    hostView.cut(nil)
    let remainingText = hostView.text(in: AffineTextRange(utf16Range: NSRange(location: 0, length: 4)))
    requireS3(remainingText == "orld", "expected remaining text 'orld' after cut, got \(String(describing: remainingText))")
    requireS3(!hostView.canPerformAction(#selector(UIResponderStandardEditActions.copy(_:)), withSender: nil), "copy must be disabled on collapsed caret")
    requireS3(!hostView.canPerformAction(#selector(UIResponderStandardEditActions.cut(_:)), withSender: nil), "cut must be disabled on collapsed caret")

    // External paste from system/host pasteboard inserts into editor.
    MetalHostViewController.seedExternalPasteboard(["text/plain": "EXT"])
    requireS3(hostView.canPerformAction(#selector(UIResponderStandardEditActions.paste(_:)), withSender: nil), "paste must be enabled when pasteboard has text")
    hostView.paste(nil)
    let afterPaste = hostView.text(in: AffineTextRange(utf16Range: NSRange(location: 0, length: 7)))
    requireS3(afterPaste == "EXTorld", "expected 'EXTorld' after external paste, got \(String(describing: afterPaste))")

    // Clearing system/host pasteboard must immediately disable Paste and never resurrect stale text.
    MetalHostViewController.seedExternalPasteboard([:])
    requireS3(
      !hostView.canPerformAction(#selector(UIResponderStandardEditActions.paste(_:)), withSender: nil),
      "paste must be disabled when system pasteboard is cleared"
    )
    hostView.paste(nil)
    let afterEmptyPaste = hostView.text(in: AffineTextRange(utf16Range: NSRange(location: 0, length: 7)))
    requireS3(
      afterEmptyPaste == "EXTorld",
      "paste() on cleared pasteboard must be a no-op (got \(String(describing: afterEmptyPaste)))"
    )
    MetalHostViewController.seedExternalPasteboard(["text/plain": "EXT"])

    // Read-only gating: COPY + SELECT_ALL allowed, CUT + PASTE strictly forbidden,
    // and inputView suppresses the software keyboard while keeping firstResponder active.
    hostView.selectedTextRange = AffineTextRange(utf16Range: NSRange(location: 0, length: 3))
    affine_ios_host_set_page_readonly(hostPtr, true)
    requireS3(hostView.inputView != nil, "readonly mode must return zero-size empty inputView to suppress software keyboard")
    requireS3(hostView.canPerformAction(#selector(UIResponderStandardEditActions.copy(_:)), withSender: nil), "readonly must allow copy")
    requireS3(!hostView.canPerformAction(#selector(UIResponderStandardEditActions.cut(_:)), withSender: nil), "readonly must forbid cut")
    requireS3(!hostView.canPerformAction(#selector(UIResponderStandardEditActions.paste(_:)), withSender: nil), "readonly must forbid paste")
    affine_ios_host_set_page_readonly(hostPtr, false)
    requireS3(hostView.inputView == nil, "editable mode must restore default system keyboard (inputView == nil)")

    // 5b. BiDi RTL ("שלום 123 abc", "A אבג B") multi-line selectionRects and per-endpoint RTL.
    let vcRtl = makeEmptyEditorVC()
    let bidiMixed = "שלום 123 abc"
    vcRtl.textHostView.insertText(bidiMixed)
    vcRtl.textHostView.selectedTextRange = AffineTextRange(utf16Range: NSRange(location: 0, length: 4))
    let snapRtl = affine_ios_host_document_selection_snapshot(vcRtl.hostPointer!)
    requireS3(snapRtl.start_is_rtl && snapRtl.end_is_rtl, "Hebrew text must report start_is_rtl & end_is_rtl")
    let rHeb = vcRtl.textHostView.selectionRects(for: AffineTextRange(utf16Range: NSRange(location: 0, length: 4)))
    requireS3(rHeb.count == 1 && rHeb[0].rect.width > 20.0 && rHeb[0].writingDirection == .rightToLeft, "'שלום' rect must be >20pt wide and RTL")

    vcRtl.textHostView.selectedTextRange = AffineTextRange(utf16Range: NSRange(location: 5, length: 3))
    let r123 = vcRtl.textHostView.selectionRects(for: AffineTextRange(utf16Range: NSRange(location: 5, length: 3)))
    requireS3(r123.count == 1 && r123[0].rect.width > 12.0, "'123' rect must be >12pt wide, got \(r123.map { $0.rect.width })")

    vcRtl.textHostView.selectedTextRange = AffineTextRange(utf16Range: NSRange(location: 9, length: 3))
    let rAbc = vcRtl.textHostView.selectionRects(for: AffineTextRange(utf16Range: NSRange(location: 9, length: 3)))
    requireS3(rAbc.count == 1 && rAbc[0].rect.width > 12.0, "'abc' rect must be >12pt wide, got \(rAbc.map { $0.rect.width })")

    let vcMixed = makeEmptyEditorVC()
    vcMixed.textHostView.insertText("A אבג B")
    vcMixed.textHostView.selectedTextRange = AffineTextRange(utf16Range: NSRange(location: 2, length: 3))
    let mixedRects = vcMixed.textHostView.selectionRects(for: AffineTextRange(utf16Range: NSRange(location: 2, length: 3)))
    requireS3(mixedRects.count == 1 && mixedRects[0].rect.width > 15.0 && mixedRects[0].containsStart && mixedRects[0].containsEnd, "mixed BiDi 'אבג' must emit 1 rect >15pt wide")
    vcMixed.textHostView.copy(nil)
    requireS3(vcMixed.textHostView.lastCopiedText == "אבג", "mixed BiDi copy must yield exact 'אבג'")

    // Monotonic BiDi caretRect (RTL Hebrew decreasing, embedded digits & Latin increasing) + NFD equivalence.
    var prevHebX = CGFloat.greatestFiniteMagnitude
    for offset in 0...3 {
      let c = vcRtl.textHostView.caretRect(for: AffineTextPosition(utf16Offset: offset))
      requireS3(c.minX < prevHebX, "Hebrew caret x must decrease RTL at offset \(offset)")
      prevHebX = c.minX
    }
    let d1 = vcRtl.textHostView.caretRect(for: AffineTextPosition(utf16Offset: 5)).minX
    let d2 = vcRtl.textHostView.caretRect(for: AffineTextPosition(utf16Offset: 6)).minX
    let d3 = vcRtl.textHostView.caretRect(for: AffineTextPosition(utf16Offset: 7)).minX
    requireS3(d1 < d2 && d2 < d3, "embedded digits '123' must increase LTR (\(d1), \(d2), \(d3))")

    let vcNorm = makeEmptyEditorVC()
    vcNorm.textHostView.insertText("\u{00E9}B")
    _ = vcNorm.textHostView.selectionRects(for: AffineTextRange(utf16Range: NSRange(location: 1, length: 1)))
    vcNorm.textHostView.replace(AffineTextRange(utf16Range: NSRange(location: 0, length: 2)), withText: "e\u{0301}B")
    let decompRects = vcNorm.textHostView.selectionRects(for: AffineTextRange(utf16Range: NSRange(location: 2, length: 1)))
    requireS3(decompRects.count == 1 && decompRects[0].rect.width > 5.0, "NFD 'e\\u{0301}B' [2,3) must yield valid rect")

    // UIKit single-handle cross-block drag (`textRange(from: selectedTextRange.start, to: closestPosition(to:))`)
    // AND cross-block selection ending on an empty paragraph (`end <= endOfDocument`).
    let vcCross = makeEmptyEditorVC()
    if let crossPtr = vcCross.hostPointer {
      vcCross.textHostView.insertText("First block")
      _ = affine_ios_host_render_frame(crossPtr, 1.0)
      let p1Caret = affine_ios_host_document_selection_snapshot(crossPtr).start_caret
      let p1MidY = CGFloat(p1Caret.y + p1Caret.height * 0.5)
      vcCross.textHostView.insertText("\nSecond block")
      _ = affine_ios_host_render_frame(crossPtr, 1.0)
      let p2Caret = affine_ios_host_document_selection_snapshot(crossPtr).start_caret
      let p2MidY = CGFloat(p2Caret.y + p2Caret.height * 0.5)
      vcCross.textHostView.insertText("\n")
      _ = affine_ios_host_render_frame(crossPtr, 1.0)
      let snapP3 = affine_ios_host_document_selection_snapshot(crossPtr)
      let baseX = CGFloat(snapP3.start_caret.x)
      let p3MidY = CGFloat(snapP3.start_caret.y + snapP3.start_caret.height * 0.5)
      // Select "First" from offset 0 of paragraph 1 via two-point viewport selection, then drag ONLY the End handle into paragraph 2!
      let p1Pt = CGPoint(x: baseX, y: p1MidY)
      let p1EndPt = CGPoint(x: baseX + 46.0, y: p1MidY)
      let p2Pt = CGPoint(x: baseX + 70.0, y: p2MidY)
      let p3EmptyPt = CGPoint(x: baseX + 4.0, y: p3MidY)
      let initRange = vcCross.textHostView.textRange(
        from: vcCross.textHostView.closestPosition(to: p1Pt)!,
        to: vcCross.textHostView.closestPosition(to: p1EndPt)!
      )!
      vcCross.textHostView.selectedTextRange = initRange
      let fixedStart = vcCross.textHostView.selectedTextRange!.start
      let draggedToP2 = vcCross.textHostView.textRange(
        from: fixedStart,
        to: vcCross.textHostView.closestPosition(to: p2Pt)!
      )!
      vcCross.textHostView.selectedTextRange = draggedToP2
      vcCross.textHostView.copy(nil)
      let crossCopied = vcCross.textHostView.lastCopiedText ?? ""
      requireS3(
        crossCopied.contains("First block") && crossCopied.contains("Second"),
        "UIKit single-handle cross-block drag must preserve paragraph 1 start and extend into paragraph 2 (got '\(crossCopied)')"
      )
      // Drag into empty paragraph 3 (`maxLen == 0`): `selectedTextRange.end` must NOT exceed `endOfDocument`.
      let draggedToEmptyP3 = vcCross.textHostView.textRange(
        from: fixedStart,
        to: vcCross.textHostView.closestPosition(to: p3EmptyPt)!
      )!
      vcCross.textHostView.selectedTextRange = draggedToEmptyP3
      if let activeEmptySel = vcCross.textHostView.selectedTextRange {
        let cmp = vcCross.textHostView.compare(activeEmptySel.end, to: vcCross.textHostView.endOfDocument)
        requireS3(
          cmp != .orderedDescending,
          "cross-block selection ending on empty block must never exceed endOfDocument (cmp=\(cmp.rawValue))"
        )
      }
    }

    // Cross-anchor single-handle reversal on "Hello world": [6, 11) ("world") -> drag End handle to offset 3 -> "lo ".
    let vcRev = makeEmptyEditorVC()
    vcRev.textHostView.insertText("Hello world")
    vcRev.textHostView.selectedTextRange = AffineTextRange(utf16Range: NSRange(location: 6, length: 5))
    let c3 = vcRev.textHostView.caretRect(for: AffineTextPosition(utf16Offset: 3))
    let fixedAnchor6 = vcRev.textHostView.selectedTextRange!.start
    let reversedRange = vcRev.textHostView.textRange(
      from: fixedAnchor6,
      to: vcRev.textHostView.closestPosition(to: CGPoint(x: c3.midX, y: c3.midY))!
    )!
    vcRev.textHostView.selectedTextRange = reversedRange
    vcRev.textHostView.copy(nil)
    requireS3(
      vcRev.textHostView.lastCopiedText == "lo ",
      "single-handle cross-anchor reversal [6,11)->3 must select 'lo ', got '\(vcRev.textHostView.lastCopiedText ?? "")'"
    )

    // 5c. Soft-wrap multi-line selectionRects and rotation/resize recomputation.
    let vcWrap = makeEmptyEditorVC()
    let longLine = "AFFiNE native iOS GPU soft line wrapping verification across multiple wrapped visual lines"
    vcWrap.textHostView.insertText(longLine)
    vcWrap.textHostView.selectedTextRange = AffineTextRange(utf16Range: NSRange(location: 10, length: 60))
    let wrapSelRects = vcWrap.textHostView.selectionRects(for: AffineTextRange(utf16Range: NSRange(location: 10, length: 60)))
    requireS3(
      wrapSelRects.count >= 2 && wrapSelRects.first!.containsStart && wrapSelRects.last!.containsEnd,
      "multi-line soft-wrap selectionRects must return >=2 per-line rects with start/end flags (got \(wrapSelRects.count))"
    )
    let snapPortrait = affine_ios_host_document_selection_snapshot(vcWrap.hostPointer!)
    let spanPortrait = snapPortrait.end_caret.y - snapPortrait.start_caret.y
    requireS3(
      spanPortrait > 10.0,
      "portrait 390px soft-wrap selection must span multiple lines (start=\(snapPortrait.start_caret.y), end=\(snapPortrait.end_caret.y))"
    )
    vcWrap.view.frame = CGRect(x: 0, y: 0, width: 844, height: 390)
    vcWrap.view.setNeedsLayout()
    vcWrap.view.layoutIfNeeded()
    let wrapSelRectsLandscape = vcWrap.textHostView.selectionRects(for: AffineTextRange(utf16Range: NSRange(location: 10, length: 60)))
    let snapLandscape = affine_ios_host_document_selection_snapshot(vcWrap.hostPointer!)
    let spanLandscape = snapLandscape.end_caret.y - snapLandscape.start_caret.y
    requireS3(
      wrapSelRectsLandscape.count < wrapSelRects.count && spanLandscape < spanPortrait - 10.0,
      "widening viewport 390->844 must unwrap selection lines (portrait_lines=\(wrapSelRects.count), landscape_lines=\(wrapSelRectsLandscape.count), portrait_span=\(spanPortrait), landscape_span=\(spanLandscape))"
    )

    // 5d. Keyboard auto-scroll keeps bottom selection visible and copyable.
    let vcKb = makeEmptyEditorVC()
    let fillerLines = String(repeating: "\n", count: 35)
    let bottomWord = "BottomTarget"
    vcKb.textHostView.insertText(fillerLines + bottomWord)
    let kbLen = vcKb.textHostView.currentAuthoritativeUtf16Units.count
    let kbStart = max(0, kbLen - bottomWord.utf16.count)
    vcKb.textHostView.selectedTextRange = AffineTextRange(
      utf16Range: NSRange(location: kbStart, length: bottomWord.utf16.count)
    )
    let kbBefore = affine_ios_host_document_selection_snapshot(vcKb.hostPointer!)
    requireS3(kbBefore.start_caret.y > 650.0, "bottom selection must sit below y=650 (got \(kbBefore.start_caret.y))")
    _ = vcKb.keyboardCoordinator.applyKeyboardFrame(
      windowBounds: CGRect(x: 0, y: 0, width: 390, height: 844),
      keyboardFrameInView: CGRect(x: 0, y: 542, width: 390, height: 302),
      safeAreaInsets: .zero,
      isHidden: false,
      durationSec: 0.0,
      timestampSec: 1.0
    )
    vcKb.sampleInsets(timestamp: 1.0)
    let kbRevealed = affine_ios_host_document_selection_snapshot(vcKb.hostPointer!)
    requireS3(
      kbRevealed.start_visible && kbRevealed.end_visible && kbRevealed.start_caret.y < kbBefore.start_caret.y,
      "page must auto-scroll selection above keyboard (before=\(kbBefore.start_caret.y), after=\(kbRevealed.start_caret.y))"
    )
    vcKb.textHostView.copy(nil)
    requireS3(vcKb.textHostView.lastCopiedText == bottomWord, "selection and copy must stay intact while keyboard is open")

    // 5e. Unfocused CJK/Emoji `closestPosition` + dual `endpointToken` `selectedTextRange` read-write roundtrip + ordinary-scroll menu restore.
    let vcCjk = makeEmptyEditorVC()
    if let cjkPtr = vcCjk.hostPointer {
      vcCjk.textHostView.insertText("甲乙丙丁🚀")
      _ = affine_ios_host_render_frame(cjkPtr, 1.0)
      let p1Caret = affine_ios_host_document_selection_snapshot(cjkPtr).start_caret
      let p1Y = CGFloat(p1Caret.y + p1Caret.height * 0.5)
      vcCjk.textHostView.insertText("\n")
      vcCjk.textHostView.insertText("Second")
      _ = affine_ios_host_render_frame(cjkPtr, 1.0)
      let snapP2 = affine_ios_host_document_selection_snapshot(cjkPtr)
      let baseX = CGFloat(snapP2.start_caret.x)
      let p2Y = CGFloat(snapP2.start_caret.y + snapP2.start_caret.height * 0.5)
      // Focus starts in paragraph 2 ("Second"); hit-testing unfocused CJK paragraph 1 must return identical UTF-16 offset on 1st and 2nd call.
      let probeCjkPt = CGPoint(x: baseX + 48.0, y: p1Y)
      let posFirst = vcCjk.textHostView.closestPosition(to: probeCjkPt) as? AffineTextPosition
      let posSecond = vcCjk.textHostView.closestPosition(to: probeCjkPt) as? AffineTextPosition
      requireS3(
        posFirst != nil && posFirst?.utf16Offset == posSecond?.utf16Offset && (posFirst?.utf16Offset ?? 0) >= 2,
        "unfocused CJK closestPosition must match focused UTF-16 offset on first query (first=\(String(describing: posFirst?.utf16Offset)), second=\(String(describing: posSecond?.utf16Offset)))"
      )
      // Select cross-block "甲乙丙丁🚀\nSec", read `selectedTextRange` (two `.endpointToken`s), write it straight back, and verify text is preserved!
      let crossStart = vcCjk.textHostView.position(from: posFirst!, offset: -(posFirst?.utf16Offset ?? 0))!
      let crossEnd = vcCjk.textHostView.closestPosition(to: CGPoint(x: baseX, y: p2Y))!
      vcCjk.textHostView.selectedTextRange = vcCjk.textHostView.textRange(from: crossStart, to: crossEnd)
      vcCjk.textHostView.copy(nil)
      let expectedCross = vcCjk.textHostView.lastCopiedText ?? ""
      requireS3(
        expectedCross.hasPrefix("甲乙丙丁🚀\nS"),
        "cross-block CJK selection setup must span both paragraphs (got '\(expectedCross)')"
      )
      let readBackRange = vcCjk.textHostView.selectedTextRange!
      vcCjk.textHostView.selectedTextRange = readBackRange
      vcCjk.textHostView.copy(nil)
      let afterRoundtrip = vcCjk.textHostView.lastCopiedText ?? ""
      requireS3(
        afterRoundtrip == expectedCross,
        "writing back dual-endpointToken selectedTextRange must preserve cross-block selection '\(expectedCross)', got '\(afterRoundtrip)'"
      )
    }

    smokeLog("PASS [5/8]: MetalHostViewController E2E UITextInteraction, document drag, multi-MIME clipboard, readonly mask, BiDi, soft-wrap, and keyboard scroll passed")
  }

  /// Selects a word, raises the keyboard, and taps Dismiss on the keyboard toolbar.
  @MainActor
  private static func dismissKeyboardOverSelectedWord(_ host: OpaquePointer, _ canvas: MetalHostView) {
    _ = affine_ios_host_render_frame(host, 1.0)
    requireS3(canvas.becomeFirstResponder(), "The canvas must accept editing focus")
    requireS3(affine_ios_host_select_word_at_point(host, 120, 210), "Select a word in the showcase")

    let keyboardHeight: Float = 336
    var insets = AffineWindowInsets()
    insets.ime_bottom = keyboardHeight
    affine_ios_host_set_insets(host, insets)
    _ = affine_ios_host_render_frame(host, 2.0)

    // Tap Dismiss at the right end of the 52-point keyboard toolbar.
    let x = Float(canvas.bounds.maxX) - 26
    let y = Float(canvas.bounds.maxY) - keyboardHeight - 26
    affine_ios_host_touch_event(host, 1, 0, x, y, 2010)
    affine_ios_host_touch_event(host, 1, 2, x, y, 2026)
    insets.ime_bottom = 0
    affine_ios_host_set_insets(host, insets)
    _ = affine_ios_host_render_frame(host, 3.0)

    let selection = affine_ios_host_document_selection_snapshot(host)
    requireS3(
      selection.has_selection && !selection.is_collapsed && (selection.start_visible || selection.end_visible),
      "Dismissing the keyboard must leave a visible range"
    )
    requireS3(!affine_ios_host_wants_software_keyboard(host), "Dismiss must hide the keyboard")
  }

  @MainActor
  static func testSelectionSyncKeepsDismissedKeyboardHidden() {
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    let controller = MetalHostViewController(root: .pageEditor)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    window.layoutIfNeeded()
    controller.view.layoutIfNeeded()
    defer { window.isHidden = true }
    guard let host = controller.hostPointer else {
      requireS3(false, "Selection sync test needs an editor host")
      return
    }
    let canvas = controller.textHostView
    dismissKeyboardOverSelectedWord(host, canvas)
    requireS3(canvas.resignFirstResponder(), "The canvas must give up first responder")

    controller.syncDocumentSelectionFromEditor()
    requireS3(
      canvas.isFirstResponder && canvas.inputView != nil && !affine_ios_host_wants_software_keyboard(host),
      "Selection sync must regain first responder and keep the keyboard hidden"
    )

    requireS3(canvas.resignFirstResponder() && canvas.becomeFirstResponder(), "The canvas must accept editing focus again")
    requireS3(
      canvas.inputView == nil && affine_ios_host_wants_software_keyboard(host),
      "Editing focus must restore the system keyboard"
    )
    _ = canvas.resignFirstResponder()
  }

  private final class StubGesture: UIGestureRecognizer {
    private let stubState: State
    init(name: String, state: State) {
      stubState = state
      super.init(target: nil, action: nil)
      self.name = name
    }
    override var state: State {
      get { stubState }
      set {}
    }
  }

  private final class StubTouch: UITouch {
    private let point: CGPoint
    private let gesture: UIGestureRecognizer
    init(point: CGPoint, gesture: UIGestureRecognizer) {
      self.point = point
      self.gesture = gesture
      super.init()
    }
    override func location(in view: UIView?) -> CGPoint { point }
    override var timestamp: TimeInterval { 4.0 }
    override var tapCount: Int { 1 }
    override var gestureRecognizers: [UIGestureRecognizer]? { [gesture] }
  }

  /// UIKit cancels the touch of a tap on selected text and leaves the selection unchanged.
  @MainActor
  static func testOnlyTextInteractionTapRestoresDismissedKeyboard() {
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    let controller = MetalHostViewController(root: .pageEditor)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    window.layoutIfNeeded()
    controller.view.layoutIfNeeded()
    defer { window.isHidden = true }
    guard let host = controller.hostPointer else {
      requireS3(false, "Text tap test needs an editor host")
      return
    }
    let canvas = controller.textHostView
    dismissKeyboardOverSelectedWord(host, canvas)
    let tap = "UITextInteractionNameSingleTap"
    let cases: [(label: String, name: String, state: UIGestureRecognizer.State, readonly: Bool, restores: Bool)] = [
      ("selection handle drag", "UITextInteractionNameRangeAdjustment", .began, false, false),
      ("back swipe", "edge", .began, false, false),
      ("failed tap", tap, .failed, false, false),
      ("read-only tap", tap, .ended, true, false),
      ("tap", tap, .began, false, true),
    ]
    for c in cases {
      affine_ios_host_set_page_readonly(host, c.readonly)
      let before = affine_ios_host_document_selection_snapshot(host)
      let point = CGPoint(
        x: CGFloat(before.start_caret.x + before.end_caret.x) / 2,
        y: CGFloat(before.start_caret.y + before.start_caret.height / 2)
      )
      requireS3(controller.shouldLetTextInteractionOwnTouch(at: point), "\(c.label): UIKit owns the touch")
      let touch = StubTouch(point: point, gesture: StubGesture(name: c.name, state: c.state))
      canvas.touchesBegan([touch], with: nil)
      canvas.touchesCancelled([touch], with: nil)
      let after = affine_ios_host_document_selection_snapshot(host)
      requireS3(after.has_selection && !after.is_collapsed, "\(c.label): the word must stay selected")
      requireS3(
        affine_ios_host_wants_software_keyboard(host) == c.restores && (canvas.inputView == nil) == c.restores,
        "\(c.label): keyboard restore must be \(c.restores)"
      )
    }
    _ = canvas.resignFirstResponder()
  }

  /// Counts each `UIEditMenuInteraction.presentEditMenu(with:)` call while `body` runs.
  @MainActor
  private static func countingEditMenus(_ body: (_ count: () -> Int) async throws -> Void) async throws {
    typealias Present = @convention(c) (AnyObject, Selector, AnyObject) -> Void
    let selector = #selector(UIEditMenuInteraction.presentEditMenu(with:))
    guard let method = class_getInstanceMethod(UIEditMenuInteraction.self, selector) else {
      requireS3(false, "UIEditMenuInteraction must present menus")
      return
    }
    let original = method_getImplementation(method)
    let present = unsafeBitCast(original, to: Present.self)
    var count = 0
    let counting: @convention(block) (AnyObject, AnyObject) -> Void = { interaction, configuration in
      count += 1
      present(interaction, selector, configuration)
    }
    let replacement = imp_implementationWithBlock(counting)
    method_setImplementation(method, replacement)
    defer {
      method_setImplementation(method, original)
      imp_removeBlock(replacement)
    }
    try await body { count }
  }

  /// A sheet that captures input ends the menu requests of the selection under it. The selection
  /// comes back without a menu, and a new request and the end of a scroll show the menu again.
  @MainActor
  static func testSheetExpiresMenuRequestsAndKeepsSelection() async throws {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent("sheet-menu-\(UUID())")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: directory) }
    let workspaceID = try prepareLocalWorkspace(directory)
    let key = LegacyLocalStorageProbe.localWorkspaceKey
    let bootstrap = HostBootstrapCoordinator(documentsDirectory: directory)
    _ = try bootstrap.applySnapshot(LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost", length: 1, keys: [key],
      entries: [key: "[\"\(workspaceID)\"]"], idbAccessCount: 0
    ))
    let controller = MetalHostViewController(bootstrapCoordinator: bootstrap)
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer {
      window.isHidden = true
      window.rootViewController = nil
    }
    controller.view.layoutIfNeeded()
    controller.retryBootstrapIfNeeded()
    controller.renderFrameNow()
    guard let host = controller.hostPointer else {
      requireS3(false, "Sheet menu test needs a shell host")
      return
    }
    let canvas = controller.textHostView

    var touchID: UInt64 = 0
    func touch(_ phase: UInt8, _ point: CGPoint) {
      let ms = UInt64(CACurrentMediaTime() * 1000)
      affine_ios_host_touch_event(host, touchID, phase, Float(point.x), Float(point.y), ms)
    }
    func tap(_ prefix: String) {
      guard let point = shellNodeCenter(host, prefix) else {
        requireS3(false, "shell node \(prefix) must be published with bounds")
        return
      }
      touchID += 1
      touch(0, point)
      touch(2, point)
      controller.renderFrameNow()
    }
    // The controller presents a menu on the next turn of the main queue.
    func settle() async {
      controller.renderFrameNow()
      controller.syncDocumentSelectionFromEditor()
      await withCheckedContinuation { next in DispatchQueue.main.async { next.resume() } }
    }
    func selection() -> AffineDocumentSelectionSnapshot { affine_ios_host_document_selection_snapshot(host) }

    tap("mobile.home.doc.")
    await waitForPageBlocks(host) { controller.renderFrameNow() }
    guard let block = shellNodeCenter(host, "mobile.page.block.") else { return }

    func scroll(by dy: CGFloat, _ label: String) async {
      let end = CGPoint(x: block.x, y: block.y + dy)
      touchID += 1
      touch(0, block)
      touch(1, end)
      await settle()
      requireS3(selection().menu_suppressed_for_motion, "\(label): a scroll must hide the menu")
      touch(3, end)
      await settle()
      requireS3(!selection().menu_suppressed_for_motion, "\(label): the scroll must end")
    }

    try await countingEditMenus { menus in
      for pending in [false, true] {
        let label = pending ? "pending request" : "shown request"
        let before = menus()
        requireS3(
          affine_ios_host_select_word_at_point(host, 40, Float(block.y)),
          "\(label): select a word of the page"
        )
        await settle()
        requireS3(menus() == before + 1, "\(label): a selection gesture must show the menu")
        if pending {
          // A sync during the gesture of UIKit does not take its request.
          affine_ios_host_bump_selection_menu_request_seq(host)
        }
        let requested = selection()
        requireS3(requested.has_selection && !requested.is_collapsed, "\(label): the word must be selected")
        let shown = menus()

        tap("mobile.page.more_btn")
        await settle()
        let covered = selection()
        requireS3(!covered.has_selection && covered.action_mask == 0, "\(label): the sheet must capture input")
        requireS3(affine_ios_host_handle_back(host), "\(label): back must close the sheet")
        await settle()
        await settle()
        let restored = selection()
        requireS3(restored.has_selection && !restored.is_collapsed, "\(label): the word must stay selected")
        requireS3(canvas.isFirstResponder, "\(label): the canvas must be first responder")
        requireS3(menus() == shown, "\(label): a closed sheet must show no menu, got \(menus() - shown)")
        if #available(iOS 17, *) {
          let displays = canvas.interactions.compactMap { $0 as? UITextSelectionDisplayInteraction }
          requireS3(!displays.isEmpty, "\(label): iOS 17+ must install UITextSelectionDisplayInteraction")
          requireS3(
            displays.allSatisfy(\.isActivated),
            "\(label): a closed sheet must activate the selection display once"
          )
          displays.forEach { $0.isActivated = false }
          await settle()
          requireS3(
            displays.allSatisfy { !$0.isActivated },
            "\(label): a later sync must not activate the selection display again"
          )
          displays.forEach { $0.isActivated = true }
        }

        await scroll(by: -24, label)
        requireS3(menus() == shown, "\(label): a scroll must not bring back an expired menu")

        // UIKit reports a finished gesture on the same selection.
        affine_ios_host_bump_selection_menu_request_seq(host)
        await settle()
        requireS3(menus() == shown + 1, "\(label): a new request must show the menu")

        await scroll(by: 24, label)
        requireS3(menus() == shown + 2, "\(label): the menu must return after the scroll")
      }
    }
    _ = canvas.resignFirstResponder()
    smokeLog("PASS: a sheet expires menu requests, and gestures and scrolls still show the menu")
  }

  /// 6. S6 native GPU PlaygroundView mount: zero HostTextPreviewView, live CAMetalLayer,
  ///    H-S1 zero backingText copy (Markdown `# ` + `[[` -> `@`), H-S2 inputDelegate notifications,
  ///    newline block split & block-start deleteBackward merge, and T1 Stage-1 touch readonly.
  @MainActor
  static func testS6NativeEditorMountImeAndStageOneReadonly() async throws {
    let vc = MetalHostViewController(root: .pageEditor)
    vc.view.frame = CGRect(x: 0, y: 0, width: 390, height: 844)
    vc.loadViewIfNeeded()
    vc.view.layoutIfNeeded()
    guard let handle = vc.hostPointer else {
      requireS3(false, "MetalHostViewController must initialize hostHandle")
      return
    }

    // Verify Metal GPU layer is attached directly to hostView (zero HostTextPreviewView class exists).
    let hasMetalSublayer = (vc.textHostView.layer.sublayers ?? []).contains { $0 is CAMetalLayer }
    requireS3(hasMetalSublayer, "MetalRenderer CAMetalLayer must be attached to MetalHostView")

    // Live MetalRenderer CAMetalLayer attached as sublayer on iOS.
    let rawMetal = affine_ios_host_metal_layer(handle)
    requireS3(rawMetal != nil, "affine_ios_host_metal_layer must return MetalRenderer CAMetalLayer")

    // Stage-1 touch defaults: Phone & Tablet default to edgeless_readonly + database_readonly.
    requireS3(affine_ios_host_edgeless_readonly(handle), "iOS touch host must default edgeless_readonly = true")
    requireS3(affine_ios_host_database_readonly(handle), "iOS touch host must default database_readonly = true")

    // Reset to empty doc for authoritative H-S1 / H-S2 IME verification.
    affine_ios_host_reset_empty_doc(handle)
    let seqBefore = affine_ios_host_text_input_change_seq(handle)
    vc.textHostView.insertText("# Heading")
    let seqAfter = affine_ios_host_text_input_change_seq(handle)
    requireS3(seqAfter > seqBefore, "H-S2: editor text mutation must advance text_input_change_seq")
    let fullRange = vc.textHostView.textRange(
      from: vc.textHostView.beginningOfDocument,
      to: vc.textHostView.endOfDocument
    )
    let readBack = fullRange.flatMap { vc.textHostView.text(in: $0) } ?? ""
    requireS3(readBack.contains("Heading"), "H-S1: UITextInput must read authoritative editor text, got '\(readBack)'")

    // Block split on newline + block-start deleteBackward merge.
    vc.textHostView.insertText("\n")
    requireS3(
      vc.textHostView.currentAuthoritativeUtf16Units.isEmpty,
      "insertText(\"\\n\") must split into an empty focused next block"
    )
    let afterSplitRange = vc.textHostView.textRange(
      from: vc.textHostView.beginningOfDocument,
      to: vc.textHostView.endOfDocument
    )
    let afterSplit = afterSplitRange.flatMap { vc.textHostView.text(in: $0) } ?? ""
    requireS3(
      afterSplit.contains("Heading"),
      "full-document beginningOfDocument..endOfDocument must span all blocks after split, got '\(afterSplit)'"
    )
    // Value equality & hashing on AffineTextPosition / AffineTextRange (NSObject equivalence contract).
    let pA = AffineTextPosition(utf16Offset: 3, blockOrder: 1, endpointToken: 42)
    let pB = AffineTextPosition(utf16Offset: 3, blockOrder: 1, endpointToken: 42)
    let pSameTokMovedBlock = AffineTextPosition(utf16Offset: 3, blockOrder: 2, endpointToken: 42)
    let pDiffTokSameCoords = AffineTextPosition(utf16Offset: 3, blockOrder: 1, endpointToken: 99)
    let pZeroTok = AffineTextPosition(utf16Offset: 3, blockOrder: 1, endpointToken: 0)
    let pC = AffineTextPosition(utf16Offset: 4, blockOrder: 1, endpointToken: 43)
    requireS3(pA.isEqual(pB) && pA.hash == pB.hash && !pA.isEqual(pC), "AffineTextPosition must implement value isEqual/hash")
    requireS3(
      pA.isEqual(pSameTokMovedBlock) && pA.hash == pSameTokMovedBlock.hash,
      "AffineTextPosition with identical non-zero endpointToken must stay equal with equal hash across blockOrder changes"
    )
    requireS3(
      !pA.isEqual(pDiffTokSameCoords) && !pA.isEqual(pZeroTok),
      "AffineTextPosition with distinct endpointTokens must never compare equal even at same coordinates"
    )
    let rA = AffineTextRange(startPos: pA, endPos: pC)
    let rB = AffineTextRange(startPos: pB, endPos: pC)
    requireS3(rA.isEqual(rB) && rA.hash == rB.hash, "AffineTextRange must implement value isEqual/hash")

    // Surrogate pair / grapheme cluster characterUnitRange & characterRange(at:) must not split 🚀.
    affine_ios_host_reset_empty_doc(handle)
    vc.textHostView.insertText("甲🚀乙")
    _ = affine_ios_host_render_frame(handle, 1.0)
    if let caretEnd = vc.textHostView.selectedTextRange?.start,
      let emojiPos = vc.textHostView.position(from: caretEnd, offset: -3) as? AffineTextPosition,
      let unitRange = vc.textHostView.characterUnitRange(at: emojiPos)
    {
      let unitText = vc.textHostView.text(in: unitRange) ?? ""
      requireS3(
        unitText == "🚀" && unitRange.utf16Range.length == 2,
        "characterUnitRange at 🚀 must return full 2-UTF16 surrogate pair, got '\(unitText)' len=\(unitRange.utf16Range.length)"
      )
    } else {
      requireS3(false, "characterUnitRange must resolve 🚀 surrogate pair position")
    }

    // Code block focus must switch autocorrectionType to .no (wantsCodeInput regression guard).
    affine_ios_host_reset_empty_doc(handle)
    requireS3(vc.textHostView.autocorrectionType == .default, "Prose block must default autocorrectionType to .default")
    vc.textHostView.insertText("``` ")
    requireS3(
      vc.textHostView.autocorrectionType == .no && vc.textHostView.autocapitalizationType == .none,
      "Code block focus must set autocorrectionType == .no and autocapitalizationType == .none"
    )
    affine_ios_host_reset_empty_doc(handle)
    vc.textHostView.insertText("# Heading")
    vc.textHostView.insertText("\n")

    vc.textHostView.deleteBackward()
    let afterMergeRange = vc.textHostView.textRange(
      from: vc.textHostView.beginningOfDocument,
      to: vc.textHostView.endOfDocument
    )
    let afterMerge = afterMergeRange.flatMap { vc.textHostView.text(in: $0) } ?? ""
    requireS3(afterMerge.contains("Heading"), "deleteBackward at block start must merge back, got '\(afterMerge)'")

    // Verify non-zero safe-area insets (top=59pt, bottom=34pt) keep hostView,
    // selectionOverlayView, and caretRect in one shared (0, 0) safe-area frame.
    let safeWindow = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    let vcSafe = MetalHostViewController(root: .pageEditor)
    vcSafe.additionalSafeAreaInsets = UIEdgeInsets(top: 59, left: 0, bottom: 34, right: 0)
    safeWindow.rootViewController = vcSafe
    safeWindow.isHidden = false
    safeWindow.layoutIfNeeded()
    vcSafe.view.layoutIfNeeded()
    requireS3(
      abs(vcSafe.textHostView.frame.origin.y - vcSafe.view.safeAreaInsets.top) < 0.5
        && vcSafe.view.safeAreaInsets.top >= 59.0
        && abs(
          vcSafe.textHostView.frame.height
            - (vcSafe.view.bounds.height - vcSafe.view.safeAreaInsets.top - vcSafe.view.safeAreaInsets.bottom)
        ) < 0.5,
      "hostView must be framed inside safeAreaInsets (insets=\(vcSafe.view.safeAreaInsets), got \(vcSafe.textHostView.frame))"
    )
    if let safeHandle = vcSafe.hostPointer {
      affine_ios_host_reset_empty_doc(safeHandle)
      vcSafe.textHostView.insertText("SafeArea")
      let c0 = vcSafe.textHostView.caretRect(for: AffineTextPosition(utf16Offset: 0))
      let c8 = vcSafe.textHostView.caretRect(for: AffineTextPosition(utf16Offset: 8))
      requireS3(c8.minX > c0.minX, "caretRect in safe-area hostView must advance horizontally")

      // UIKit IME contract: Pinyin/Kana setMarkedText -> setMarkedText -> insertText
      // must NOT echo textWillChange/textDidChange back to UITextInputDelegate, whereas
      // editor-initiated/external mutations MUST notify it.
      final class CountingInputDelegate: NSObject, UITextInputDelegate {
        var textWillChangeCount = 0
        var textDidChangeCount = 0
        var selectionWillChangeCount = 0
        var selectionDidChangeCount = 0
        func selectionWillChange(_ textInput: UITextInput?) { selectionWillChangeCount += 1 }
        func selectionDidChange(_ textInput: UITextInput?) { selectionDidChangeCount += 1 }
        func textWillChange(_ textInput: UITextInput?) { textWillChangeCount += 1 }
        func textDidChange(_ textInput: UITextInput?) { textDidChangeCount += 1 }
        @available(iOS 18.4, *)
        func conversationContext(_ context: UIConversationContext?, didChange textInput: (any UITextInput)?) {}
      }
      affine_ios_host_reset_empty_doc(safeHandle)
      let countingDelegate = CountingInputDelegate()
      vcSafe.textHostView.inputDelegate = countingDelegate
      vcSafe.textHostView.setMarkedText("ni", selectedRange: NSRange(location: 2, length: 0))
      vcSafe.textHostView.setMarkedText("nihao", selectedRange: NSRange(location: 5, length: 0))
      vcSafe.textHostView.insertText("你好")
      requireS3(
        countingDelegate.textWillChangeCount == 0 && countingDelegate.textDidChangeCount == 0,
        "IME-originated Pinyin sequence must trigger 0 textWillChange/textDidChange callbacks (got will=\(countingDelegate.textWillChangeCount), did=\(countingDelegate.textDidChangeCount))"
      )
      // Single-Writer contract: UIKit calling setSelectedTextRange must NOT synchronously echo
      // selectionWillChange/selectionDidChange back into inputDelegate.
      let selWillBefore = countingDelegate.selectionWillChangeCount
      let selDidBefore = countingDelegate.selectionDidChangeCount
      vcSafe.textHostView.selectedTextRange = AffineTextRange(utf16Range: NSRange(location: 0, length: 2))
      requireS3(
        countingDelegate.selectionWillChangeCount == selWillBefore
          && countingDelegate.selectionDidChangeCount == selDidBefore,
        "setSelectedTextRange must not synchronously echo selectionWillChange/selectionDidChange"
      )
      // External editor mutation (reset / shortcut) MUST notify inputDelegate.
      affine_ios_host_reset_empty_doc(safeHandle)
      requireS3(
        countingDelegate.textWillChangeCount > 0 || countingDelegate.selectionDidChangeCount > 0,
        "External editor mutation must notify UITextInputDelegate"
      )
      vcSafe.textHostView.inputDelegate = nil
      // Code input mode disables autocorrection, autocapitalization, smart quotes, and smart dashes.
      affine_ios_host_reset_empty_doc(safeHandle)
      requireS3(
        !affine_ios_host_wants_code_input(safeHandle)
          && vcSafe.textHostView.autocorrectionType == .default
          && vcSafe.textHostView.autocapitalizationType == .sentences,
        "prose paragraph must use default autocorrection and sentence capitalization"
      )
      vcSafe.textHostView.insertText("``` ")
      requireS3(
        affine_ios_host_wants_code_input(safeHandle)
          && vcSafe.textHostView.autocorrectionType == .no
          && vcSafe.textHostView.autocapitalizationType == .none
          && vcSafe.textHostView.smartQuotesType == .no
          && vcSafe.textHostView.smartDashesType == .no,
        "code block must disable autocorrection, autocapitalization, smart quotes, and smart dashes"
      )

      // Forwarded empty-tail tap regression guard (5 consecutive rounds):
      // tapping below the last block must route to Rust (shouldLetTextInteractionOwnTouch == false),
      // append/focus the trailing paragraph, and raise software keyboard (isFirstResponder == true).
      safeWindow.makeKeyAndVisible()
      for round in 1...5 {
        affine_ios_host_reset_empty_doc(safeHandle)
        vcSafe.textHostView.insertText("First paragraph \(round)")
        _ = affine_ios_host_render_frame(safeHandle, Double(round))
        _ = vcSafe.textHostView.resignFirstResponder()
        requireS3(!vcSafe.textHostView.isFirstResponder, "round \(round): must resign before empty-tail tap")
        let tailPoint = CGPoint(x: 195.0, y: 620.0)
        requireS3(
          !vcSafe.shouldLetTextInteractionOwnTouch(at: tailPoint),
          "round \(round): empty page tail tap must forward immediately to Rust"
        )
        let touchId = UInt64(900 + round)
        let tapStartMs = touchId * 1000
        affine_ios_host_touch_event(safeHandle, touchId, 0, Float(tailPoint.x), Float(tailPoint.y), tapStartMs)
        affine_ios_host_touch_event(safeHandle, touchId, 2, Float(tailPoint.x), Float(tailPoint.y), tapStartMs + 16)
        vcSafe.textHostView.handleForwardedTouchCompletion(endedEditableTap: true)
        requireS3(
          affine_ios_host_wants_software_keyboard(safeHandle)
            && vcSafe.textHostView.isFirstResponder
            && vcSafe.textHostView.inputView == nil,
          "round \(round): empty-tail tap must raise software keyboard (wantsKb=\(affine_ios_host_wants_software_keyboard(safeHandle)), isFR=\(vcSafe.textHostView.isFirstResponder))"
        )
        vcSafe.textHostView.insertText("Tail line \(round)")
        let docRange = vcSafe.textHostView.textRange(
          from: vcSafe.textHostView.beginningOfDocument,
          to: vcSafe.textHostView.endOfDocument
        )
        let fullText = docRange.flatMap { vcSafe.textHostView.text(in: $0) } ?? ""
        requireS3(
          fullText.contains("Tail line \(round)"),
          "round \(round): typing after empty-tail tap must write into newly focused paragraph, got '\(fullText)'"
        )
      }
    }

    // Verify the zero-CocoaPods iOS Native Islands (Atomic SQLite ShareExtension and Paywall).
    requireS3(
      ShareExtensionBridge.appGroupIdentifier == "group.app.affine.pro"
        && ShareExtensionBridge.inboxDirectoryName == "ShareInbox"
        && ShareExtensionBridge.attachmentsDirectoryName == "Attachments"
        && ShareExtensionBridge.invalidDirectoryName == "Invalid",
      "ShareExtension must align 1:1 with group.app.affine.pro/ShareInbox/{Attachments,Invalid}"
    )
    let tempInbox = FileManager.default.temporaryDirectory
      .appendingPathComponent("affine-ios-s6-share-\(UUID().uuidString)", isDirectory: true)
      .appendingPathComponent("ShareInbox", isDirectory: true)
    let tempShareDocs = FileManager.default.temporaryDirectory
      .appendingPathComponent("affine-ios-s6-share-docs-\(UUID().uuidString)", isDirectory: true)
    defer {
      try? FileManager.default.removeItem(at: tempInbox.deletingLastPathComponent())
      try? FileManager.default.removeItem(at: tempShareDocs)
    }
    try! FileManager.default.createDirectory(at: tempShareDocs, withIntermediateDirectories: true)
    let shareBridge = ShareExtensionBridge(inboxDirectory: tempInbox)

    // Cold-start regression guards:
    // (a) Single-tap on prose at cold start (`wants_software_keyboard == false`): UIKit calls
    //     `becomeFirstResponder()` (which initially queries `inputView` -> `emptyInputView`),
    //     immediately followed by `setSelectedTextRange:` placing a collapsed caret on prose ->
    //     `reloadInputViews()` must promote `inputView` to `nil` (real system keyboard!).
    let coldEditWindow = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    let vcColdEdit = MetalHostViewController(root: .pageEditor)
    coldEditWindow.rootViewController = vcColdEdit
    coldEditWindow.makeKeyAndVisible()
    coldEditWindow.layoutIfNeeded()
    vcColdEdit.view.layoutIfNeeded()
    if let coldEditPtr = vcColdEdit.hostPointer {
      _ = affine_ios_host_render_frame(coldEditPtr, 1.0)
      requireS3(
        !affine_ios_host_wants_software_keyboard(coldEditPtr) && !vcColdEdit.textHostView.isFirstResponder,
        "cold-start showcase must start with wants_software_keyboard == false and isFirstResponder == false"
      )
      requireS3(vcColdEdit.textHostView.becomeFirstResponder(), "cold-start hostView must becomeFirstResponder on tap")
      let prosePt = CGPoint(x: 120.0, y: 210.0)
      if let hitCaretPos = vcColdEdit.textHostView.closestPosition(to: prosePt),
        let collapsedTapRange = vcColdEdit.textHostView.textRange(from: hitCaretPos, to: hitCaretPos)
      {
        vcColdEdit.textHostView.selectedTextRange = collapsedTapRange
      } else {
        requireS3(false, "closestPosition must hit showcase prose at \(prosePt)")
      }
      requireS3(
        vcColdEdit.textHostView.isFirstResponder
          && affine_ios_host_wants_software_keyboard(coldEditPtr)
          && vcColdEdit.textHostView.inputView == nil,
        "cold-start single-tap on prose must reload inputView to nil so system keyboard appears"
      )
      vcColdEdit.syncDocumentSelectionFromEditor()
      if #available(iOS 17, *) {
        let displays = vcColdEdit.textHostView.interactions.compactMap { $0 as? UITextSelectionDisplayInteraction }
        requireS3(
          !displays.isEmpty && displays.allSatisfy { $0.isActivated },
          "first visible editable collapsed caret on first responder must activate UITextSelectionDisplayInteraction"
        )
      }
      _ = vcColdEdit.textHostView.resignFirstResponder()
    }

    // (b) Cold-start `affine_ios_host_set_page_readonly(true)` with zero display-link ticks:
    //     `textInteraction` must switch to `.nonEditable` synchronously BEFORE the first touch
    //     (never tearing down `.editable` mid-gesture on the first double-tap!), and selecting
    //     the word at `(x, y)` via `UITextInputTokenizer` + `selectedTextRange` must succeed.
    let coldRoWindow = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    let vcColdRo = MetalHostViewController(root: .pageEditor)
    coldRoWindow.rootViewController = vcColdRo
    coldRoWindow.makeKeyAndVisible()
    coldRoWindow.layoutIfNeeded()
    vcColdRo.view.layoutIfNeeded()
    if let coldRoPtr = vcColdRo.hostPointer {
      _ = affine_ios_host_render_frame(coldRoPtr, 1.0)
      requireS3(
        !affine_ios_host_document_selection_snapshot(coldRoPtr).has_selection,
        "cold-start readonly test must start with has_selection == false"
      )
      affine_ios_host_set_page_readonly(coldRoPtr, true)
      requireS3(
        vcColdRo.isTextInteractionReadonlyForTesting,
        "affine_ios_host_set_page_readonly(true) must synchronously switch UITextInteraction to .nonEditable before any touch"
      )
      let roWordPt = CGPoint(x: 120.0, y: 210.0)
      _ = vcColdRo.textHostView.becomeFirstResponder()
      if let roPos = vcColdRo.textHostView.closestPosition(to: roWordPt),
        let roCollapsedRange = vcColdRo.textHostView.textRange(from: roPos, to: roPos),
        let wordRange = vcColdRo.textHostView.tokenizer.rangeEnclosingPosition(
          roPos,
          with: .word,
          inDirection: UITextDirection(rawValue: UITextStorageDirection.forward.rawValue)
        )
      {
        vcColdRo.textHostView.selectedTextRange = roCollapsedRange
        vcColdRo.syncDocumentSelectionFromEditor()
        if #available(iOS 17, *) {
          let displays = vcColdRo.textHostView.interactions.compactMap { $0 as? UITextSelectionDisplayInteraction }
          requireS3(
            !displays.isEmpty && displays.allSatisfy { !$0.isActivated },
            "readonly collapsed caret must not activate UITextSelectionDisplayInteraction"
          )
        }
        vcColdRo.textHostView.selectedTextRange = wordRange
        vcColdRo.syncDocumentSelectionFromEditor()
        let roSnap = affine_ios_host_document_selection_snapshot(coldRoPtr)
        let roSelectedText = vcColdRo.textHostView.selectedTextRange.flatMap { vcColdRo.textHostView.text(in: $0) } ?? ""
        requireS3(
          roSnap.has_selection && !roSnap.is_collapsed && !roSelectedText.isEmpty && vcColdRo.textHostView.inputView != nil,
          "cold-start readonly first double-tap word selection must select non-empty word with suppressed keyboard (got '\(roSelectedText)')"
        )
        if #available(iOS 17, *) {
          let displays = vcColdRo.textHostView.interactions.compactMap { $0 as? UITextSelectionDisplayInteraction }
          requireS3(
            !displays.isEmpty && displays.allSatisfy { $0.isActivated },
            "readonly visible range selection must still activate UITextSelectionDisplayInteraction"
          )
        }
        vcColdRo.textHostView.selectedTextRange = roCollapsedRange
        _ = vcColdRo.textHostView.resignFirstResponder()
        affine_ios_host_set_page_readonly(coldRoPtr, false)
        vcColdRo.syncDocumentSelectionFromEditor()
        if #available(iOS 17, *) {
          let displays = vcColdRo.textHostView.interactions.compactMap { $0 as? UITextSelectionDisplayInteraction }
          requireS3(
            !vcColdRo.textHostView.isFirstResponder && !displays.isEmpty && displays.allSatisfy { !$0.isActivated },
            "editable collapsed caret while not first responder must not activate UITextSelectionDisplayInteraction"
          )
        }
        requireS3(vcColdRo.textHostView.becomeFirstResponder(), "re-enabled editable hostView must becomeFirstResponder")
        vcColdRo.syncDocumentSelectionFromEditor()
        if #available(iOS 17, *) {
          let displays = vcColdRo.textHostView.interactions.compactMap { $0 as? UITextSelectionDisplayInteraction }
          requireS3(
            !displays.isEmpty && displays.allSatisfy { $0.isActivated },
            "deferred one-shot activation must activate UITextSelectionDisplayInteraction once hostView becomes first responder"
          )
        }
      } else {
        requireS3(false, "cold-start readonly tokenizer must resolve word range at \(roWordPt)")
      }
      _ = vcColdRo.textHostView.resignFirstResponder()
    }

    // 1) Real ShareInboxStore layout: ShareInbox/<id>.json + ShareInbox/Attachments/<id>/x.pdf (9 bytes)
    //    + schemaVersion 1 legacy envelope (no importAttemptId) + schemaVersion 99 future envelope (preserved).
    let pdf9Bytes = Data("%PDF-1.4\n".utf8)
    requireS3(pdf9Bytes.count == 9, "test PDF fixture must be 9 bytes")
    let shareItem = ShareInboxItem(
      id: "ios-share-1",
      documentId: "share-doc-url",
      title: "AFFiNE",
      content: ShareInboxContent(kind: .url, url: "https://affine.pro", text: nil),
      target: ShareInboxTarget(
        workspaceId: "ws-share-1",
        workspaceFlavour: "local",
        tagIds: [],
        collectionId: nil
      )
    )
    let pdfShareItem = ShareInboxItem(
      id: "ios-share-pdf-1",
      documentId: "share-doc-pdf",
      title: "Spec",
      content: ShareInboxContent(kind: .pdf, url: nil, text: nil),
      attachments: [
        ShareInboxAttachment(
          fileName: "x.pdf",
          mimeType: "application/pdf",
          relativePath: "ios-share-pdf-1/x.pdf"
        ),
      ]
    )
    let staged = try! shareBridge.stageItem(shareItem)
    let stagedPdf = try! shareBridge.stageItem(
      pdfShareItem,
      attachmentBlobs: ["ios-share-pdf-1/x.pdf": pdf9Bytes]
    )
    let pdfAttDir = tempInbox.appendingPathComponent("Attachments/ios-share-pdf-1", isDirectory: true)
    let pdfAttPath = pdfAttDir.appendingPathComponent("x.pdf")

    // Legacy v1 manifest (omits schemaVersion & importAttemptId).
    let v1ManifestUrl = tempInbox.appendingPathComponent("ios-share-v1.json")
    let v1Json = """
      {
        "id": "ios-share-v1",
        "documentId": "share-doc-v1",
        "createdAt": "2026-11-28T10:00:00Z",
        "title": "Legacy v1",
        "content": { "kind": "text", "text": "Legacy v1 shared note" }
      }
      """
    try! Data(v1Json.utf8).write(to: v1ManifestUrl, options: .atomic)

    // Future schemaVersion 99 manifest: MUST be skipped and preserved untouched.
    let v99ManifestUrl = tempInbox.appendingPathComponent("ios-share-v99.json")
    let v99Json = """
      {
        "schemaVersion": 99,
        "importAttemptId": "future-attempt",
        "id": "ios-share-v99",
        "documentId": "share-doc",
        "createdAt": "2026-11-28T11:00:00Z",
        "title": "Future",
        "content": { "kind": "text", "text": "Future format" }
      }
      """
    try! Data(v99Json.utf8).write(to: v99ManifestUrl, options: .atomic)

    requireS3(
      FileManager.default.fileExists(atPath: staged.path)
        && FileManager.default.fileExists(atPath: stagedPdf.path)
        && FileManager.default.fileExists(atPath: pdfAttPath.path)
        && FileManager.default.fileExists(atPath: v1ManifestUrl.path)
        && FileManager.default.fileExists(atPath: v99ManifestUrl.path),
      "ShareExtension fixtures must exist under ShareInbox/<id>.json and ShareInbox/Attachments/<id>/x.pdf"
    )

    // Precondition gate: unmounted workspace (workspace == nil) MUST consume 0 and leave every file untouched.
    let unmountedCount = shareBridge.drainAndIngestIntoHost(handle, workspace: nil)
    requireS3(
      unmountedCount == 0
        && FileManager.default.fileExists(atPath: staged.path)
        && FileManager.default.fileExists(atPath: stagedPdf.path)
        && FileManager.default.fileExists(atPath: pdfAttPath.path)
        && FileManager.default.fileExists(atPath: v1ManifestUrl.path)
        && FileManager.default.fileExists(atPath: v99ManifestUrl.path),
      "Unmounted workspace must consume 0 items and never touch ShareInbox files"
    )

    // Mount workspace and consume atomically into SQLite (blobs + updates + share_ingest_receipts).
    let shareCoord1 = HostBootstrapCoordinator(documentsDirectory: tempShareDocs)
    try! shareCoord1.applyLocalWorkspaceAllowlist(["ws-share-1"])
    let shareWs1 = shareCoord1.workspace(id: "ws-share-1")!
    affine_ios_host_reset_empty_doc(handle)
    let ingestedCount = shareBridge.drainAndIngestIntoHost(handle, workspace: shareWs1)
    requireS3(
      ingestedCount == 3,
      "ShareExtension must atomically ingest 3 items (URL + 9-byte PDF + v1 text), got \(ingestedCount)"
    )
    requireS3(
      !FileManager.default.fileExists(atPath: staged.path)
        && !FileManager.default.fileExists(atPath: stagedPdf.path)
        && !FileManager.default.fileExists(atPath: pdfAttDir.path)
        && !FileManager.default.fileExists(atPath: v1ManifestUrl.path)
        && FileManager.default.fileExists(atPath: v99ManifestUrl.path),
      "ShareExtension cleanup must remove consumed JSON + Attachments/<id>/ dir while preserving schemaVersion 99"
    )
    shareCoord1.closeAll()

    // Reopen SQLite workspace: verify exact 9-byte SHA-256 content-addressed blob in `blobs` table AND all 3 blocks in `share-doc`.
    let shareCoord2 = HostBootstrapCoordinator(documentsDirectory: tempShareDocs)
    try! shareCoord2.applyLocalWorkspaceAllowlist(["ws-share-1"])
    let shareWs2 = shareCoord2.workspace(id: "ws-share-1")!
    let expectedPdfBlobKey = ShareExtensionBridge.sha256Base64Url(pdf9Bytes)
    requireS3(
      expectedPdfBlobKey.count == 44,
      "0.27.5 blob key must be 44-char unpadded base64url SHA-256, got \(expectedPdfBlobKey)"
    )
    let readBackBlob = shareWs2.readBlob(key: expectedPdfBlobKey)
    requireS3(
      readBackBlob == pdf9Bytes,
      "Reopened SQLite blobs table must contain exact 9-byte PDF attachment under SHA-256 key, got \(String(describing: readBackBlob?.count))"
    )
    let persistedUrlSnap = shareWs2.readPageSnapshotJson(docId: "share-doc-url", clientId: 1) ?? ""
    let persistedPdfSnap = shareWs2.readPageSnapshotJson(docId: "share-doc-pdf", clientId: 1) ?? ""
    let persistedV1Snap = shareWs2.readPageSnapshotJson(docId: "share-doc-v1", clientId: 1) ?? ""
    requireS3(
      persistedUrlSnap.contains("https://affine.pro")
        && persistedUrlSnap.contains("affine:bookmark")
        && persistedPdfSnap.contains(expectedPdfBlobKey)
        && persistedPdfSnap.contains("affine:attachment")
        && persistedV1Snap.contains("Legacy v1 shared note"),
      "Reopened SQLite docs must contain Bookmark URL, SHA-256 Attachment blob reference, and v1 text"
    )
    // Active PlaygroundView text must NOT be polluted by unrelated background ShareInbox ingests.
    let activeEditorRange = vc.textHostView.textRange(
      from: vc.textHostView.beginningOfDocument,
      to: vc.textHostView.endOfDocument
    )
    let activeEditorText = activeEditorRange.flatMap { vc.textHostView.text(in: $0) } ?? ""
    requireS3(
      !activeEditorText.contains("Legacy v1 shared note"),
      "ShareInbox SQLite ingest must never dual-write into an unrelated open PlaygroundView buffer"
    )

    // Cloud-targeted or other-workspace share manifests must stay untouched when only ws-share-1 is mounted.
    let cloudTargetedUrl = try! shareBridge.stageItem(ShareInboxItem(
      id: "ios-share-cloud-1",
      documentId: "cloud-doc-1",
      title: "Cloud Target",
      content: ShareInboxContent(kind: .text, url: nil, text: "Keep for cloud sync"),
      target: ShareInboxTarget(
        workspaceId: "ws-cloud-9",
        workspaceFlavour: "affine-cloud",
        tagIds: [],
        collectionId: nil
      )
    ))
    let skippedCloud = shareBridge.drainAndIngestIntoHost(handle, workspace: shareWs2)
    requireS3(
      skippedCloud == 0 && FileManager.default.fileExists(atPath: cloudTargetedUrl.path),
      "Cloud-targeted ShareInbox manifest must remain untouched when draining local workspace"
    )
    try? FileManager.default.removeItem(at: cloudTargetedUrl)

    // Corrupt JSON and invalid URL scheme must be moved into ShareInbox/Invalid/ (zero rescan loop).
    let corruptUrl = tempInbox.appendingPathComponent("999-corrupt.json")
    try! "{not-valid-json".data(using: .utf8)!.write(to: corruptUrl)
    let rejectedUrl = try! shareBridge.stageItem(ShareInboxItem(
      id: "ios-share-bad",
      documentId: "share-doc-bad",
      title: "Bad",
      content: ShareInboxContent(kind: .url, url: "javascript:alert(1)", text: nil)
    ))
    _ = shareBridge.drainAndIngestIntoHost(handle, workspace: shareWs2)
    requireS3(!FileManager.default.fileExists(atPath: corruptUrl.path), "Corrupt JSON must be moved out of ShareInbox/")
    requireS3(!FileManager.default.fileExists(atPath: rejectedUrl.path), "Invalid scheme manifest must be moved out of ShareInbox/")
    requireS3(
      FileManager.default.fileExists(atPath: shareBridge.invalidDirectory.appendingPathComponent("999-corrupt.json").path),
      "Corrupt JSON must reside in ShareInbox/Invalid/"
    )

    // 2) SQLite COMMIT succeeded + first checkpoint_passive failed + retry -> idempotent receipt hit,
    //    target doc contains text EXACTLY ONCE (zero duplicate paragraphs).
    let idempItem = ShareInboxItem(
      id: "ios-share-idemp-1",
      documentId: "share-doc-idemp",
      title: "Idempotent",
      content: ShareInboxContent(kind: .text, url: nil, text: "UNIQUE_IDEMPOTENT_MARKER_42")
    )
    let idempFile = try! shareBridge.stageItem(idempItem)
    var checkpointCalls = 0
    shareBridge.checkpointHook = { ws in
      checkpointCalls += 1
      if checkpointCalls == 1 {
        return false // Inject first checkpoint_passive failure AFTER SQLite COMMIT succeeded.
      }
      return ws.checkpointPassive()
    }
    let firstAttempt = shareBridge.drainAndIngestIntoHost(handle, workspace: shareWs2)
    requireS3(firstAttempt == 1, "First attempt commits SQLite tx before checkpoint failure (got \(firstAttempt))")
    requireS3(
      FileManager.default.fileExists(atPath: idempFile.path),
      "Failed checkpoint_passive must leave manifest intact for idempotent retry"
    )
    let retryAttempt = shareBridge.drainAndIngestIntoHost(handle, workspace: shareWs2)
    shareBridge.checkpointHook = nil
    requireS3(retryAttempt == 0, "Retry must hit share_ingest_receipts idempotently (0 newly inserted), got \(retryAttempt)")
    requireS3(!FileManager.default.fileExists(atPath: idempFile.path), "Successful retry checkpoint must clean up manifest")
    let snapAfterRetry = shareWs2.readPageSnapshotJson(docId: "share-doc-idemp", clientId: 1) ?? ""
    let markerOccurrences = snapAfterRetry.components(separatedBy: "UNIQUE_IDEMPOTENT_MARKER_42").count - 1
    requireS3(
      markerOccurrences == 1,
      "Idempotent retry after checkpoint failure must insert text EXACTLY once, got \(markerOccurrences) in \(snapAfterRetry)"
    )
    if Bundle.main.bundleIdentifier == nil {
      let defaultManifest = try! ShareExtensionBridge().stageItem(
        ShareInboxItem(
          id: "ios-share-default-1",
          documentId: "share-doc-default",
          title: "Default share inbox",
          content: ShareInboxContent(kind: .text, url: nil, text: "Default share inbox")
        )
      )
      let count = ShareExtensionBridge().drainAndIngestIntoHost(handle, workspace: shareWs2)
      requireS3(
        count == 1 && !FileManager.default.fileExists(atPath: defaultManifest.path),
        "A new default bridge must consume the staged share"
      )
    }
    shareCoord2.closeAll()

    // 3) StoreKit 2 expiration & revocation reconciliation (`0.27.5` `PricingConfiguration` IDs):
    //    purchase -> persisted Verified -> restart -> currentEntitlements=[] clears disk & Rust ->
    //    re-purchase -> revocationDate != nil revokes immediately & deletes disk cache.
    let tempEntitlementFile = FileManager.default.temporaryDirectory
      .appendingPathComponent("affine-ios-s6-paywall-\(UUID().uuidString).json")
    defer { try? FileManager.default.removeItem(at: tempEntitlementFile) }
    let fixedNow = Date(timeIntervalSince1970: 1_800_000_000)
    let futureExp = Date(timeIntervalSince1970: 1_800_086_400)
    let paywall1 = AffinePaywallBridge(entitlementFileUrl: tempEntitlementFile)
    paywall1.attach(host: handle, now: fixedNow)
    requireS3(
      paywall1.syncProductsPayload(host: handle, payload: [[
        "product_id": "app.affine.pro.Monthly",
        "display_name": "AFFiNE Pro",
        "display_price": "$9.99",
      ]]),
      "AffinePaywall must accept allowlisted 0.27.5 StoreKit 2 product"
    )
    requireS3(paywall1.beginPurchase(host: handle, productId: "app.affine.pro.Monthly"), "beginPurchase")
    let activeSnap = PaywallEntitlementSnapshot(
      transactionId: "tx-ios-1",
      productId: "app.affine.pro.Monthly",
      jwsRepresentation: "eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln",
      expirationDate: futureExp,
      revocationDate: nil
    )
    requireS3(
      paywall1.applyVerifiedTransactionUpdate(activeSnap, host: handle, now: fixedNow),
      "AffinePaywall must verify active JWS entitlement and persist to disk"
    )
    requireS3(paywall1.stateJson(host: handle).contains("verified"), "Paywall state must be verified")
    requireS3(FileManager.default.fileExists(atPath: tempEntitlementFile.path), "Entitlement cache must exist on disk")

    // Restart fresh host: restore persisted entitlement, then reconcile against empty currentEntitlements = [].
    let vcFreshPaywall = MetalHostViewController(root: .pageEditor)
    vcFreshPaywall.view.frame = CGRect(x: 0, y: 0, width: 390, height: 844)
    vcFreshPaywall.loadViewIfNeeded()
    let paywall2 = AffinePaywallBridge(entitlementFileUrl: tempEntitlementFile)
    paywall2.attach(host: vcFreshPaywall.hostPointer!, now: fixedNow)
    let restoredPaywallJson = paywall2.stateJson(host: vcFreshPaywall.hostPointer!)
    requireS3(
      restoredPaywallJson.contains("verified")
        && restoredPaywallJson.contains("tx-ios-1")
        && restoredPaywallJson.contains("app.affine.pro.Monthly"),
      "Restarted host must restore active persisted StoreKit 2 entitlement + product_id (got \(restoredPaywallJson))"
    )
    requireS3(
      paywall2.reconcileCurrentEntitlements([], host: vcFreshPaywall.hostPointer!, now: fixedNow),
      "Reconciling empty currentEntitlements must succeed"
    )
    let clearedPaywallJson = paywall2.stateJson(host: vcFreshPaywall.hostPointer!)
    requireS3(
      !clearedPaywallJson.contains("\"phase\":\"verified\"")
        && clearedPaywallJson.contains("\"verified_transaction_id\":null")
        && !FileManager.default.fileExists(atPath: tempEntitlementFile.path),
      "Empty currentEntitlements must revoke Rust state and delete stale disk cache (got \(clearedPaywallJson))"
    )

    // Re-purchase and receive a verified transaction update with revocationDate != nil -> immediate revoke.
    requireS3(
      paywall2.applyVerifiedTransactionUpdate(activeSnap, host: vcFreshPaywall.hostPointer!, now: fixedNow),
      "Re-applying active entitlement must succeed"
    )
    let revokedSnap = PaywallEntitlementSnapshot(
      transactionId: "tx-ios-1",
      productId: "app.affine.pro.Monthly",
      jwsRepresentation: "eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln",
      expirationDate: futureExp,
      revocationDate: fixedNow
    )
    requireS3(
      paywall2.applyVerifiedTransactionUpdate(revokedSnap, host: vcFreshPaywall.hostPointer!, now: fixedNow),
      "Applying revoked transaction update must succeed"
    )
    let revokedPaywallJson = paywall2.stateJson(host: vcFreshPaywall.hostPointer!)
    requireS3(
      !revokedPaywallJson.contains("\"phase\":\"verified\"")
        && revokedPaywallJson.contains("\"verified_transaction_id\":null")
        && paywall2.activeEntitlements.isEmpty
        && !FileManager.default.fileExists(atPath: tempEntitlementFile.path),
      "Revoked transaction update must immediately clear Rust state and disk cache (got \(revokedPaywallJson))"
    )

    // Unknown product with lexically earlier transactionId ("000-unknown") alongside valid Monthly ("tx-ios-1")
    // must be filtered out BEFORE persistence and primary selection (never masking valid subscription).
    let unknownSnap = PaywallEntitlementSnapshot(
      transactionId: "000-unknown",
      productId: "com.unknown.unlisted.item",
      jwsRepresentation: "eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln",
      expirationDate: futureExp,
      revocationDate: nil
    )
    requireS3(
      paywall2.reconcileCurrentEntitlements([unknownSnap, activeSnap], host: vcFreshPaywall.hostPointer!, now: fixedNow),
      "reconcileCurrentEntitlements must succeed when unknown product coexists with valid Monthly"
    )
    let coexistingJson = paywall2.stateJson(host: vcFreshPaywall.hostPointer!)
    requireS3(
      coexistingJson.contains("\"phase\":\"verified\"")
        && coexistingJson.contains("tx-ios-1")
        && !coexistingJson.contains("000-unknown")
        && paywall2.activeEntitlements.keys.sorted() == ["tx-ios-1"],
      "Unknown product must never mask valid subscription or enter activeEntitlements (got \(coexistingJson))"
    )

    if Bundle.main.bundleIdentifier == nil {
      let defaultPaywall = AffinePaywallBridge()
      requireS3(
        defaultPaywall.applyVerifiedTransactionUpdate(activeSnap, host: handle, now: fixedNow),
        "The default paywall must persist the entitlement"
      )
      let restartedPaywall = AffinePaywallBridge()
      restartedPaywall.attach(host: vcFreshPaywall.hostPointer!, now: fixedNow)
      requireS3(
        restartedPaywall.activeEntitlements.keys.sorted() == ["tx-ios-1"],
        "A new default paywall must restore the entitlement"
      )
      try! FileManager.default.removeItem(at: ShareExtensionBridge.unbundledStorageDirectory)
    }

    // Disk persistence failure rollback: pointing entitlementFileUrl at an existing directory causes atomic write
    // to fail and MUST leave both Swift memory and Rust paywall state untouched.
    let unwritableDirUrl = FileManager.default.temporaryDirectory
      .appendingPathComponent("affine-ios-paywall-unwritable-\(UUID().uuidString)", isDirectory: true)
    try! FileManager.default.createDirectory(at: unwritableDirUrl, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: unwritableDirUrl) }
    let paywallUnwritable = AffinePaywallBridge(entitlementFileUrl: unwritableDirUrl)
    requireS3(
      !paywallUnwritable.applyVerifiedTransactionUpdate(activeSnap, host: handle, now: fixedNow),
      "Disk write failure must fail applyVerifiedTransactionUpdate"
    )
    requireS3(
      paywallUnwritable.activeEntitlements.isEmpty,
      "Disk write failure must roll back in-memory activeEntitlements"
    )

    requireS3(
      vc.handleIncomingUrl(URL(string: "affine://share-inbox")!),
      "MetalHostViewController.handleIncomingUrl must route affine://share-inbox deep links"
    )

    // Verify WorkspaceStorageBridge lock safety under concurrent background FFI + main-actor close().
    do {
      let raceDir = FileManager.default.temporaryDirectory
        .appendingPathComponent("affine-ios-ws-lock-\(UUID().uuidString)", isDirectory: true)
      try FileManager.default.createDirectory(at: raceDir, withIntermediateDirectories: true)
      defer { try? FileManager.default.removeItem(at: raceDir) }
      let raceBridge = try WorkspaceStorageBridge(
        spaceType: "workspace",
        peer: "local",
        spaceId: "ws-lock-drill",
        allowlistedLocalIds: ["ws-lock-drill"],
        documentsDirectory: raceDir
      )
      let bgTask = Task.detached(priority: .utility) {
        for i in 0..<24 {
          _ = raceBridge.checkpointPassive()
          _ = raceBridge.readDoc(docId: "doc-\(i)")
        }
      }
      raceBridge.close()
      await bgTask.value
      requireS3(raceBridge.readDoc(docId: "doc-0") == nil, "closed WorkspaceStorageBridge must return nil safely")
    }

    // Sign-in callbacks: only `affine://authentication` reaches the Rust cloud runtime; the
    // removed `affine://auth/callback` route of the onboarding bridge stays unhandled.
    requireS3(
      !vc.handleIncomingUrl(URL(string: "affine://auth/callback?code=c1&state=s1")!),
      "MetalHostViewController.handleIncomingUrl must not route the removed onboarding callback"
    )
    requireS3(
      vc.handleIncomingUrl(
        URL(string: "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22s%22%7D")!
      ),
      "MetalHostViewController.handleIncomingUrl must route affine://authentication to the cloud runtime"
    )

    // Reload showcase document, trigger light & dark GPU frames, and verify iOS dark chrome sync.
    affine_ios_host_load_showcase_doc(handle)
    let lightClear = vc.renderFrameNow(timestamp: 1.0)
    requireS3(
      lightClear != 0 && !affine_ios_host_is_dark_theme(handle)
        && vc.overrideUserInterfaceStyle == .light
        && vc.preferredStatusBarStyle == .darkContent,
      "Light theme frame must sync light clearColor and light UIUserInterfaceStyle (clear=\(String(format: "0x%08X", lightClear)))"
    )
    affine_ios_host_set_dark_theme(handle, true)
    let darkClear = vc.renderFrameNow(timestamp: 1.1)
    let darkR = Double((darkClear >> 24) & 0xFF) / 255.0
    let darkG = Double((darkClear >> 16) & 0xFF) / 255.0
    let darkB = Double((darkClear >> 8) & 0xFF) / 255.0
    let darkLuma = 0.2126 * darkR + 0.7152 * darkG + 0.0722 * darkB
    requireS3(
      darkClear != 0
        && darkClear != 0xFAFA_FCFF
        && darkLuma < 0.35
        && affine_ios_host_is_dark_theme(handle)
        && vc.overrideUserInterfaceStyle == .dark
        && vc.preferredStatusBarStyle == .lightContent
        && vc.textHostView.keyboardAppearance == .dark,
      "Dark theme must sync dark clearColor (got \(String(format: "0x%08X", darkClear)), luma=\(darkLuma)), .dark overrideUserInterfaceStyle, .lightContent status bar, and .dark keyboard"
    )
    affine_ios_host_set_dark_theme(handle, false)
    let restoredLight = vc.renderFrameNow(timestamp: 1.2)
    requireS3(
      restoredLight != 0
        && !affine_ios_host_is_dark_theme(handle)
        && vc.overrideUserInterfaceStyle == .light
        && vc.preferredStatusBarStyle == .darkContent,
      "Restoring light theme must flip overrideUserInterfaceStyle back to .light"
    )

    smokeLog("PASS [6/8]: iOS native GPU editor mount, safe-area alignment, H-S1/H-S2 IME, block split/merge, UITextInteraction selection, empty-tail tap keyboard raise, native islands, and T1 readonly passed")
  }

  /// 7. Real WKWebView + real `<Documents>/workspaces/workspace/local/<spaceId>.db` 0.27.5
  ///    same-signature upgrade -> in-place edit -> rollback write-back -> old-shell readback drill.
  @MainActor
  static func test0275SameSignatureWebViewAndSqliteUpgradeRollbackDrill() async throws {
    let tmpDocs = FileManager.default.temporaryDirectory
      .appendingPathComponent("affine-ios-0275-drill-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: tmpDocs, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDocs) }

    // 1) Seed 0.27.5 SQLite workspace (`<Documents>/workspaces/workspace/local/ws-0275-drill.db`)
    //    directly via raw `SQLite3` + genuine JavaScript `Yjs` (`yjs-npm-13.6.21`) V1 binary updates
    //    (zero new-host `WorkspaceStorageBridge` touched before upgrade!) AND 0.27.5 Capacitor
    //    WKWebView localStorage on `capacitor://localhost` (zero IDB).
    let dbDir = tmpDocs
      .appendingPathComponent("workspaces/workspace/local", isDirectory: true)
    try FileManager.default.createDirectory(at: dbDir, withIntermediateDirectories: true)
    let dbFile = dbDir.appendingPathComponent("ws-0275-drill.db")
    do {
      var rawDb: OpaquePointer?
      let openRc = sqlite3_open_v2(
        dbFile.path,
        &rawDb,
        SQLITE_OPEN_CREATE | SQLITE_OPEN_READWRITE | SQLITE_OPEN_FULLMUTEX,
        nil
      )
      requireS3(openRc == SQLITE_OK && rawDb != nil, "raw SQLite3 open for 0.27.5 seed must succeed")
      defer { sqlite3_close(rawDb) }
      let ddl = """
        PRAGMA journal_mode = WAL;
        CREATE TABLE _sqlx_migrations (
          version BIGINT PRIMARY KEY,
          description TEXT NOT NULL,
          installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
          success BOOLEAN NOT NULL,
          checksum BLOB NOT NULL,
          execution_time BIGINT NOT NULL
        );
        INSERT INTO _sqlx_migrations VALUES
          (1, 'init_v2', '2026-11-28 12:00:00', 1, X'a1f0a1496ba1d1ff1689fc234514b13e7501ce5a3891b5943a75300b20e68444444ae71a1a80f40e46ccee2fc9e2af1a', 1),
          (2, 'add_blob_sync', '2026-11-28 12:00:00', 1, X'c40244fec04822d74db419bead8486db435bb52d1f0214e4ddcc8928f4444475c7be8f96cee4c4383fd21b866fffd630', 1),
          (3, 'add_idx_snapshots', '2026-11-28 12:00:00', 1, X'c13e51745e6f2d3e49f01fc82df68e88e91feabfa0a28507d658bb85b4c5cb81354ac8b23eb1038b175b1ae66311980a', 1),
          (4, 'add_indexer_sync', '2026-11-28 12:00:00', 1, X'eeb9b2d07c3827f326feaed6651f587f177c2312c701d72f321c2d1a132bcd962fc914b39b12a34694003033bf29882b', 1),
          (5, 'workspace_inventory', '2026-11-28 12:00:00', 1, X'c47dc6bc54f25ad6395edbf231a84399c64d0b497aabcb4ab65d9f6a2f0fd8100c423e13524b8cd3b7c6b960192601b8', 1);
        CREATE TABLE "meta" (space_id VARCHAR PRIMARY KEY NOT NULL);
        CREATE TABLE "snapshots" (
          doc_id VARCHAR PRIMARY KEY NOT NULL,
          data BLOB NOT NULL,
          created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP NOT NULL,
          updated_at TIMESTAMP NOT NULL
        );
        CREATE TABLE "updates" (
          doc_id VARCHAR NOT NULL,
          created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP NOT NULL,
          data BLOB NOT NULL,
          PRIMARY KEY (doc_id, created_at)
        );
        CREATE TABLE "clocks" (
          doc_id VARCHAR PRIMARY KEY NOT NULL,
          timestamp TIMESTAMP NOT NULL
        );
        CREATE TABLE "blobs" (
          key VARCHAR PRIMARY KEY NOT NULL,
          data BLOB NOT NULL,
          mime VARCHAR NOT NULL,
          size INTEGER NOT NULL,
          created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP NOT NULL,
          deleted_at TIMESTAMP
        );
        CREATE TABLE "peer_clocks" (
          peer VARCHAR NOT NULL,
          doc_id VARCHAR NOT NULL,
          remote_clock TIMESTAMP NOT NULL DEFAULT 0,
          pulled_remote_clock TIMESTAMP NOT NULL DEFAULT 0,
          pushed_clock TIMESTAMP NOT NULL DEFAULT 0,
          inventory_kind TEXT,
          lifecycle TEXT,
          lifecycle_changed_at INTEGER,
          pending_create BOOLEAN NOT NULL DEFAULT FALSE,
          inventory_ready BOOLEAN NOT NULL DEFAULT FALSE,
          cache_token INTEGER NOT NULL DEFAULT 0,
          PRIMARY KEY (peer, doc_id)
        );
        CREATE INDEX peer_clocks_doc_id ON peer_clocks (doc_id);
        CREATE TABLE "peer_blob_sync" (
          peer VARCHAR NOT NULL,
          blob_id VARCHAR NOT NULL,
          uploaded_at TIMESTAMP,
          PRIMARY KEY (peer, blob_id)
        );
        CREATE INDEX peer_blob_sync_peer ON peer_blob_sync (peer);
        CREATE TABLE idx_snapshots (
          index_name TEXT PRIMARY KEY NOT NULL,
          data BLOB NOT NULL,
          created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP NOT NULL
        );
        CREATE TABLE "indexer_sync" (
          doc_id VARCHAR PRIMARY KEY NOT NULL,
          indexed_clock TIMESTAMP NOT NULL DEFAULT 0,
          indexer_version INTEGER NOT NULL DEFAULT 0
        );
        INSERT INTO meta (space_id) VALUES ('ws-0275-drill');
        """
      requireS3(sqlite3_exec(rawDb, ddl, nil, nil, nil) == SQLITE_OK, "0.27.5 schema DDL must succeed")

      // Genuine JavaScript Yjs (13.6.x) V1 updates for root workspace `ws-0275-drill` & page `doc-0275` (`para-0275-1` = "Seeded in 0.27.5"):
      let yjsRootV1 = Data(
        base64Encoded: "AQcFACcBBG1ldGEFcGFnZXMABwAFAAEoAAUBAmlkAXcIZG9jLTAyNzUoAAUBBXRpdGxlAXcUMC4yNy41IEV4aXN0aW5nIE5vdGUoAAUBCmNyZWF0ZURhdGUBe0J6IiMYOAAAJwAFAQR0YWdzACkBBnNwYWNlcwhkb2MtMDI3NQhkb2MtMDI3NXYAAA=="
      )!
      let yjsPageV1 = Data(
        base64Encoded: "AR8FACcBBmJsb2NrcwlwYWdlLTAyNzUBKAAFAAZzeXM6aWQBdwlwYWdlLTAyNzUoAAUAC3N5czpmbGF2b3VyAXcLYWZmaW5lOnBhZ2UoAAUAC3N5czp2ZXJzaW9uAX0CJwAFAApwcm9wOnRpdGxlAgQABQQUMC4yNy41IEV4aXN0aW5nIE5vdGUnAAUADHN5czpjaGlsZHJlbgAIAAUZAncMc3VyZmFjZS0wMjc1dwlub3RlLTAyNzUnAQZibG9ja3MMc3VyZmFjZS0wMjc1ASgABRwGc3lzOmlkAXcMc3VyZmFjZS0wMjc1KAAFHAtzeXM6Zmxhdm91cgF3DmFmZmluZTpzdXJmYWNlKAAFHAtzeXM6dmVyc2lvbgF9BScABRwMc3lzOmNoaWxkcmVuACcABRwNcHJvcDplbGVtZW50cwEnAQZibG9ja3MJbm90ZS0wMjc1ASgABSIGc3lzOmlkAXcJbm90ZS0wMjc1KAAFIgtzeXM6Zmxhdm91cgF3C2FmZmluZTpub3RlKAAFIgtzeXM6dmVyc2lvbgF9ASgABSIJcHJvcDp4eXdoAXcNWzAsMCw4MDAsNDAwXSgABSIKcHJvcDppbmRleAF3AmEwKAAFIhBwcm9wOmRpc3BsYXlNb2RlAXcEYm90aCcABSIMc3lzOmNoaWxkcmVuAAgABSkBdwtwYXJhLTAyNzUtMScBBmJsb2NrcwtwYXJhLTAyNzUtMQEoAAUrBnN5czppZAF3C3BhcmEtMDI3NS0xKAAFKwtzeXM6Zmxhdm91cgF3EGFmZmluZTpwYXJhZ3JhcGgoAAUrC3N5czp2ZXJzaW9uAX0BKAAFKwlwcm9wOnR5cGUBdwR0ZXh0JwAFKwlwcm9wOnRleHQCBAAFMBBTZWVkZWQgaW4gMC4yNy41JwAFKwxzeXM6Y2hpbGRyZW4AAA=="
      )!
      let seedRows: [(String, String, Data)] = [
        ("ws-0275-drill", "2026-11-28 12:00:01.000", yjsRootV1),
        ("doc-0275", "2026-11-28 12:00:02.000", yjsPageV1),
      ]
      let sqlTransient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
      for (docId, tsText, bin) in seedRows {
        var stmt: OpaquePointer?
        requireS3(
          sqlite3_prepare_v2(rawDb, "INSERT INTO updates (doc_id, created_at, data) VALUES (?1, ?2, ?3);", -1, &stmt, nil) == SQLITE_OK,
          "prepare INSERT INTO updates"
        )
        _ = docId.withCString { sqlite3_bind_text(stmt, 1, $0, -1, sqlTransient) }
        _ = tsText.withCString { sqlite3_bind_text(stmt, 2, $0, -1, sqlTransient) }
        _ = bin.withUnsafeBytes { raw in
          sqlite3_bind_blob(stmt, 3, raw.baseAddress, Int32(bin.count), sqlTransient)
        }
        requireS3(sqlite3_step(stmt) == SQLITE_DONE, "step INSERT INTO updates for \(docId)")
        sqlite3_finalize(stmt)

        var clkStmt: OpaquePointer?
        requireS3(
          sqlite3_prepare_v2(rawDb, "INSERT INTO clocks (doc_id, timestamp) VALUES (?1, ?2);", -1, &clkStmt, nil) == SQLITE_OK,
          "prepare INSERT INTO clocks"
        )
        _ = docId.withCString { sqlite3_bind_text(clkStmt, 1, $0, -1, sqlTransient) }
        _ = tsText.withCString { sqlite3_bind_text(clkStmt, 2, $0, -1, sqlTransient) }
        requireS3(sqlite3_step(clkStmt) == SQLITE_DONE, "step INSERT INTO clocks for \(docId)")
        sqlite3_finalize(clkStmt)
      }
      requireS3(sqlite3_exec(rawDb, "PRAGMA wal_checkpoint(FULL);", nil, nil, nil) == SQLITE_OK, "0.27.5 seed WAL checkpoint")
    }

    // Keep an unmigrated copy of the 0.27.5 seed for the fail-closed timeout check in step 2b.
    let failClosedDocs = FileManager.default.temporaryDirectory
      .appendingPathComponent("affine-ios-0275-fail-closed-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: failClosedDocs, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: failClosedDocs) }
    try FileManager.default.copyItem(
      at: tmpDocs.appendingPathComponent("workspaces", isDirectory: true),
      to: failClosedDocs.appendingPathComponent("workspaces", isDirectory: true)
    )
    let failClosedDbFile = failClosedDocs
      .appendingPathComponent("workspaces/workspace/local/ws-0275-drill.db")
    let failClosedSeedBytes = try Data(contentsOf: failClosedDbFile)

    let probeHostWindow = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    probeHostWindow.rootViewController = UIViewController()
    probeHostWindow.makeKeyAndVisible()
    defer { probeHostWindow.isHidden = true }

    let warmup = WebViewWarmupHelper(hostWindow: probeHostWindow)
    defer { warmup.tearDown() }
    try await warmup.warmUp()

    func reportWebViewStep(_ step: String) {
      smokeLog("iOS smoke [7/8]: \(step)")
    }

    reportWebViewStep("write the legacy localStorage fixture")
    let probe = LegacyLocalStorageProbe(hostWindowProvider: { probeHostWindow })
    let seeded = try await probe.writeBackLegacyLocalStorage(
      set: [
        "affine-local-workspace": "[\"ws-0275-drill\"]",
        "theme": "light",
        "last_workspace_id": "ws-0275-drill",
      ],
      remove: []
    )
    requireS3(seeded.origin == "capacitor://localhost" && seeded.idbAccessCount == 0, "0.27.5 seed must run on capacitor://localhost with 0 IDB")
    requireS3(
      probeHostWindow.subviews.allSatisfy { !($0 is WKWebView) },
      "LegacyLocalStorageProbe.finish() must detach hidden WKWebView from host window after writeBack"
    )

    // 2) New host captures real WKWebView sentinel, mounts `<Documents>/workspaces/workspace/local/ws-0275-drill.db` in place, edits existing doc & checkpoints WAL.
    let coordinator = HostBootstrapCoordinator(documentsDirectory: tmpDocs, probe: probe)
    reportWebViewStep("read the legacy fixture and open the SQLite workspace")
    let disp = try await coordinator.bootstrapFromLegacyStorage()
    requireS3(
      coordinator.imported && !coordinator.canCreateDefaultWorkspace,
      "Bootstrapped existing user must set imported=true and canCreateDefaultWorkspace=false"
    )
    requireS3(disp.status == "existing_user" && disp.state.localWorkspaceIds == ["ws-0275-drill"], "new host must import ws-0275-drill from real WKWebView")
    guard let ws = coordinator.workspace(id: "ws-0275-drill") else {
      requireS3(false, "ws-0275-drill must mount in place")
      return
    }
    let missingEdit = ws.editParagraphText(
      docId: "non-existent-doc",
      blockId: "p-1",
      utf16Index: 0,
      deleteLen: 0,
      insertText: "must fail",
      clientId: 7,
      nowMs: 1_795_880_000_000
    )
    requireS3(missingEdit == nil, "editParagraphText must fail on non-existent document instead of auto-creating")
    let editBytes = ws.editParagraphText(
      docId: "doc-0275",
      blockId: "para-0275-1",
      utf16Index: 0,
      deleteLen: 16,
      insertText: "Edited in native 0.28",
      clientId: 7,
      nowMs: 1_795_880_000_000
    )
    requireS3(editBytes != nil && !editBytes!.isEmpty, "in-place SQLite edit on seeded 0.27.5 block must emit CRDT update")
    requireS3(coordinator.checkpointAllPassive(), "PASSIVE WAL checkpoint must succeed")

    // 2b) Deterministic fail-closed probe timeout test (0ms wall-clock via injected timeoutScheduler):
    //     when LegacyLocalStorageProbe fails/times out, HostBootstrapCoordinator MUST fail closed
    //     (`imported == false`, `canCreateDefaultWorkspace == false`, zero SQLite mounts or deletions)
    //     and remain retryable on next launch. It runs after the real probe so that the first
    //     `WKWebView` of the process completes the cold WebContent handshake without a teardown,
    //     and it uses its own unmigrated Documents copy.
    do {
      let failingProbe = LegacyLocalStorageProbe(
        timeoutScheduler: { _, onTimeout in
          onTimeout()
          return {}
        },
        hostWindowProvider: { probeHostWindow }
      )
      let failClosedCoord = HostBootstrapCoordinator(documentsDirectory: failClosedDocs, probe: failingProbe)
      var sawTimeout = false
      do {
        _ = try await failClosedCoord.bootstrapFromLegacyStorage()
      } catch let err as LegacyLocalStorageProbeError where err == .timedOut {
        sawTimeout = true
      }
      requireS3(sawTimeout, "Deterministic probe timeout must throw LegacyLocalStorageProbeError.timedOut")
      requireS3(
        !failClosedCoord.imported
          && !failClosedCoord.canCreateDefaultWorkspace
          && failClosedCoord.mountedWorkspacesSnapshot().isEmpty
          && failClosedCoord.allowlistedLocalIds.isEmpty
          && failClosedCoord.lastSnapshot == nil
          && (try? Data(contentsOf: failClosedDbFile)) == failClosedSeedBytes,
        "Timed-out LegacyLocalStorageProbe must fail closed with imported=false, canCreateDefaultWorkspace=false, zero mounts, and untouched legacy DB"
      )
      requireS3(
        probeHostWindow.subviews.allSatisfy { !($0 is WKWebView) },
        "LegacyLocalStorageProbe.finish() must detach hidden WKWebView from host window even on timeout"
      )
    }

    // 3) Add a new local workspace & plan rollback write-back -> write back to real WKWebView.
    try coordinator.applyLocalWorkspaceAllowlist(["ws-0275-drill", "ws-0275-added"])
    let plan = try coordinator.buildRollbackWriteBackPlan()
    requireS3(
      (plan.set["affine-local-workspace"] ?? "").contains("ws-0275-added"),
      "rollback writeback plan must include ws-0275-added"
    )
    reportWebViewStep("write back the rollback plan")
    let writtenBack = try await probe.writeBackLegacyLocalStorage(set: plan.set, remove: plan.remove)
    requireS3(writtenBack.idbAccessCount == 0, "rollback writeback must keep idbAccessCount == 0")
    coordinator.closeAll()

    // 4) Simulated old 0.27.5 shell reads back from real WKWebView + re-opens in-place SQLite DB.
    reportWebViewStep("read back the old shell localStorage")
    let oldShellReadback = try await probe.capture()
    requireS3(
      (oldShellReadback.entries["affine-local-workspace"] ?? "").contains("ws-0275-drill")
        && (oldShellReadback.entries["affine-local-workspace"] ?? "").contains("ws-0275-added"),
      "old 0.27.5 WKWebView must read back both original and added workspaces"
    )
    let verifyCoord = HostBootstrapCoordinator(documentsDirectory: tmpDocs)
    try verifyCoord.applyLocalWorkspaceAllowlist(["ws-0275-drill"])
    let reopenedWs = verifyCoord.workspace(id: "ws-0275-drill")
    let reopenedDiff = reopenedWs?.exportPendingDiff(docId: "doc-0275", remoteStateVector: nil)
    let reopenedSnap = reopenedWs?.readPageSnapshotJson(docId: "doc-0275", clientId: 7) ?? ""
    requireS3(
      reopenedDiff != nil && !reopenedDiff!.isEmpty && reopenedSnap.contains("Edited in native 0.28"),
      "old 0.27.5 SQLite workspace must preserve native-edited doc content intact (snap=\(reopenedSnap))"
    )
    verifyCoord.closeAll()

    smokeLog("PASS [7/8]: 0.27.5 real WKWebView + in-place SQLite same-signature upgrade & rollback readback drill passed")
  }

  /// Center of the first (topmost) shell accessibility node whose ID starts with `prefix`.
  static func shellNodeCenter(_ host: OpaquePointer, _ prefix: String) -> CGPoint? {
    guard let raw = affine_ios_host_shell_accessibility_json(host) else {
      return nil
    }
    defer { affine_ios_string_free(raw) }
    guard
      let data = String(cString: raw).data(using: .utf8),
      let tree = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
      let nodes = tree["nodes"] as? [String: [String: Any]]
    else {
      return nil
    }
    var best: CGRect?
    for (id, node) in nodes where id.hasPrefix(prefix) {
      guard let b = node["bounds"] as? [String: Double] else { continue }
      let rect = CGRect(x: b["x"] ?? 0, y: b["y"] ?? 0, width: b["width"] ?? 0, height: b["height"] ?? 0)
      // The top node wins, then the leading one: the order of the dictionary changes per run.
      let wins = best.map { rect.minY < $0.minY || (rect.minY == $0.minY && rect.minX < $0.minX) }
      if rect.width > 0, rect.height > 0, wins ?? true {
        best = rect
      }
    }
    return best.map { CGPoint(x: $0.midX, y: $0.midY) }
  }

  /// Draws frames until the Page route shows a document block. A stored page has no block before
  /// a worker read it. The answer of the worker comes on the main queue, which runs only while
  /// this task is suspended: a nested run loop does not serve it.
  @MainActor
  static func waitForPageBlocks(_ host: OpaquePointer, renderFrame: () -> Void) async {
    let deadline = Date(timeIntervalSinceNow: 10)
    while shellNodeCenter(host, "mobile.page.block.") == nil {
      requireS3(Date() < deadline, "the page must show its document blocks in 10 s")
      await withCheckedContinuation { next in DispatchQueue.main.async { next.resume() } }
      renderFrame()
    }
  }

  /// Taps the shell node `prefix` through the C ABI touch path that `MetalHostView` forwards.
  static func shellTap(_ host: OpaquePointer, _ view: MetalHostView, _ id: UInt64, _ prefix: String) {
    guard let point = shellNodeCenter(host, prefix) else {
      requireS3(false, "shell node \(prefix) must be published with bounds")
      return
    }
    // Page text taps belong to `UITextInteraction`; shell chrome taps go straight to Rust.
    let ownedByText = prefix.hasPrefix("mobile.page.block.")
    requireS3(
      affine_ios_host_should_forward_touch_immediately(host, Float(point.x), Float(point.y)) != ownedByText,
      "shell tap on \(prefix) must go to \(ownedByText ? "UITextInteraction" : "Rust") first"
    )
    let tapStartMs = id * 1000
    affine_ios_host_touch_event(host, id, 0, Float(point.x), Float(point.y), tapStartMs)
    affine_ios_host_touch_event(host, id, 2, Float(point.x), Float(point.y), tapStartMs + 16)
    view.handleForwardedTouchCompletion()
    _ = affine_ios_host_render_frame(host, Double(id))
  }

  static func shellText(_ host: OpaquePointer) -> String {
    let len = affine_ios_host_utf16_len(host)
    var units = [UInt16](repeating: 0, count: len)
    let copied = units.withUnsafeMutableBufferPointer { buf in
      affine_ios_host_copy_utf16(host, buf.baseAddress, len)
    }
    return String(decoding: units.prefix(copied), as: UTF16.self)
  }

  @MainActor
  static func testShellAccessibilityElementsActionsScrollAndLayoutThrottle() async throws {
    let directory = FileManager.default.temporaryDirectory
      .appendingPathComponent("shell-accessibility-\(UUID())")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: directory) }
    let workspaceID = try prepareLocalWorkspace(directory)
    let key = "affine-local-workspace"
    let bootstrap = HostBootstrapCoordinator(documentsDirectory: directory)
    _ = try bootstrap.applySnapshot(LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost",
      length: 1,
      keys: [key],
      entries: [key: "[\"\(workspaceID)\"]"],
      idbAccessCount: 0
    ))
    let controller = MetalHostViewController(bootstrapCoordinator: bootstrap)
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer {
      window.isHidden = true
      window.rootViewController = nil
    }
    controller.view.layoutIfNeeded()
    controller.retryBootstrapIfNeeded()
    let host = controller.hostPointer!
    let canvas = controller.textHostView
    let bridge = controller.shellAccessibilityBridge!
    // UIKit makes a `UITextInput` view a leaf element. The standalone smoke loads no UIKit
    // accessibility, so set the flag here and let each tree check reach the container override.
    canvas.isAccessibilityElement = true
    defer { canvas.isAccessibilityElement = false }
    bridge.voiceOverRunning = { false }
    bridge.switchControlRunning = { false }
    var posted: [(UIAccessibility.Notification, Any?)] = []
    bridge.postNotification = { posted.append(($0, $1)) }
    var clock: TimeInterval = 1_000
    var scheduled: [(delay: TimeInterval, work: DispatchWorkItem)] = []
    bridge.currentTime = { clock }
    bridge.scheduleLayoutChange = { scheduled.append(($0, $1)) }
    controller.renderFrameNow()
    requireS3(shellNodeCenter(host, "mobile.home.doc.") != nil,
      "Accessibility smoke fixture must mount its local workspace")
    requireS3(canvas.accessibilityElements == nil, "Disabled services must leave the canvas alone")

    func elements() -> [UIAccessibilityElement] {
      canvas.accessibilityElements as? [UIAccessibilityElement] ?? []
    }
    func element(_ prefix: String) -> UIAccessibilityElement {
      guard let element = elements().first(where: {
        $0.accessibilityIdentifier?.hasPrefix(prefix) == true
      }) else {
        fatalError("Missing accessibility element \(prefix)")
      }
      return element
    }
    func recordTree(_ route: String) {
      requireS3(!canvas.isAccessibilityElement, "The canvas must expose its child elements")
      let viewport = canvas.bounds
      let details = elements().map { element in
        let id = element.accessibilityIdentifier ?? ""
        let frame = element.accessibilityFrameInContainerSpace
        requireS3(!id.isEmpty && !frame.isEmpty && viewport.contains(frame),
          "Accessibility element \(id) must have visible bounds")
        requireS3(element.accessibilityLabel == shellNodeName(host, id),
          "Accessibility element \(id) must use the published name")
        return "\(id)=\(element.accessibilityLabel ?? "") traits=\(element.accessibilityTraits.rawValue) frame=\(frame)"
      }
      requireS3(!details.isEmpty, "\(route) must expose accessibility elements")
      smokeLog("Accessibility \(route): \(details.joined(separator: " | "))")
    }

    let viewport = CGRect(x: 0, y: 0, width: 100, height: 100)
    let clippingCases: [(CGRect, CGRect?, CGPoint?)] = [
      (CGRect(x: 10, y: 10, width: 20, height: 20),
        CGRect(x: 10, y: 10, width: 20, height: 20), CGPoint(x: 20, y: 20)),
      (CGRect(x: 10, y: 80, width: 20, height: 40),
        CGRect(x: 10, y: 80, width: 20, height: 20), CGPoint(x: 20, y: 90)),
      (CGRect(x: 10, y: 90, width: 20, height: 40),
        CGRect(x: 10, y: 90, width: 20, height: 10), CGPoint(x: 20, y: 95)),
      (CGRect(x: 10, y: 110, width: 20, height: 40), nil, nil),
    ]
    for (original, frame, center) in clippingCases {
      let visible = ShellAccessibilityBridge.visibleFrameAndTapPoint(original: original, viewport: viewport)
      requireS3(visible?.frame == frame && visible?.tapPoint == center, "Clip the activation target \(original)")
    }

    let notifications = NotificationCenter.default
    bridge.voiceOverRunning = { true }
    notifications.post(name: UIAccessibility.voiceOverStatusDidChangeNotification, object: nil)
    requireS3(!elements().isEmpty, "VoiceOver status must publish elements without a new frame")
    bridge.voiceOverRunning = { false }
    notifications.post(name: UIAccessibility.switchControlStatusDidChangeNotification, object: nil)
    requireS3(canvas.accessibilityElements == nil, "Switch Control status must clear the elements")
    bridge.switchControlRunning = { true }
    notifications.post(name: UIAccessibility.switchControlStatusDidChangeNotification, object: nil)
    recordTree("Home")
    requireS3(element("mobile.tab.home").accessibilityTraits.contains(.selected)
      && !element("mobile.tab.explorer").accessibilityTraits.contains(.selected),
      "Only the current Home tab must be selected")
    let settings = element("mobile.home.settings_btn")
    requireS3(settings.accessibilityTraits.contains(.button), "Settings must have the button trait")
    requireS3(shellNodeCenter(host, "mobile.home.settings_btn") == CGPoint(
      x: settings.accessibilityFrameInContainerSpace.midX,
      y: settings.accessibilityFrameInContainerSpace.midY
    ), "Settings must use shell coordinates in points")
    controller.renderFrameNow()
    requireS3(element("mobile.home.settings_btn") === settings, "An unchanged frame must keep its element")
    requireS3(settings.accessibilityActivate(), "Host-owned Settings must accept activation")
    controller.renderFrameNow()
    requireS3(affine_ios_host_shell_route(host) == 6, "Accessibility activation must open Settings")
    recordTree("Settings")
    let appearance = element("mobile.settings.row.appearance")
    let before = appearance.accessibilityValue
    appearance.accessibilityElementDidBecomeFocused()
    controller.renderFrameNow()
    let raw = affine_ios_host_shell_accessibility_json(host)!
    let data = Data(bytes: raw, count: strlen(raw))
    affine_ios_string_free(raw)
    let tree = try JSONSerialization.jsonObject(with: data) as? [String: Any]
    let nodes = tree?["nodes"] as? [String: [String: Any]]
    requireS3(nodes?[appearance.accessibilityIdentifier!]?["focused"] as? Bool == true,
      "The Focus callback must update the shell node")
    func findElement(_ prefix: String) -> UIAccessibilityElement? {
      elements().first(where: { $0.accessibilityIdentifier?.hasPrefix(prefix) == true })
    }
    func waitForAccessibility(_ message: String, until condition: () -> Bool) async {
      let deadline = Date(timeIntervalSinceNow: 10)
      while !condition() {
        requireS3(Date() < deadline, message)
        await withCheckedContinuation { next in DispatchQueue.main.async { next.resume() } }
        controller.renderFrameNow()
      }
    }
    requireS3(appearance.accessibilityActivate(), "The shell must handle Appearance activation")
    controller.renderFrameNow()
    let targetId = before == "Dark"
      ? "mobile.sheet.setting.appearance.light"
      : "mobile.sheet.setting.appearance.dark"
    await waitForAccessibility("Appearance picker option must settle into the viewport") {
      guard let candidate = findElement(targetId) else { return false }
      return candidate.accessibilityFrameInContainerSpace.height >= 44
    }
    let option = element(targetId)
    requireS3(option.accessibilityActivate(), "The shell must handle Appearance picker option activation")
    controller.renderFrameNow()
    await waitForAccessibility("Appearance picker must close and restore Settings rows") {
      findElement("app.sheet.dialog") == nil
        && findElement(targetId) == nil
        && findElement("mobile.settings.row.appearance") != nil
    }
    let updatedAppearance = element("mobile.settings.row.appearance")
    requireS3(updatedAppearance.accessibilityValue != before,
      "Appearance must update after selecting a picker option")
    requireS3(!option.accessibilityActivate(),
      "The shell must refuse a picker option after the sheet closes")
    smokeLog("Accessibility Focus Appearance=true, Activate Appearance=true, value=\(updatedAppearance.accessibilityValue ?? "")")

    posted.removeAll()
    let settingsFrames = Dictionary(uniqueKeysWithValues: elements().map {
      ($0.accessibilityIdentifier ?? "", $0.accessibilityFrameInContainerSpace)
    })
    requireS3(canvas.accessibilityScroll(.down), "Switch Control must scroll the Settings list")
    guard let movedRow = elements().first(where: {
      settingsFrames[$0.accessibilityIdentifier ?? ""] != $0.accessibilityFrameInContainerSpace
    }) else {
      requireS3(false, "A Settings scroll must add or move an element")
      return
    }
    let movedName = movedRow.accessibilityLabel.flatMap { $0.isEmpty ? nil : $0 } ?? movedRow.accessibilityValue ?? ""
    let settingsAnnouncement = posted.last?.1 as? String ?? ""
    requireS3(posted.count == 1 && posted[0].0 == .pageScrolled && !movedName.isEmpty
      && settingsAnnouncement == movedName && movedRow.accessibilityIdentifier != "mobile.settings.back_btn",
      "A list scroll must announce the first added or moved element \(movedRow.accessibilityIdentifier ?? ""): \(settingsAnnouncement)")
    smokeLog("Accessibility Settings scroll announcement: \(settingsAnnouncement)")
    requireS3(canvas.accessibilityScroll(.up), "Switch Control must scroll the Settings list back")
    controller.renderFrameNow()
    requireS3(element("mobile.settings.back_btn").accessibilityActivate(), "Host-owned Back must activate")
    requireS3(!appearance.accessibilityActivate(), "The shell must refuse a Settings action after Back")
    controller.renderFrameNow()
    requireS3(affine_ios_host_shell_route(host) == 1, "A refused action must leave Home in place")
    smokeLog("Accessibility Activate Settings Back=true, stale Appearance=false")

    requireS3(element("mobile.home.settings_btn").accessibilityActivate(), "Settings must reopen")
    controller.renderFrameNow()
    requireS3(affine_ios_host_shell_route(host) == 6, "Settings must be open before Escape")
    posted.removeAll()
    requireS3(canvas.accessibilityPerformEscape() && affine_ios_host_shell_route(host) == 1,
      "Switch Control Escape must return from Settings to Home")
    requireS3(posted.map { $0.0 } == [.screenChanged]
      && element("mobile.home.settings_btn").accessibilityTraits.contains(.button),
      "Escape must publish Home before it announces the screen change")
    requireS3(!canvas.accessibilityPerformEscape() && posted.count == 1,
      "Escape at Home must yield to UIKit without a notification")
    bridge.voiceOverRunning = { true }
    bridge.switchControlRunning = { false }

    requireS3(element("mobile.home.doc.").accessibilityActivate(), "A Home document must open")
    controller.renderFrameNow()
    requireS3(affine_ios_host_shell_route(host) == 5, "Document activation must open the Page route")
    await waitForPageBlocks(host) { controller.renderFrameNow() }
    recordTree("Page")
    let originalDirection = controller.view.semanticContentAttribute
    let originalLayoutDirection = controller.view.effectiveUserInterfaceLayoutDirection
    defer { controller.view.semanticContentAttribute = originalDirection }
    controller.view.semanticContentAttribute = .forceLeftToRight
    bridge.refresh()
    let pageIDs = elements().compactMap(\.accessibilityIdentifier)
    let topIDs = ["mobile.page.back_btn", "mobile.page.readonly_toggle", "mobile.page.more_btn", "mobile.page.title"]
    let topIndices = topIDs.compactMap { pageIDs.firstIndex(of: $0) }
    let firstBlock = pageIDs.firstIndex { $0.hasPrefix("mobile.page.block.") }
    let tabs = pageIDs.filter { $0.hasPrefix("mobile.tab.") }
    requireS3(topIndices.count == topIDs.count && topIndices == topIndices.sorted()
      && (firstBlock ?? -1) > (topIndices.last ?? Int.max),
      "Page must read Back, the header controls, and the title before the document blocks")
    requireS3(!tabs.isEmpty && pageIDs.suffix(tabs.count).elementsEqual(tabs),
      "Page must read bottom tabs after its document content")
    controller.view.semanticContentAttribute = .forceRightToLeft
    bridge.refresh()
    let rtlTabs = elements().compactMap(\.accessibilityIdentifier).filter { $0.hasPrefix("mobile.tab.") }
    requireS3(rtlTabs.elementsEqual(tabs.reversed()), "RTL must reverse the order within the tab row")
    controller.view.semanticContentAttribute = originalDirection
    bridge.refresh()
    requireS3(element("mobile.page.title").accessibilityTraits.contains(.header),
      "The document title must have the header trait")

    shellTap(host, canvas, 1, "mobile.page.block.")
    requireS3(canvas.isFirstResponder && affine_ios_host_wants_software_keyboard(host) && canvas.inputView == nil,
      "Editing the Page must make the canvas the system keyboard responder")
    controller.renderFrameNow()
    recordTree("Page with keyboard")

    let kbMore = element("mobile.keyboard_toolbar.more_panel")
    let kbTextStyle = element("mobile.keyboard_toolbar.text_style")
    let kbUndo = element("mobile.keyboard_toolbar.undo")
    let kbDismiss = element("mobile.keyboard_toolbar.dismiss")
    requireS3(kbMore.accessibilityTraits.contains(.button)
      && kbMore.accessibilityLabel == "More"
      && kbMore.accessibilityValue == "Collapsed"
      && kbMore.accessibilityFrameInContainerSpace.width >= 44
      && kbMore.accessibilityFrameInContainerSpace.height >= 44,
      "Keyboard toolbar More button must expose button trait, label, collapsed state, and 44pt target")
    requireS3(kbTextStyle.accessibilityTraits.contains(.button) && kbTextStyle.accessibilityLabel == "Aa",
      "Keyboard toolbar Text style button must expose button trait and localized label")
    requireS3(kbUndo.accessibilityTraits.contains(.notEnabled) && !kbUndo.accessibilityActivate(),
      "Disabled Undo button must expose notEnabled trait and refuse VoiceOver activation")
    requireS3(kbDismiss.accessibilityTraits.contains(.button) && kbDismiss.accessibilityLabel == "Dismiss",
      "Keyboard toolbar Dismiss button must expose button trait and localized label")

    requireS3(kbTextStyle.accessibilityActivate(), "Activating Text style must open the Aa sub-toolbar")
    controller.renderFrameNow()
    recordTree("Page keyboard Aa")
    requireS3(element("mobile.keyboard_toolbar.back").accessibilityLabel == "Back"
      && element("mobile.keyboard_toolbar.bold").accessibilityLabel == "Bold"
      && element("mobile.keyboard_toolbar.italic").accessibilityLabel == "Italic",
      "Aa sub-toolbar must expose Back and inline formatting buttons")
    requireS3(element("mobile.keyboard_toolbar.back").accessibilityActivate(),
      "Activating Back must return to the main keyboard toolbar")
    controller.renderFrameNow()

    requireS3(element("mobile.keyboard_toolbar.more_panel").accessibilityActivate(),
      "Activating More must open the docked insert panel")
    controller.renderFrameNow()
    recordTree("Page keyboard More panel")
    let kbMoreOpen = element("mobile.keyboard_toolbar.more_panel")
    requireS3(kbMoreOpen.accessibilityTraits.contains(.selected)
      && kbMoreOpen.accessibilityValue == "Expanded"
      && element("mobile.keyboard_toolbar.panel.basic.h1").accessibilityTraits.contains(.button),
      "Open More panel must mark More selected/expanded and publish panel tiles")
    requireS3(kbMoreOpen.accessibilityActivate(), "Toggling More must close the docked insert panel")
    controller.renderFrameNow()
    requireS3(element("mobile.keyboard_toolbar.more_panel").accessibilityValue == "Collapsed"
      && !elements().contains { $0.accessibilityIdentifier == "mobile.keyboard_toolbar.panel.basic.h1" },
      "Closing More panel must restore Collapsed state and remove panel tiles")

    bridge.clear()
    requireS3(canvas.isFirstResponder && canvas.accessibilityElements == nil && canvas.isAccessibilityElement,
      "Clearing the tree must restore the leaf flag that UIKit sets on the UITextInput canvas")
    canvas.accessibilityElements = []
    requireS3(canvas.isAccessibilityElement, "An empty tree must leave the UIKit element flag in place")
    bridge.refresh()
    recordTree("Page after accessibility refresh")

    let readonly = element("mobile.page.readonly_toggle")
    requireS3(readonly.accessibilityValue == "Off"
      && element("mobile.page.more_btn").accessibilityValue == "Collapsed",
      "Page must expose its editing and disclosure states")
    requireS3(canvas.isFirstResponder && readonly.accessibilityActivate(),
      "The Page toggle must switch to read-only while the canvas has keyboard focus")
    controller.renderFrameNow()
    requireS3(readonly.accessibilityValue == "On", "The toggle value must reflect read-only mode")
    requireS3(readonly.accessibilityActivate(), "The Page toggle must return to editing")
    controller.renderFrameNow()
    shellTap(host, canvas, 2, "mobile.page.block.")
    requireS3(canvas.isFirstResponder, "The editable Page must regain keyboard focus")
    canvas.insertText("VoiceOver ")
    canvas.setMarkedText("世界", selectedRange: NSRange(location: 2, length: 0))
    requireS3(canvas.markedTextRange != nil, "UITextInput must expose marked text while services run")
    canvas.unmarkText()
    requireS3(canvas.markedTextRange == nil && shellText(host).contains("VoiceOver 世界"),
      "UITextInput must commit marked text while services run")
    requireS3(canvas.selectedTextRange?.isEmpty == true, "UITextInput must retain the caret")

    for _ in 1...60 {
      canvas.insertText("\n")
      canvas.insertText("VoiceOver scroll row")
    }
    controller.renderFrameNow()
    let center = CGPoint(x: canvas.bounds.midX, y: canvas.bounds.midY)
    requireS3(affine_ios_host_shell_accessibility_scroll(host, Float(center.x), Float(center.y), 10_000, nil) > 0,
      "The scroll fixture must accept input through the shell")
    controller.renderFrameNow()
    let startIDs = elements().compactMap(\.accessibilityIdentifier)
    posted.removeAll()
    requireS3(!canvas.accessibilityScroll(.up) && posted.isEmpty,
      "The top of the document must refuse an up scroll without a page notification")
    let percentFormatter = NumberFormatter()
    percentFormatter.numberStyle = .percent
    var announcements: [String] = []
    for _ in 0..<2 {
      posted.removeAll()
      requireS3(canvas.accessibilityScroll(.down), "VoiceOver must scroll down a long Page")
      requireS3(posted.map { $0.0 } == [.pageScrolled], "Scroll must post only a page notification")
      let announcement = posted.last?.1 as? String ?? ""
      requireS3(!announcement.isEmpty && announcement.contains(percentFormatter.percentSymbol)
        && !announcement.contains("pt"), "A Page scroll must announce a percent and no points: \(announcement)")
      announcements.append(announcement)
    }
    requireS3(elements().compactMap(\.accessibilityIdentifier) != startIDs,
      "Scroll must publish the visible Page blocks before it returns")
    requireS3(announcements[0] != announcements[1],
      "Successive scrolls over identical paragraphs must announce different positions")
    smokeLog("Accessibility Page scroll announcements: \(announcements)")

    guard let focused = elements().first(where: {
      $0.accessibilityIdentifier?.hasPrefix("mobile.page.block.") == true
        && abs($0.accessibilityFrameInContainerSpace.midY - center.y) < 100
    }) else {
      requireS3(false, "The scrolled Page must expose a body block near the viewport center")
      return
    }
    focused.accessibilityElementDidBecomeFocused()
    controller.renderFrameNow()
    func scrollStep(_ deltaY: Float) {
      requireS3(affine_ios_host_shell_accessibility_scroll(host, Float(center.x), Float(center.y), deltaY, nil) == 2,
        "The shell must accept a small scroll after focus")
      controller.renderFrameNow()
    }
    func settleStableScrollOffset(steps: [Float]) {
      var found = false
      for _ in 0..<12 {
        let baseIDs = elements().compactMap(\.accessibilityIdentifier)
        var stable = true
        var net: Float = 0
        for delta in steps {
          scrollStep(delta)
          net += delta
          if elements().compactMap(\.accessibilityIdentifier) != baseIDs {
            stable = false
          }
        }
        if net != 0 {
          scrollStep(-net)
          if elements().compactMap(\.accessibilityIdentifier) != baseIDs {
            stable = false
          }
        }
        if stable {
          found = true
          break
        }
        scrollStep(6)
      }
      requireS3(found,
        "The scrolled Page must reach an offset where small focus moves keep element order unchanged")
      for item in scheduled { item.work.perform() }
      scheduled.removeAll()
      posted.removeAll()
    }
    settleStableScrollOffset(steps: [2, 2])
    clock += 1
    func nudge(_ deltaY: Float) {
      let beforeOrder = elements().compactMap(\.accessibilityIdentifier)
      scrollStep(deltaY)
      requireS3(elements().compactMap(\.accessibilityIdentifier) == beforeOrder,
        "A small focus-move scroll must keep the accessibility element order unchanged")
    }
    var beforeMove = focused.accessibilityFrameInContainerSpace
    posted.removeAll()
    nudge(2)
    requireS3(focused.accessibilityFrameInContainerSpace != beforeMove
      && posted.map { $0.0 } == [.layoutChanged] && posted.last?.1 == nil && scheduled.isEmpty,
      "The first focus move must post a layout change at once")
    controller.renderFrameNow()
    requireS3(posted.count == 1, "An unchanged frame must not announce another layout change")

    clock += 0.03
    beforeMove = focused.accessibilityFrameInContainerSpace
    nudge(2)
    clock += 0.03
    nudge(-2)
    requireS3(focused.accessibilityFrameInContainerSpace == beforeMove,
      "Two opposite moves must return the focused block to its place")
    requireS3(posted.count == 1 && scheduled.count == 1
      && abs(scheduled[0].delay - ShellAccessibilityBridge.layoutChangeInterval + 0.03) < 1e-9,
      "Focus moves inside 100 ms must share one trailing change at the window end")
    clock += 0.04
    scheduled[0].work.perform()
    requireS3(posted.map { $0.0 } == [.layoutChanged, .layoutChanged],
      "The trailing change must post once while the focused block stays")
    scheduled[0].work.perform()
    requireS3(posted.count == 2, "A trailing change must post only once")

    clock += 0.01
    nudge(2)
    requireS3(scheduled.count == 2 && posted.count == 2, "A focus move after the trailing change must wait")
    focused.accessibilityElementDidLoseFocus()
    requireS3(scheduled[1].work.isCancelled, "A focus loss must cancel the trailing focus move")
    let startOrder = elements().compactMap(\.accessibilityIdentifier)
    requireS3(affine_ios_host_shell_accessibility_scroll(
      host, Float(center.x), Float(center.y), -Float(canvas.bounds.height), nil) == 2,
      "The shell must accept a long scroll")
    controller.renderFrameNow()
    requireS3(elements().compactMap(\.accessibilityIdentifier) != startOrder,
      "A long scroll must change the element order")
    requireS3(posted.count == 2 && scheduled.count == 3 && !scheduled[2].work.isCancelled
      && abs(scheduled[2].delay - 0.09) < 1e-9,
      "An order change inside the window must wait for the window end")
    clock += 0.09
    scheduled[2].work.perform()
    requireS3(posted.map { $0.0 } == [.layoutChanged, .layoutChanged, .layoutChanged],
      "The trailing order change must post without a focused element")

    func flipDirection() {
      let view = controller.view!
      view.semanticContentAttribute =
        view.effectiveUserInterfaceLayoutDirection == .rightToLeft ? .forceLeftToRight : .forceRightToLeft
      bridge.refresh()
    }
    scheduled.removeAll()
    posted.removeAll()
    clock += 1
    flipDirection()
    requireS3(posted.map { $0.0 } == [.layoutChanged] && scheduled.isEmpty,
      "The first order change must post a layout change at once")
    for _ in 0..<3 {
      clock += 0.02
      flipDirection()
    }
    requireS3(posted.count == 1 && scheduled.count == 1 && abs(scheduled[0].delay - 0.08) < 1e-9,
      "Order changes inside 100 ms must share one trailing change at the window end")
    clock += 0.04
    scheduled[0].work.perform()
    scheduled[0].work.perform()
    requireS3(posted.map { $0.0 } == [.layoutChanged, .layoutChanged],
      "The trailing order change must post once")
    clock += 0.01
    flipDirection()
    requireS3(posted.count == 2 && scheduled.count == 2 && !scheduled[1].work.isCancelled,
      "An order change after the trailing change must wait")
    clock += 0.2
    flipDirection()
    requireS3(posted.count == 3 && scheduled.count == 2 && scheduled[1].work.isCancelled,
      "A change after a late window end must post at once and replace the trailing change")
    requireS3(controller.view.effectiveUserInterfaceLayoutDirection == originalLayoutDirection,
      "The order checks must restore the layout direction")
    controller.view.semanticContentAttribute = originalDirection

    func centerBlock(other: UIAccessibilityElement? = nil) -> UIAccessibilityElement {
      guard let block = elements().first(where: {
        $0.accessibilityIdentifier?.hasPrefix("mobile.page.block.") == true && $0 !== other
          && abs($0.accessibilityFrameInContainerSpace.midY - center.y) < 200
      }) else {
        requireS3(false, "The scrolled Page must expose a body block near the viewport center")
        fatalError()
      }
      return block
    }
    @discardableResult
    func focusCenterBlock() -> UIAccessibilityElement {
      let block = centerBlock()
      block.accessibilityElementDidBecomeFocused()
      controller.renderFrameNow()
      return block
    }
    /// Focuses a block, posts a leading focus move, and leaves one trailing focus move.
    @discardableResult
    func pendFocusMove() -> UIAccessibilityElement {
      let block = focusCenterBlock()
      settleStableScrollOffset(steps: [4])
      clock += 1
      nudge(4)
      clock += 0.01
      nudge(-4)
      requireS3(posted.count == 1 && scheduled.count == 1 && !scheduled[0].work.isCancelled,
        "A focus move inside the window must wait")
      return block
    }

    var block = pendFocusMove()
    clock += 0.01
    flipDirection()
    requireS3(posted.count == 1 && scheduled.count == 1 && !scheduled[0].work.isCancelled,
      "An order change must join the trailing focus move")
    centerBlock(other: block).accessibilityElementDidBecomeFocused()
    requireS3(!scheduled[0].work.isCancelled, "A focus switch must keep a trailing change with an order change")
    clock += 0.08
    scheduled[0].work.perform()
    requireS3(posted.count == 2, "A trailing change with an order change must post after a focus switch")
    controller.view.semanticContentAttribute = originalDirection
    bridge.refresh(notification: .suppress)

    block = pendFocusMove()
    centerBlock(other: block).accessibilityElementDidBecomeFocused()
    requireS3(scheduled[0].work.isCancelled, "A focus switch must cancel the trailing focus move of the old element")
    scheduled[0].work.perform()
    requireS3(posted.count == 1, "A cancelled trailing change must post nothing")
    clock += 0.02
    nudge(4)
    requireS3(posted.count == 1 && scheduled.count == 2 && !scheduled[1].work.isCancelled
      && abs(scheduled[1].delay - 0.07) < 1e-9,
      "A move of the new focused element must wait for the rest of the window")
    bridge.voiceOverRunning = { false }
    clock += 0.07
    scheduled[1].work.perform()
    bridge.voiceOverRunning = { true }
    requireS3(posted.count == 1, "A trailing change must post nothing after the services stop")
    scheduled[1].work.perform()
    requireS3(posted.count == 1, "A flushed trailing change must post nothing again")

    pendFocusMove()
    requireS3(canvas.accessibilityScroll(.up) && scheduled[0].work.isCancelled,
      "A page scroll notification must cancel the trailing change")

    pendFocusMove()
    controller.renderFrameNow(accessibilityNotification: .post(.screenChanged))
    requireS3(scheduled[0].work.isCancelled && posted.last?.0 == .screenChanged,
      "A screen change must cancel the trailing change")

    focusCenterBlock()
    scheduled.removeAll()
    clock += 1
    posted.removeAll()
    controller.renderFrameNow(accessibilityNotification: .post(.layoutChanged))
    requireS3(posted.map { $0.0 } == [.layoutChanged], "An explicit layout change must post on an unchanged tree")
    clock += 0.01
    nudge(4)
    requireS3(posted.count == 1 && scheduled.count == 1 && !scheduled[0].work.isCancelled
      && abs(scheduled[0].delay - 0.09) < 1e-9,
      "An explicit layout change must start the layout change window")
    clock += 0.01
    controller.renderFrameNow(accessibilityNotification: .post(.layoutChanged))
    requireS3(posted.count == 2 && scheduled[0].work.isCancelled,
      "An explicit layout change must cancel the trailing change")
    clock += 0.01
    flipDirection()
    requireS3(posted.count == 2 && scheduled.count == 2 && !scheduled[1].work.isCancelled,
      "An order change after an explicit layout change must wait")
    bridge.clear()
    requireS3(scheduled[1].work.isCancelled, "Clearing the bridge must cancel the trailing change")
    controller.view.semanticContentAttribute = originalDirection
    bridge.refresh()

    requireS3(affine_ios_host_shell_accessibility_scroll(host, Float(center.x), Float(center.y), 100_000, nil) > 0,
      "The shell must scroll the Page to the top")
    controller.renderFrameNow(accessibilityNotification: .suppress)
    scheduled.removeAll()
    posted.removeAll()
    clock += 1
    flipDirection()
    clock += 0.01
    flipDirection()
    requireS3(posted.count == 1 && scheduled.count == 1 && !scheduled[0].work.isCancelled,
      "An order change inside the window must wait")
    requireS3(!canvas.accessibilityScroll(.up) && posted.count == 1 && !scheduled[0].work.isCancelled,
      "A refused scroll at the top must keep the trailing order change")
    clock += 0.09
    scheduled[0].work.perform()
    requireS3(posted.map { $0.0 } == [.layoutChanged, .layoutChanged],
      "The kept trailing order change must post once")
    smokeLog("Accessibility layout throttle: leading, one trailing for order and focus moves, focus switch, and cancellation")

    let wasReadonly = affine_ios_host_is_surface_readonly(host)
    canvas.removeFromSuperview()
    requireS3(canvas.window == nil && canvas.accessibilityElements == nil,
      "Detaching the canvas must clear its virtual elements")
    requireS3(!readonly.accessibilityActivate() && affine_ios_host_is_surface_readonly(host) == wasReadonly
      && affine_ios_host_shell_route(host) == 5,
      "A retained active control must leave the Page and its state unchanged after detach")
    smokeLog("PASS: iOS shell accessibility order, focus geometry, scroll, escape, actions, and UITextInput")
  }

  @MainActor
  static func testShellAccessibilityPageScrollAnnouncements() {
    let en = Locale(identifier: "en_US")
    let cases: [(Float, Float, Locale, String)] = [
      (720, 900, en, "80%"),
      (900, 900, en, "100%"),
      (180, 900, en, "20%"),
      (0, 900, en, "0%"),
      (450, 900, en, "50%"),
      (1, 900, en, "1%"),
      (899, 900, en, "99%"),
      (3, 9_000, en, "0.1%"),
      (8_999, 9_000, en, "99.9%"),
      (1, 1_000_000, en, "0.001%"),
      (680, 22_600, en, "3.1%"),
      (880, 23_100, en, "3.9%"),
      (720, 900, Locale(identifier: "de_DE"), "80\u{00A0}%"),
    ]
    for (offset, maxOffset, locale, expected) in cases {
      let page = AffineIosPageScroll(offset_y: offset, max_offset_y: maxOffset)
      let announcement = ShellAccessibilityBridge.pageScrollAnnouncement(page, locale: locale)
      requireS3(announcement == expected, "Page \(offset) of \(maxOffset) must read \(expected), not \(announcement)")
    }
    // Steps of 100 pt or more read new rising percents, and only the ends read 0% and 100%.
    // Each range checks 40 steps from the start, around 50%, and up to the end.
    for (maxOffset, step) in [(900, 100), (22_600, 100), (1_000_000, 720), (5_000_000, 100)] as [(Float, Float)] {
      let middle = (maxOffset / 2 / step).rounded(.down) * step
      let samples = (0..<40).flatMap { k -> [Float] in
        [Float(k) * step, middle + Float(k - 20) * step, maxOffset - Float(k) * step]
      }
      let offsets = Set(samples.filter { 0...maxOffset ~= $0 }).sorted()
      requireS3(offsets.first == 0 && offsets.last == maxOffset && offsets.count <= 120,
        "The samples of \(maxOffset) must include both ends")
      var lastValue = -1.0
      for offset in offsets {
        let text = ShellAccessibilityBridge.pageScrollAnnouncement(
          AffineIosPageScroll(offset_y: offset, max_offset_y: maxOffset), locale: en)
        let value = Double(text.dropLast()) ?? -1
        requireS3(value > lastValue && (value == 0) == (offset == 0) && (value == 100) == (offset == maxOffset),
          "Page \(offset) of \(maxOffset) must read a new rising percent after \(lastValue): \(text)")
        lastValue = value
      }
    }
    smokeLog("PASS: Page scroll announcements read locale percents without points")
  }

  /// 8. Mobile shell root: launch on the 4-TabBar `Home`, open a document into the `Page` route,
  ///    type CJK and Latin text through `UITextInput` into the embedded editor, query caret
  ///    geometry, return with back, type into `Search` through the same `UITextInput`, unwind
  ///    the route history with `MobileBackCoordinator`, and reopen a flushed SQLite workspace.
  @MainActor
  static func testMobileShellRootRoutesTextInputSearchBackAndSqliteReopen() async throws {
    let base = FileManager.default.temporaryDirectory.appendingPathComponent("shell-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: base) }
    let bootstrap = HostBootstrapCoordinator(documentsDirectory: base)
    let snapshot = LegacyLocalStorageSnapshot(
      origin: "capacitor://localhost", length: 0, keys: [], entries: [:], idbAccessCount: 0
    )
    _ = try bootstrap.applySnapshot(snapshot)
    try bootstrap.createFirstLocalWorkspaceIfNeeded(nowMs: 1_764_000_000_000, cloudIsClear: true)
    guard let workspaceID = bootstrap.allowlistedLocalIds.first else {
      requireS3(false, "the first workspace must be registered before the shell mounts")
      return
    }
    var controller: MetalHostViewController? = MetalHostViewController(
      root: .shell, bootstrapCoordinator: bootstrap
    )
    controller?.view.frame = CGRect(x: 0, y: 0, width: 390, height: 844)
    controller?.loadViewIfNeeded()
    controller?.retryBootstrapIfNeeded()
    controller?.view.layoutIfNeeded()
    guard let host = controller?.hostPointer, let view = controller?.textHostView else {
      requireS3(false, "shell MetalHostViewController must initialize hostHandle")
      return
    }
    _ = affine_ios_host_render_frame(host, 0.1)
    requireS3(affine_ios_host_shell_route(host) == 1, "shell must launch on Home")
    requireS3(shellNodeCenter(host, "mobile.tab.new_page") != nil, "The tab bar must show New Page")
    requireS3(shellNodeCenter(host, "mobile.home.quick_search") != nil, "Home must show Quick search")
    requireS3(affine_ios_host_utf16_len(host) == 0, "Home must expose no editor text")

    shellTap(host, view, 1, "mobile.home.doc.")
    requireS3(affine_ios_host_shell_route(host) == 5, "Home row tap must open the Page route")
    await waitForPageBlocks(host) { _ = affine_ios_host_render_frame(host, 2.0) }
    shellTap(host, view, 2, "mobile.page.block.")
    requireS3(affine_ios_host_wants_software_keyboard(host), "page block tap must want the keyboard")
    let before = affine_ios_host_utf16_len(host)
    view.insertText("Hi 世界")
    requireS3(
      affine_ios_host_utf16_len(host) == before + 5 && shellText(host).contains("Hi 世界"),
      "UITextInput must write into the embedded page editor, got '\(shellText(host))'"
    )
    if let selected = view.selectedTextRange {
      let caret = view.caretRect(for: selected.end)
      requireS3(caret.height > 0 && caret.minY > 0, "page caret rect must be live, got \(caret)")
    } else {
      requireS3(false, "page editor must expose a selected AffineTextRange")
    }

    requireS3(affine_ios_host_handle_back(host), "back must leave the page")
    _ = affine_ios_host_render_frame(host, 3.0)
    requireS3(affine_ios_host_shell_route(host) == 1, "back must return to Home")
    requireS3(affine_ios_host_utf16_len(host) == 0, "Home must release the page editor input")

    shellTap(host, view, 4, "mobile.home.quick_search")
    requireS3(affine_ios_host_shell_route(host) == 4, "Quick search tap must open Search")
    shellTap(host, view, 5, "mobile.search.input")
    requireS3(
      affine_ios_host_wants_software_keyboard(host) && !affine_ios_host_is_surface_readonly(host),
      "Search field focus must want the keyboard"
    )
    requireS3(affine_ios_host_utf16_len(host) == 0, "Search must launch with an empty query")
    view.insertText("同步")
    requireS3(shellText(host) == "同步", "UITextInput must write the Search query, got '\(shellText(host))'")

    var steps = 0
    while affine_ios_host_handle_back(host) {
      steps += 1
      requireS3(steps < 8, "back must reach the root route")
    }
    requireS3(affine_ios_host_shell_route(host) == 1, "back must unwind to Home")
    controller?.flushShellWorkspace()
    controller = nil

    func openShell() -> OpaquePointer? {
      let shell = "en-US".withCString { tag in
        affine_ios_host_create_shell(nil, 390, 844, 3, tag, 1_764_000_000_000, 480, false)
      }
      guard let shell else { return nil }
      let reopenedBootstrap = HostBootstrapCoordinator(documentsDirectory: base)
      guard (try? reopenedBootstrap.applySnapshot(snapshot)) != nil,
        reopenedBootstrap.allowlistedLocalIds == [workspaceID]
      else {
        affine_ios_host_destroy(shell)
        return nil
      }
      reopenedBootstrap.closeAllForShell()
      let mounted = base.path.withCString { dir in
        "[\"\(workspaceID)\"]".withCString { ids in
          affine_ios_host_shell_mount_workspaces(shell, dir, ids, 1_764_000_000_000)
        }
      }
      requireS3(mounted, "shell must mount the local SQLite workspace")
      _ = affine_ios_host_render_frame(shell, 0.1)
      return shell
    }
    guard let first = openShell() else {
      requireS3(false, "shell host create failed")
      return
    }
    requireS3(shellNodeCenter(first, "mobile.home.doc.") != nil, "local workspace must show Getting Started")
    let existingRows = Set(shellNodeIds(first).filter { $0.hasPrefix("mobile.home.doc.") })
    var savedTexts: [String] = []
    for (index, body) in ["First 本地", "Second 本地"].enumerated() {
      let frame = UInt64(10 + 4 * index)
      shellTap(first, view, frame, "mobile.tab.new_page")
      requireS3(affine_ios_host_shell_route(first) == 5, "new document must open the Page route")
      shellTap(first, view, frame + 1, "mobile.page.block.")
      Array(body.utf16).withUnsafeBufferPointer { buf in
        affine_ios_host_insert_text(first, buf.baseAddress, buf.count)
      }
      let savedText = shellText(first)
      requireS3(savedText.contains(body), "shell page must hold typed text, got '\(savedText)'")
      savedTexts.append(savedText)
      requireS3(affine_ios_host_handle_back(first), "back must return from the new document")
      _ = affine_ios_host_render_frame(first, Double(frame + 2))
    }
    let createdRows = shellNodeIds(first).filter {
      $0.hasPrefix("mobile.home.doc.") && !existingRows.contains($0)
    }
    requireS3(createdRows.count == 2, "the mounted workspace must list both new documents")
    requireS3(affine_ios_host_shell_flush_workspace(first) >= 0, "flush must commit the shell edits")
    affine_ios_host_destroy(first)

    guard let reopened = openShell() else {
      requireS3(false, "reopened shell host create failed")
      return
    }
    defer { affine_ios_host_destroy(reopened) }
    var reopenedTexts: [String] = []
    for (index, row) in createdRows.enumerated() {
      let frame = UInt64(20 + 4 * index)
      shellTap(reopened, view, frame, row)
      requireS3(affine_ios_host_shell_route(reopened) == 5, "reopened Home row must open the page")
      await waitForPageBlocks(reopened) { _ = affine_ios_host_render_frame(reopened, Double(frame)) }
      shellTap(reopened, view, frame + 1, "mobile.page.block.")
      reopenedTexts.append(shellText(reopened))
      if index == 0 {
        let beforeEdit = shellText(reopened)
        let edit = Array(" Reopened".utf16)
        edit.withUnsafeBufferPointer { buf in
          affine_ios_host_insert_text(reopened, buf.baseAddress, buf.count)
        }
        requireS3(shellText(reopened) != beforeEdit, "the reopened page must remain editable")
        requireS3(affine_ios_host_shell_flush_workspace(reopened) >= 0, "the reopened edit must flush")
      }
      requireS3(affine_ios_host_handle_back(reopened), "back must leave the reopened document")
      _ = affine_ios_host_render_frame(reopened, Double(frame + 2))
    }
    requireS3(reopenedTexts.sorted() == savedTexts.sorted(), "cold reopen must recover both exact bodies")

    smokeLog("PASS [8/8]: mobile shell root Home -> Page UITextInput CJK + caret, back, Search UITextInput, back unwind, and SQLite cold reopen passed")
  }
}

/// A Keychain double for the cloud bridge. `locked` answers like a locked device.
final class MemoryCloudKeychain: CloudKeychainStore, @unchecked Sendable {
  private let lock = NSLock()
  private var items: [String: Data] = [:]
  private var isLocked = false

  private func guarded<T>(_ body: () -> T) -> T {
    lock.lock()
    defer { lock.unlock() }
    return body()
  }


  var locked: Bool {
    get { guarded { isLocked } }
    set { guarded { isLocked = newValue } }
  }

  var snapshot: [String: Data] { guarded { items } }

  func seed(service: String, account: String, data: Data) {
    guarded { items["\(service)|\(account)"] = data }
  }

  func read(service: String, account: String) -> (OSStatus, Data) {
    guarded {
      if isLocked { return (errSecInteractionNotAllowed, Data()) }
      guard let data = items["\(service)|\(account)"] else { return (errSecItemNotFound, Data()) }
      return (errSecSuccess, data)
    }
  }

  func write(_ data: Data, service: String, account: String) -> OSStatus {
    guarded {
      if isLocked { return errSecInteractionNotAllowed }
      items["\(service)|\(account)"] = data
      return errSecSuccess
    }
  }

  func delete(service: String, account: String) -> OSStatus {
    guarded {
      if isLocked { return errSecInteractionNotAllowed }
      items.removeValue(forKey: "\(service)|\(account)")
      return errSecSuccess
    }
  }

  /// A locked device still lists item names; only data reads and writes fail.
  func list(service: String) -> (OSStatus, Data) {
    guarded {
      let accounts = items.keys.compactMap { key -> String? in
        let parts = key.split(separator: "|", maxSplits: 1)
        return parts.count == 2 && parts[0] == service ? "\(parts[1])\n" : nil
      }
      return (accounts.isEmpty ? errSecItemNotFound : errSecSuccess, Data(accounts.joined().utf8))
    }
  }
}

/// Cloud events in arrival order. `next` blocks the caller until a matching event arrives.
final class CloudEventInbox: @unchecked Sendable {
  private let lock = NSLock()
  private let available = DispatchSemaphore(value: 0)
  private var events: [(String, [String: Any])] = []

  private func guarded<T>(_ body: () -> T) -> T {
    lock.lock()
    defer { lock.unlock() }
    return body()
  }


  var pending: Int { guarded { events.count } }

  func push(_ type: String, _ object: [String: Any]) {
    guarded { events.append((type, object)) }
    available.signal()
  }

  func next() -> (String, [String: Any]) {
    available.wait()
    return guarded { events.removeFirst() }
  }

  /// The next event of `type`. Events of other types before it are dropped.
  func next(_ type: String) -> [String: Any] {
    while true {
      let (seen, object) = next()
      if seen == type {
        return object
      }
    }
  }
}

extension IosHostS3SmokeTest {
  @MainActor
  static func testCloudHostBridgeKeychainLockCallbackRoutingAndSignOut() {
    let keychain = MemoryCloudKeychain()
    let inbox = CloudEventInbox()
    guard
      let bridge = CloudHostBridge(
        installationId: "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d",
        deviceName: "Smoke iPhone",
        keychain: keychain,
        eventQueue: DispatchQueue(label: "affine.cloud.smoke-events")
      )
    else {
      requireS3(false, "CloudHostBridge must start the Rust cloud runtime")
      return
    }
    bridge.onEvent = { type, object in inbox.push(type, object) }
    let legacy = Data(#"{"version":1,"accessToken":"a"}"#.utf8)
    keychain.seed(service: LegacyAuthBridge.keychainService, account: "https://app.affine.pro", data: legacy)

    // A locked device keeps every item: the restore reports a temporary failure, never a
    // missing account, and writes nothing.
    keychain.locked = true
    requireS3(bridge.restore(), "restore must reach the cloud runtime")
    let (lockedType, lockedEvent) = inbox.next()
    requireS3(
      lockedType == "error" && lockedEvent["command"] as? String == "restore"
        && (lockedEvent["message"] as? String ?? "").contains("temporarily unavailable"),
      "a locked Keychain must surface as temporarily unavailable (got \(lockedType) \(lockedEvent))"
    )
    requireS3(
      keychain.snapshot == ["\(LegacyAuthBridge.keychainService)|https://app.affine.pro": legacy],
      "a locked Keychain must keep the legacy item and gain no vault item"
    )

    // Only `affine://authentication` reaches Rust. Without a started sign-in the callback is
    // refused, and the event never echoes the callback payload.
    requireS3(!bridge.handleOpenUrl(URL(string: "affine://share-inbox")!), "share links stay with the share drain")
    requireS3(
      bridge.handleOpenUrl(
        URL(string: "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22secret-code%22%2C%22state%22%3A%22s%22%7D")!
      ),
      "sign-in callbacks reach the cloud runtime"
    )
    let (callbackType, callbackEvent) = inbox.next()
    requireS3(
      callbackType == "error" && callbackEvent["command"] as? String == "openUrl"
        && !"\(callbackEvent)".contains("secret-code"),
      "a callback without a started sign-in must be refused without echoing it (got \(callbackEvent))"
    )

    // A stored account signs out in two steps when it has unsynced changes: the shell saves a
    // local copy first, and the vault then keeps only a tombstone item.
    keychain.locked = false
    _ = keychain.delete(service: LegacyAuthBridge.keychainService, account: "https://app.affine.pro")
    let origin = "http://127.0.0.1:1"
    let record = #"{"retiredEpochs":[],"record":{"origin":"http://127.0.0.1:1","userId":"u1","generation":1,"sessionEpoch":7,"sessionId":"s","deviceName":null,"expiresAtMs":null,"credential":{"kind":"tokens","accessToken":"a","refreshToken":"r","accessExpiresAtMs":null},"pendingRefresh":null,"sessionExpired":false}}"#
    let vaultService = "app.affine.pro.credential-vault"
    keychain.seed(service: vaultService, account: "v1|\(origin)|u1", data: Data(record.utf8))
    requireS3(bridge.restore(), "restore must reach the cloud runtime")
    let restored = inbox.next("account")
    requireS3(restored["access"] as? String == "active", "a stored account must restore as active (got \(restored))")
    requireS3(bridge.signOut(origin: origin, userId: "u1", pendingUnsynced: 2, choice: 0), "sign-out must reach the cloud runtime")
    requireS3(inbox.next("signOut")["state"] as? String == "blocked", "unsynced changes must block the sign-out")
    requireS3(bridge.signOut(origin: origin, userId: "u1", pendingUnsynced: 2, choice: 2), "save-a-copy sign-out must reach the cloud runtime")
    _ = inbox.next("saveLocalCopy")
    requireS3(inbox.next("signOut")["state"] as? String == "savingLocalCopy", "the session must stay while the copy is saved")
    requireS3(bridge.completeLocalCopySignOut(origin: origin, userId: "u1"), "the copy report must reach the cloud runtime")
    requireS3(inbox.next("signOut")["state"] as? String == "signedOut", "the account must sign out after the copy")
    let items = keychain.snapshot.keys.filter { $0.hasPrefix(vaultService) }
    requireS3(
      items == ["\(vaultService)|retired|\(origin)|u1"],
      "a signed-out account must keep only its tombstone item (got \(items))"
    )

    bridge.close()
    requireS3(!bridge.restore(), "a closed bridge must refuse commands")
    smokeLog("PASS [9/12]: CloudHostBridge kept a locked Keychain intact, routed only affine://authentication callbacks, and signed out through a local copy")
  }
}

/// A local Socket.IO server that joins the test workspace and sends text messages of exact sizes.
final class SmokeSocketServer: @unchecked Sendable {
  private let listener: NWListener
  private let queue = DispatchQueue(label: "affine.cloud.smoke-socket-server")
  private let heartbeat: DispatchSourceTimer
  private let accepted = DispatchSemaphore(value: 0)
  private let lock = NSLock()
  private var connections: [NWConnection] = []
  // Only the server queue reads or changes the active connections.
  private var active: [NWConnection] = []

  init() throws {
    let parameters = NWParameters.tcp
    parameters.defaultProtocolStack.applicationProtocols.insert(NWProtocolWebSocket.Options(), at: 0)
    listener = try NWListener(using: parameters, on: .any)
    heartbeat = DispatchSource.makeTimerSource(queue: queue)
    let ready = DispatchSemaphore(value: 0)
    listener.stateUpdateHandler = { state in
      if case .ready = state {
        ready.signal()
      }
    }
    listener.newConnectionHandler = { [weak self] connection in self?.accept(connection) }
    heartbeat.schedule(deadline: .now() + 25, repeating: 25)
    heartbeat.setEventHandler { [weak self] in
      guard let self else { return }
      for connection in active {
        send(Data("2".utf8), on: connection)
      }
    }
    heartbeat.resume()
    listener.start(queue: queue)
    ready.wait()
  }

  var port: UInt16 { listener.port?.rawValue ?? 0 }

  private func accept(_ connection: NWConnection) {
    connection.stateUpdateHandler = { [weak self, weak connection] state in
      guard let self, let connection else { return }
      switch state {
      case .ready:
        active.append(connection)
        send(Data(#"0{"sid":"eio","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#.utf8), on: connection)
        lock.lock()
        connections.append(connection)
        lock.unlock()
        accepted.signal()
      case .failed, .cancelled:
        active.removeAll { $0 === connection }
      default:
        break
      }
    }
    connection.start(queue: queue)
    drain(connection)
  }

  /// Answer the connect packet and acknowledge the join with the ID from the request.
  private func drain(_ connection: NWConnection) {
    connection.receiveMessage { [weak self] data, _, _, error in
      guard let self, error == nil, let data else { return }
      let text = String(decoding: data, as: UTF8.self)
      if text.hasPrefix("40") {
        send(Data(#"40{"sid":"sio"}"#.utf8), on: connection)
      } else if text.hasPrefix("42") {
        let packet = text.dropFirst(2)
        let ack = packet.prefix { $0.isASCII && $0.isNumber }
        if !ack.isEmpty, packet.dropFirst(ack.count).hasPrefix(#"["space:join-batch","#) {
          let response = #"43\#(ack)[{"data":{"clientId":"smoke","success":true,"protocolVersion":1}}]"#
          send(Data(response.utf8), on: connection)
        }
      }
      drain(connection)
    }
  }

  /// The next client that opened a socket.
  func nextConnection() -> NWConnection {
    accepted.wait()
    lock.lock()
    defer { lock.unlock() }
    return connections.removeFirst()
  }

  /// Queue one text message. Messages on one connection keep their order. The caller waits for
  /// the client events, not for the network stack: a client that ends the socket in the middle
  /// of a message never takes the rest of it.
  func send(_ text: Data, on connection: NWConnection) {
    let context = NWConnection.ContentContext(
      identifier: "text",
      metadata: [NWProtocolWebSocket.Metadata(opcode: .text)]
    )
    connection.send(content: text, contentContext: context, isComplete: true, completion: .idempotent)
  }

  func stop() {
    queue.sync {
      heartbeat.cancel()
      active.forEach { $0.cancel() }
      listener.cancel()
    }
  }
}

/// Answers every HTTP request with an OAuth preflight reply. An Apple request gets the JSON
/// `state` that Sign in with Apple uses.
final class SmokeOAuthServer: @unchecked Sendable {
  private let listener: NWListener
  private let queue = DispatchQueue(label: "affine.cloud.smoke-oauth-server")

  init() throws {
    listener = try NWListener(using: .tcp, on: .any)
    let ready = DispatchSemaphore(value: 0)
    listener.stateUpdateHandler = { state in
      if case .ready = state {
        ready.signal()
      }
    }
    listener.newConnectionHandler = { [weak self] connection in
      guard let self else {
        return
      }
      connection.start(queue: queue)
      read(connection, Data())
    }
    listener.start(queue: queue)
    ready.wait()
  }

  var port: UInt16 { listener.port?.rawValue ?? 0 }

  private func read(_ connection: NWConnection, _ received: Data) {
    connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, done, error in
      guard let self else {
        return
      }
      var buffer = received
      buffer.append(data ?? Data())
      if let end = buffer.range(of: Data("\r\n\r\n".utf8)) {
        let head = String(decoding: buffer[..<end.lowerBound], as: UTF8.self).lowercased()
        let length = head.split(separator: "\r\n").compactMap { line -> Int? in
          let parts = line.split(separator: ":", maxSplits: 1)
          return parts.count == 2 && parts[0] == "content-length"
            ? Int(parts[1].trimmingCharacters(in: .whitespaces)) : nil
        }.first ?? 0
        let body = buffer[end.upperBound...]
        if body.count >= length {
          answer(connection, apple: String(decoding: body, as: UTF8.self).contains(#""Apple""#))
          return
        }
      }
      if error == nil && !done {
        read(connection, buffer)
      } else {
        connection.cancel()
      }
    }
  }

  private func answer(_ connection: NWConnection, apple: Bool) {
    let state = apple ? "%7B%22state%22%3A%22apple-state%22%7D" : "google-state"
    let json = #"{"url":"https://accounts.example.com/auth?state=\#(state)"}"#
    let reply = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \(json.utf8.count)\r\nConnection: close\r\n\r\n\(json)"
    connection.send(content: Data(reply.utf8), completion: .contentProcessed { _ in connection.cancel() })
  }

  func stop() {
    listener.cancel()
  }
}

/// Test sign-in sheets in the order that the bridge made them. `next` blocks the caller until
/// the bridge makes one more.
final class SmokeSignInSheets: @unchecked Sendable {
  final class Sheet: CloudSignInSheet, @unchecked Sendable {
    let request: CloudSignInRequest
    let token: UInt64
    private let lock = NSLock()
    private var cancelCount = 0

    init(request: CloudSignInRequest, token: UInt64) {
      self.request = request
      self.token = token
    }

    var cancels: Int {
      lock.lock()
      defer { lock.unlock() }
      return cancelCount
    }

    func start() -> Bool {
      true
    }

    func cancel() {
      lock.lock()
      cancelCount += 1
      lock.unlock()
    }
  }

  private let lock = NSLock()
  private let made = DispatchSemaphore(value: 0)
  private var sheets: [Sheet] = []
  private var taken = 0

  var count: Int {
    lock.lock()
    defer { lock.unlock() }
    return sheets.count
  }

  func make(_ request: CloudSignInRequest, _ token: UInt64) -> CloudSignInSheet {
    let sheet = Sheet(request: request, token: token)
    lock.lock()
    sheets.append(sheet)
    lock.unlock()
    made.signal()
    return sheet
  }

  func next() -> Sheet {
    made.wait()
    lock.lock()
    defer { lock.unlock() }
    taken += 1
    return sheets[taken - 1]
  }
}

/// Records `AudioSessionBridge` session calls from its serial queue and other threads.
final class AudioSessionRecorder: @unchecked Sendable {
  private let lock = NSLock()
  private var calls: [Bool] = []
  private var failing = false

  var failActivation: Bool {
    get { lock.withLock { failing } }
    set { lock.withLock { failing = newValue } }
  }

  var applied: [Bool] {
    lock.withLock { calls }
  }

  func record(_ values: [Bool]) {
    lock.withLock { calls = values }
  }

  func apply(_ active: Bool) throws {
    let fail = lock.withLock {
      calls.append(active)
      return active && failing
    }
    if fail {
      throw NSError(domain: "AudioSessionRecorder", code: 1)
    }
  }
}

/// A `space:broadcast-doc-updates` message of exactly `size` bytes, and the update bytes that it
/// carries. JSON spaces pad the message to the exact size.
func broadcastDocUpdate(size: Int) -> (message: Data, update: Data) {
  let prefix = #"42["space:broadcast-doc-updates",{"spaceType":"workspace","spaceId":"ws","docId":"page-1","updates":[""#
  let suffix = #""],"timestamp":1}"#
  let room = size - prefix.utf8.count - suffix.utf8.count - 1
  let update = Data((0..<(room / 4 * 3)).map { UInt8(truncatingIfNeeded: $0 &* 31 &+ 7) })
  let encoded = update.base64EncodedString()
  let message = Data((prefix + encoded + suffix + String(repeating: " ", count: room - encoded.utf8.count) + "]").utf8)
  return (message, update)
}

/// A `probe` event JSON of exactly `size` bytes.
func probeEvent(seq: Int, size: Int) -> Data {
  let head = #"{"type":"probe","seq":\#(seq),"pad":""#
  return Data((head + String(repeating: "x", count: size - head.utf8.count - 2) + #""}"#).utf8)
}

func medianMs(_ samples: [Double]) -> Double {
  samples.sorted()[samples.count / 2] * 1000
}

extension IosHostS3SmokeTest {
  /// The next `peerEvent` named `event`. Other events before it are collected in `skipped`, and
  /// a socket that ends first fails the test.
  static func nextPeerEvent(_ inbox: CloudEventInbox, _ event: String, skipped: inout [String]) -> [String: Any] {
    while true {
      let (type, object) = inbox.next()
      let name = object["event"] as? String ?? ""
      if type == "peerEvent" && name == event {
        return object
      }
      requireS3(
        type != "peerEvent" || name != "disconnected",
        "the socket ended before the peer event \(event) (got \(object["message"] ?? object), skipped \(skipped))"
      )
      switch type {
      case "peerEvent":
        skipped.append("peerEvent:\(name)")
      case "workspaceSync":
        skipped.append("workspaceSync:\(object["connection"] ?? "?"):\(object["state"] ?? "?")")
      default:
        skipped.append(type)
      }
    }
  }

  @MainActor
  static func testCloudHostBridgeSocketMessagesUpTo64MiB() throws {
    let oversizedSize = CloudHostBridge.maxSocketMessageBytes + 1
    var oversized = Data(#"42["space:broadcast-doc-updates",{"spaceType":"workspace","spaceId":"ws","docId":"page-1","updates":["AA=="],"timestamp":1}"#.utf8)
    oversized.append(Data(repeating: 0x20, count: oversizedSize - oversized.count - 1))
    oversized.append(0x5D)
    requireS3(oversized.count == oversizedSize, "the oversized test message must be \(oversizedSize) B")
    let server = try SmokeSocketServer()
    defer { server.stop() }
    let origin = "http://127.0.0.1:\(server.port)"
    let keychain = MemoryCloudKeychain()
    let record = #"{"retiredEpochs":[],"record":{"origin":"\#(origin)","userId":"u1","generation":1,"sessionEpoch":7,"sessionId":"s","deviceName":null,"expiresAtMs":null,"credential":{"kind":"tokens","accessToken":"a","refreshToken":"r","accessExpiresAtMs":null},"pendingRefresh":null,"sessionExpired":false}}"#
    keychain.seed(service: "app.affine.pro.credential-vault", account: "v1|\(origin)|u1", data: Data(record.utf8))
    let inbox = CloudEventInbox()
    guard
      let bridge = CloudHostBridge(
        installationId: "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d",
        deviceName: "Smoke iPhone",
        keychain: keychain,
        eventQueue: DispatchQueue(label: "affine.cloud.smoke-socket-events")
      )
    else {
      requireS3(false, "CloudHostBridge must start the Rust cloud runtime")
      return
    }
    defer { bridge.close() }
    bridge.onEvent = { type, object in inbox.push(type, object) }
    requireS3(bridge.restore(), "restore must reach the cloud runtime")
    requireS3(inbox.next("account")["access"] as? String == "active", "the stored account must restore as active")
    requireS3(bridge.connectWorkspace(origin: origin, userId: "u1", workspaceId: "ws"), "connect must reach the cloud runtime")
    requireS3(inbox.next("syncPeers")["count"] as? Int == 1, "one workspace must connect")
    let connection = server.nextConnection()
    var skipped: [String] = []
    _ = nextPeerEvent(inbox, "ready", skipped: &skipped)

    // A message above the 1 MiB default of URLSessionWebSocketTask reaches Rust byte for byte.
    for size in [1024 * 1024 + 1, 2 * 1024 * 1024] {
      let (message, update) = broadcastDocUpdate(size: size)
      requireS3(message.count == size, "the test message must be \(size) B (got \(message.count) B)")
      server.send(message, on: connection)
      let event = nextPeerEvent(inbox, "remoteUpdate", skipped: &skipped)
      let received = (event["updates"] as? [String])?.first.flatMap { Data(base64Encoded: $0) }
      requireS3(
        received == update,
        "a \(size) B message must reach Rust intact (got \(received?.count ?? -1) of \(update.count) update bytes, skipped \(skipped))"
      )
      smokeLog("socket message \(size) B reached Rust with all \(update.count) update bytes")
    }

    // A message above 64 MiB ends the socket with one error and releases it. Rust then opens
    // the next socket after its reconnect delay, so the bridge holds only that one.
    skipped.removeAll()
    server.send(oversized, on: connection)
    _ = nextPeerEvent(inbox, "disconnected", skipped: &skipped)
    requireS3(
      skipped.last?.contains(":ReconnectScheduled") == true,
      "the oversized message must end the transport (skipped \(skipped))"
    )
    _ = nextPeerEvent(inbox, "ready", skipped: &skipped)
    let openSocketCount = bridge.openSocketCount
    requireS3(openSocketCount == 1, "an oversized message must release its socket before the reconnect (got \(openSocketCount), skipped \(skipped))")
    requireS3(bridge.disconnectWorkspace(origin: origin, userId: "u1", workspaceId: "ws"), "disconnect must reach the cloud runtime")
    while true {
      let (type, object) = inbox.next()
      if type == "syncPeers" && object["count"] as? Int == 0 {
        break
      }
      skipped.append(type == "peerEvent" ? "peerEvent:\(object["event"] as? String ?? "")" : type)
    }
    requireS3(!skipped.contains("peerEvent:disconnected"), "an oversized message must end the socket once (got \(skipped))")
    smokeLog("PASS [10/12]: CloudHostBridge passed 1 MiB + 1 B and 2 MiB socket messages to Rust and ended the socket once at 64 MiB + 1 B")
  }

  @MainActor
  static func testCloudHostBridgeEventDecodeOrderSignInAttemptsAndClose() throws {
    let inbox = CloudEventInbox()
    let events = DispatchQueue(label: "affine.cloud.smoke-decode-events")
    guard
      let bridge = CloudHostBridge(
        installationId: "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d",
        deviceName: "Smoke iPhone",
        keychain: MemoryCloudKeychain(),
        eventQueue: events
      )
    else {
      requireS3(false, "CloudHostBridge must start the Rust cloud runtime")
      return
    }
    bridge.onEvent = { type, object in inbox.push(type, object) }

    // Events keep their order across sizes, and the event queue never decodes JSON.
    let sizes = [256, 4 * 1024 * 1024]
    let order = (0..<16).map { probeEvent(seq: $0, size: sizes[$0 % 2]) }
    order.forEach(bridge.deliverEvent)
    let seen = (0..<16).map { _ in inbox.next("probe")["seq"] as? Int ?? -1 }
    requireS3(seen == Array(0..<16), "256 B and 4 MiB events must keep their order (got \(seen))")
    for size in sizes {
      let json = probeEvent(seq: 0, size: size)
      let inline = (0..<9).map { _ -> Double in
        let start = CACurrentMediaTime()
        _ = try? JSONSerialization.jsonObject(with: json)
        return CACurrentMediaTime() - start
      }
      let queued = (0..<9).map { _ -> Double in
        events.suspend()
        bridge.deliverEvent(json)
        bridge.decodeQueue.sync {}
        let start = CACurrentMediaTime()
        events.resume()
        events.sync {}
        return CACurrentMediaTime() - start
      }
      _ = (0..<9).map { _ in inbox.next("probe") }
      smokeLog(String(
        format: "event %d B: decode on the event queue %.3f ms, event queue with decodeQueue %.3f ms (median of 9)",
        size, medianMs(inline), medianMs(queued)
      ))
    }

    // A local server answers the OAuth preflight, and test sheets stand in for the system sheets.
    let oauth = try SmokeOAuthServer()
    defer { oauth.stop() }
    let origin = "http://127.0.0.1:\(oauth.port)"
    let sheets = SmokeSignInSheets()
    bridge.signInSheetFactory = sheets.make
    let authorize = #"{"type":"authorize","url":"https://accounts.example.com/auth","callbackScheme":"affine"}"#
    bridge.deliverEvent(Data(authorize.utf8))
    _ = inbox.next("authorize")
    requireS3(sheets.count == 0, "no sheet opens before startOAuth")

    func step() -> String {
      inbox.next("signInStep")["step"] as? String ?? ""
    }
    /// The events up to the error of a refresh for an unknown account, which marks a point in
    /// the command order of Rust.
    func eventsUntilMarker() -> [String] {
      requireS3(bridge.refresh(origin: origin, userId: "unknown-user"), "refresh must reach the cloud runtime")
      var seen: [String] = []
      while true {
        let (type, object) = inbox.next()
        let command = object["command"] as? String ?? ""
        if type == "error" && command == "refresh" {
          return seen
        }
        seen.append(type == "error" ? "error:\(command)" : type == "signInStep" ? "signInStep:\(object["step"] ?? "")" : type)
      }
    }

    // Order A: Rust takes the Apple start before its sheet opens. The Google sheet ends at once,
    // so its cancel never reaches Rust.
    requireS3(bridge.startOAuth(origin: origin, provider: "Google"), "startOAuth must reach the cloud runtime")
    let google = sheets.next()
    requireS3(step() == "waiting_oauth", "the Google sign-in must wait for its callback")
    events.suspend()
    requireS3(bridge.startOAuth(origin: origin, provider: "Apple"), "startOAuth must reach the cloud runtime")
    bridge.finishWebSignIn(google.token, callback: nil)
    events.resume()
    let apple = sheets.next()
    requireS3(step() == "waiting_oauth", "the Apple sign-in must wait for its credential")
    requireS3(
      { if case .web = google.request { true } else { false } }() && { if case .apple = apple.request { true } else { false } }(),
      "authorize must open a web sheet and appleAuthorize an Apple sheet"
    )

    // Order B: after the Apple sheet opened, a late cancel and a late callback of the Google sheet
    // stay in the bridge.
    bridge.finishWebSignIn(google.token, callback: nil)
    let lateCallback = "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22google-state%22%7D"
    bridge.finishWebSignIn(google.token, callback: URL(string: lateCallback)!)
    let quiet = eventsUntilMarker()
    requireS3(
      !quiet.contains { $0.hasPrefix("signInStep") || $0 == "error:openUrl" },
      "a replaced sheet must send no cancel and no callback (got \(quiet))"
    )
    events.sync {}
    requireS3(google.cancels == 1 && apple.cancels == 0, "the Apple start must close only the Google sheet")
    requireS3(
      bridge.handleOpenUrl(URL(string: "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22other%22%7D")!),
      "sign-in callbacks reach the cloud runtime"
    )
    let mismatch = inbox.next("error")["message"] as? String ?? ""
    requireS3(!mismatch.contains("does not accept"), "the Apple sign-in must still wait for its credential (got \(mismatch))")

    // The active Apple sheet fails: it cancels the sign-in once.
    requireS3(bridge.finishSignIn(apple.token, cancelled: true)?.origin == origin, "the active sheet must cancel its origin")
    requireS3(bridge.finishSignIn(apple.token, cancelled: true) == nil, "an attempt ends once")
    requireS3(step() == "idle", "the cancelled sign-in must go back to idle")

    // A cancel from the shell also ends the open sheet, so the sheet adds no second cancel.
    requireS3(bridge.startOAuth(origin: origin, provider: "Google"), "startOAuth must reach the cloud runtime")
    let shellCancelled = sheets.next()
    requireS3(step() == "waiting_oauth", "the new Google sign-in must wait for its callback")
    requireS3(bridge.signIn(origin: origin, action: 6, text: nil), "cancel must reach the cloud runtime")
    bridge.finishWebSignIn(shellCancelled.token, callback: nil)
    let cancelSteps = eventsUntilMarker().filter { $0.hasPrefix("signInStep") }
    requireS3(cancelSteps == ["signInStep:idle"], "a shell cancel must reach Rust once (got \(cancelSteps))")
    events.sync {}
    requireS3(shellCancelled.cancels == 1, "a shell cancel must close the open sheet")

    // An authorize event that reached the bridge before a cancel or a newer start opens no
    // sheet when the event queue handles it later.
    for (replacement, expectedSteps) in [("cancel", ["signInStep:idle"]), ("Apple", ["signInStep:waiting_oauth"])] {
      requireS3(bridge.startOAuth(origin: origin, provider: "Google"), "startOAuth must reach the cloud runtime")
      let current = sheets.next()
      requireS3(step() == "waiting_oauth", "the Google sign-in must wait for its callback")
      let before = sheets.count
      events.suspend()
      bridge.deliverEvent(Data(authorize.utf8))
      bridge.decodeQueue.sync {}
      if replacement == "cancel" {
        requireS3(bridge.signIn(origin: origin, action: 6, text: nil), "cancel must reach the cloud runtime")
      } else {
        requireS3(bridge.startOAuth(origin: origin, provider: "Apple"), "startOAuth must reach the cloud runtime")
      }
      events.resume()
      if replacement == "Apple" {
        let apple = sheets.next()
        requireS3({ if case .apple = apple.request { true } else { false } }(), "the Apple start must open an Apple sheet")
      }
      let steps = eventsUntilMarker().filter { $0.hasPrefix("signInStep") }
      events.sync {}
      let opened = sheets.count - before
      requireS3(
        opened == (replacement == "Apple" ? 1 : 0),
        "a queued authorize event must open no sheet after the \(replacement) step (got \(opened) new sheets)"
      )
      requireS3(steps == expectedSteps, "a queued authorize event must send no cancel after the \(replacement) step (got \(steps))")
      requireS3(current.cancels == 1, "the \(replacement) step must close the open Google sheet")
      if replacement == "Apple" {
        requireS3(bridge.signIn(origin: origin, action: 6, text: nil), "cancel must reach the cloud runtime")
        _ = eventsUntilMarker()
      }
    }

    // The host thread took the Google authorize event before the Apple start, but the event
    // reaches the bridge only after it. Its Rust sign-in attempt ended, so it opens no sheet.
    requireS3(bridge.startOAuth(origin: origin, provider: "Google"), "startOAuth must reach the cloud runtime")
    let replacedSheet = sheets.next()
    let staleAuthorize = inbox.next("authorize")
    requireS3(staleAuthorize["attempt"] is NSNumber, "an authorize event must carry its sign-in attempt")
    requireS3(step() == "waiting_oauth", "the Google sign-in must wait for its callback")
    requireS3(bridge.startOAuth(origin: origin, provider: "Apple"), "startOAuth must reach the cloud runtime")
    let appleSheet = sheets.next()
    requireS3(step() == "waiting_oauth", "the Apple sign-in must wait for its credential")
    let sheetsBefore = sheets.count
    bridge.deliverEvent(try JSONSerialization.data(withJSONObject: staleAuthorize))
    bridge.decodeQueue.sync {}
    events.sync {}
    requireS3(sheets.count == sheetsBefore, "an authorize event of an ended attempt must open no sheet")
    requireS3(
      { if case .apple = appleSheet.request { true } else { false } }() && replacedSheet.cancels == 1 && appleSheet.cancels == 0,
      "only the Apple sheet must stay open"
    )
    requireS3(bridge.signIn(origin: origin, action: 6, text: nil), "cancel must reach the cloud runtime")
    _ = eventsUntilMarker()

    // Events that wait on the event queue when the bridge closes start no timer and no sheet.
    bridge.deliverEvent(Data(#"{"type":"syncPeers","count":1}"#.utf8))
    bridge.decodeQueue.sync {}
    events.sync {}
    requireS3(bridge.isTicking, "a connected workspace must start the tick timer")
    requireS3(bridge.startOAuth(origin: origin, provider: "Google"), "startOAuth must reach the cloud runtime")
    let open = sheets.next()
    _ = step()
    events.suspend()
    for json in [#"{"type":"syncPeers","count":2}"#, authorize, #"{"type":"appleAuthorize","state":"s"}"#] {
      bridge.deliverEvent(Data(json.utf8))
    }
    bridge.decodeQueue.sync {}
    let delivered = inbox.pending
    let opened = sheets.count
    bridge.close()
    bridge.close()
    events.resume()
    events.sync {}
    requireS3(!bridge.isTicking, "a closed bridge must stop the tick timer and never start it again")
    requireS3(inbox.pending == delivered, "a closed bridge must drop the queued events")
    requireS3(sheets.count == opened, "a closed bridge must open no sheet")
    requireS3(open.cancels == 1 && bridge.finishSignIn(open.token, cancelled: true) == nil, "close must end the open sheet")
    requireS3(!bridge.restore(), "a closed bridge must refuse commands")
    smokeLog("PASS [11/12]: CloudHostBridge kept the event order, cancelled only the active sign-in, opened no sheet for a stale authorize event or an ended Rust attempt, and dropped queued events after close")
  }
}

extension IosHostS3SmokeTest {
  /// Name of the shell accessibility node `id`, or nil when the shell does not publish it.
  static func shellNodeName(_ host: OpaquePointer, _ id: String) -> String? {
    guard let raw = affine_ios_host_shell_accessibility_json(host) else { return nil }
    defer { affine_ios_string_free(raw) }
    guard
      let data = String(cString: raw).data(using: .utf8),
      let tree = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
      let nodes = tree["nodes"] as? [String: [String: Any]]
    else { return nil }
    return nodes[id]?["name"] as? String
  }

  /// Taps the shell node `prefix` through the C ABI touch path. Sheets move on the platform
  /// clock, so the tap draws frames for 600 ms before the next step reads the shell.
  @MainActor
  static func shellTapAndSettle(_ host: OpaquePointer, _ id: UInt64, _ prefix: String) async throws {
    guard let point = shellNodeCenter(host, prefix) else {
      let ids = shellNodeIds(host).filter { $0.hasPrefix("mobile.sheet") || $0.hasPrefix("mobile.page.more") }
      requireS3(false, "shell node \(prefix) must be published with bounds, shown: \(ids)")
      return
    }
    let tapStartMs = id * 1000
    affine_ios_host_touch_event(host, id, 0, Float(point.x), Float(point.y), tapStartMs)
    affine_ios_host_touch_event(host, id, 2, Float(point.x), Float(point.y), tapStartMs + 16)
    for frame in 0..<12 {
      _ = affine_ios_host_render_frame(host, Double(id) + Double(frame) * 0.05)
      try await Task.sleep(nanoseconds: 50_000_000)
    }
  }

  /// IDs of the shell accessibility nodes with bounds.
  static func shellNodeIds(_ host: OpaquePointer) -> [String] {
    guard let raw = affine_ios_host_shell_accessibility_json(host) else { return [] }
    defer { affine_ios_string_free(raw) }
    guard
      let data = String(cString: raw).data(using: .utf8),
      let tree = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
      let nodes = tree["nodes"] as? [String: [String: Any]]
    else { return [] }
    return nodes.keys.sorted()
  }

  /// 12. The shell exports the open page as PNG through Metal readback: the Export sheet offers PNG,
  ///     and `affine_ios_host_take_export` returns a PNG file of the page with more than one color.
  @MainActor
  static func testShellExportsPageAsPngThroughMetalReadback() async throws {
    let created = "en-US".withCString { tag in
      affine_ios_host_create_shell(nil, 390, 844, 3, tag, 1_764_000_000_000, 480, false)
    }
    guard let host = created else {
      requireS3(false, "shell host create failed")
      return
    }
    defer { affine_ios_host_destroy(host) }
    let base = FileManager.default.temporaryDirectory.appendingPathComponent("shell-export-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: base) }
    let workspaceID = try prepareLocalWorkspace(base)
    let mounted = base.path.withCString { dir in
      "[\"\(workspaceID)\"]".withCString { ids in
        affine_ios_host_shell_mount_workspaces(host, dir, ids, 1_764_000_000_000)
      }
    }
    requireS3(mounted, "the export fixture must mount")
    _ = affine_ios_host_render_frame(host, 0.1)
    try await shellTapAndSettle(host, 1, "mobile.home.doc.")
    requireS3(affine_ios_host_shell_route(host) == 5, "Home row tap must open the Page route")
    try await shellTapAndSettle(host, 2, "mobile.page.more_btn")
    try await shellTapAndSettle(host, 3, "mobile.sheet.doc_action.export")
    try await shellTapAndSettle(host, 4, "mobile.sheet.export.png")

    var wire = affine_ios_host_take_export(host)
    var time = 5.0
    let deadline = ProcessInfo.processInfo.systemUptime + 30
    while wire.len == 0, ProcessInfo.processInfo.systemUptime < deadline {
      try await Task.sleep(nanoseconds: 20_000_000)
      _ = affine_ios_host_render_frame(host, time)
      time += 0.1
      wire = affine_ios_host_take_export(host)
    }
    let status = shellNodeName(host, "mobile.sheet.export.status") ?? "none"
    guard let bytes = wire.ptr, wire.len > 0 else {
      requireS3(false, "PNG export must reach the host, status '\(status)'")
      return
    }
    defer { affine_ios_bytes_free(wire) }
    guard let request = DocumentExportRequest(wire: Data(bytes: bytes, count: wire.len)) else {
      requireS3(false, "The export payload must carry a valid file name")
      return
    }
    requireS3(request.filename.hasSuffix(".png"), "The export must be a PNG file, got \(request.filename)")
    let signature: [UInt8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]
    requireS3(Array(request.content.prefix(8)) == signature, "The export must start with the PNG signature")
    guard
      let source = CGImageSourceCreateWithData(request.content as CFData, nil),
      let image = CGImageSourceCreateImageAtIndex(source, 0, nil)
    else {
      requireS3(false, "The PNG export must decode")
      return
    }
    let width = image.width
    let height = image.height
    requireS3(width >= 390 && height >= 100, "The PNG must cover the page, got \(width)x\(height)")
    var rgba = [UInt8](repeating: 0, count: width * height * 4)
    let drawn = rgba.withUnsafeMutableBytes { buffer -> Bool in
      guard let context = CGContext(
        data: buffer.baseAddress, width: width, height: height, bitsPerComponent: 8,
        bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(),
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
      ) else { return false }
      context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
      return true
    }
    requireS3(drawn, "The PNG export must draw into an RGBA buffer")
    var colors = Set<UInt32>()
    for y in stride(from: 0, to: height, by: max(1, height / 64)) {
      for x in stride(from: 0, to: width, by: max(1, width / 64)) {
        let i = (y * width + x) * 4
        colors.insert(UInt32(rgba[i]) << 16 | UInt32(rgba[i + 1]) << 8 | UInt32(rgba[i + 2]))
      }
    }
    requireS3(colors.count > 1, "The PNG export must show the page, not one flat color")
    affine_ios_host_finish_export(host, request.generation, ExportOutcome.completed.rawValue)
    smokeLog("PASS [12/12]: shell PNG export through Metal readback returned \(request.content.count) bytes, \(width)x\(height), \(colors.count) sampled colors")
  }
}
