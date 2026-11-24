import ImageIO
import UniformTypeIdentifiers
import UIKit

@main
struct NativeMediaAndEdgeBackCheck {
  @MainActor
  static func main() async throws {
    try testShellEdgeBack()
    try testHostDirection()
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: root) }

    let heic = try makeImage(type: .heic, orientation: .right)
    try await testPhotoFormats(in: root)
    try await testDocumentRequests(heic: heic, in: root)
  }

  @MainActor
  private static func testShellEdgeBack() throws {
    let view = UIView(frame: CGRect(x: 0, y: 0, width: 400, height: 700))
    let content = UIView(frame: view.bounds)
    view.addSubview(content)
    var ownsBack = true
    var commits = 0
    let edge = ShellEdgeBack(canSwipe: { ownsBack }, commit: {
      commits += 1
      return true
    })
    view.semanticContentAttribute = .forceLeftToRight
    edge.install(on: view, content: content, languageTag: "en")
    let pan = try require(view.gestureRecognizers?.first as? UIScreenEdgePanGestureRecognizer)

    for (attribute, expectedEdge, direction) in [
      (UISemanticContentAttribute.forceLeftToRight, UIRectEdge.left, CGFloat(1)),
      (.forceRightToLeft, .right, -1),
      (.forceLeftToRight, .left, 1),
    ] {
      view.semanticContentAttribute = attribute
      edge.syncDirection()
      precondition(view.gestureRecognizers?.count == 1 && view.gestureRecognizers?.first === pan)
      precondition(pan.edges == expectedEdge)
      precondition(edge.gestureRecognizerShouldBegin(pan))
      let before = commits
      edge.updatePreview(state: .changed, translation: -130 * direction, velocity: -800 * direction)
      precondition(content.transform.isIdentity)
      edge.updatePreview(state: .ended, translation: -130 * direction, velocity: -800 * direction)
      edge.updatePreview(state: .ended, translation: 119 * direction, velocity: 0)
      edge.updatePreview(state: .ended, translation: 17 * direction, velocity: -800 * direction)
      precondition(commits == before)
      edge.updatePreview(state: .changed, translation: 80 * direction, velocity: 0)
      precondition(content.transform.tx == 80 * direction)
      edge.updatePreview(state: .cancelled, translation: 130 * direction, velocity: 800 * direction)
      precondition(content.transform.isIdentity && commits == before)
      edge.updatePreview(state: .ended, translation: 120 * direction, velocity: 0)
      edge.updatePreview(state: .ended, translation: 17 * direction, velocity: 651 * direction)
      precondition(content.transform.isIdentity && commits == before + 2)
    }
    ownsBack = false
    precondition(!edge.gestureRecognizerShouldBegin(pan))
    edge.updatePreview(state: .ended, translation: 130, velocity: 800)
    precondition(content.transform.isIdentity && commits == 6)
    print("PASS: LTR and RTL edges, runtime changes, reverse drag, slow and fast swipes, cancel, editor priority")
  }

  @MainActor
  private static func testHostDirection() throws {
    let host = MetalHostViewController(root: .shell)
    host.loadViewIfNeeded()
    let pan = try require(host.view.gestureRecognizers?.compactMap { $0 as? UIScreenEdgePanGestureRecognizer }.first)
    let language = Locale.preferredLanguages.first ?? "en"
    let direction = Locale.Language(identifier: language).characterDirection
    precondition(pan.edges == (direction == .rightToLeft ? .right : .left))
    for (attribute, edge) in [
      (UISemanticContentAttribute.forceLeftToRight, UIRectEdge.left),
      (.forceRightToLeft, .right),
    ] {
      host.view.semanticContentAttribute = attribute
      host.view.setNeedsLayout()
      host.view.layoutIfNeeded()
      precondition(pan.edges == edge)
    }
    print("PASS: real shell layout updates the installed gesture (preferred language: \(language))")
  }

  @MainActor
  private static func testPhotoFormats(in root: URL) async throws {
    let heicURL = root.appendingPathComponent("photo.heic")
    let jpegURL = root.appendingPathComponent("photo.jpg")
    let cases: [(CGImagePropertyOrientation, [Int])] = [
      (.up, [0, 1, 2, 3]),
      (.upMirrored, [1, 0, 3, 2]),
      (.down, [3, 2, 1, 0]),
      (.downMirrored, [2, 3, 0, 1]),
      (.leftMirrored, [0, 2, 1, 3]),
      (.right, [2, 0, 3, 1]),
      (.rightMirrored, [3, 1, 2, 0]),
      (.left, [1, 3, 0, 2]),
    ]
    for (orientation, quadrants) in cases {
      let heic = try makeImage(type: .heic, orientation: orientation)
      let jpeg = try makeImage(type: .jpeg, orientation: orientation)
      try heic.write(to: heicURL)
      try jpeg.write(to: jpegURL)
      let onlyHEIC = NSItemProvider()
      onlyHEIC.suggestedName = "photo.heic"
      register(.heic, url: heicURL, on: onlyHEIC)
      let converted = try require(await photo(from: onlyHEIC, expectBackground: true))
      precondition(converted.name == "photo.jpg")

      let both = NSItemProvider()
      register(.heic, url: heicURL, on: both)
      register(.jpeg, url: jpegURL, on: both)
      precondition(both.registeredTypeIdentifiers == [UTType.heic.identifier, UTType.jpeg.identifier])
      let preferred = try require(await photo(from: both))
      if orientation == .up {
        precondition(preferred.data == jpeg, "The picker must preserve upright JPEG bytes.")
      }
      try checkUprightJPEG(converted, orientation: orientation, quadrants: quadrants, path: "HEIC")
      try checkUprightJPEG(preferred, orientation: orientation, quadrants: quadrants, path: "HEIC + JPEG")
    }
    print("PASS: all 8 EXIF orientations from HEIC and HEIC + JPEG, and unchanged upright JPEG bytes")

    let unavailableJPEG = NSItemProvider()
    register(.heic, url: heicURL, on: unavailableJPEG)
    register(.jpeg, url: root.appendingPathComponent("unavailable.jpg"), on: unavailableJPEG)
    let fallback = try require(await photo(from: unavailableJPEG, expectBackground: true))
    try checkUprightJPEG(fallback, orientation: .left, quadrants: [1, 3, 0, 2], path: "fallback")

    let bmp = try makeImage(type: .bmp, orientation: nil)
    let bmpURL = root.appendingPathComponent("blocks.bmp")
    try bmp.write(to: bmpURL)
    let bmpProvider = NSItemProvider()
    bmpProvider.suggestedName = "blocks.bmp"
    register(.bmp, url: bmpURL, on: bmpProvider)
    let directBMP = try require(await photo(from: bmpProvider))
    precondition(directBMP.name == "blocks.bmp" && directBMP.mime == "image/bmp" && directBMP.data == bmp)
    print("PASS: unavailable JPEG falls back to HEIC, and upright BMP bytes and image/bmp MIME stay intact")
  }

  private static func checkUprightJPEG(
    _ photo: NativeMediaPicker.Photo, orientation: CGImagePropertyOrientation, quadrants: [Int], path: String
  ) throws {
    precondition(photo.mime == "image/jpeg")
    let source = try require(CGImageSourceCreateWithData(photo.data as CFData, nil))
    precondition(CGImageSourceGetType(source) as String? == UTType.jpeg.identifier)
    let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
    let outputOrientation = properties?[kCGImagePropertyOrientation] as? Int ?? 1
    let fixture = "\(path), EXIF \(orientation.rawValue)"
    precondition(outputOrientation == 1, "\(fixture) still has EXIF orientation \(outputOrientation).")
    let image = try require(CGImageSourceCreateImageAtIndex(source, 0, nil))
    let (width, height) = orientation.rawValue >= 5 ? (64, 96) : (96, 64)
    precondition(image.width == width && image.height == height, "\(fixture) has incorrect dimensions.")
    let context = try require(CGContext(
      data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width,
      space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue
    ))
    context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
    let pixels = try require(context.data).assumingMemoryBound(to: UInt8.self)
    let left = width / 4
    let right = 3 * width / 4
    let top = height / 4 * width
    let bottom = 3 * height / 4 * width
    let samples = [pixels[top + left], pixels[top + right], pixels[bottom + left], pixels[bottom + right]]
    let expected = quadrants.map { luma[$0] }
    precondition(zip(samples, expected).allSatisfy { abs(Int($0.0) - $0.1) < 12 },
      "\(fixture) has quadrant luma \(samples), expected \(expected).")
  }

  @MainActor
  private static func photo(from provider: NSItemProvider, expectBackground: Bool = false) async -> NativeMediaPicker.Photo? {
    await withCheckedContinuation { continuation in
      NativeMediaPicker.loadPhoto(from: provider) {
        if expectBackground { precondition(!Thread.isMainThread) }
        continuation.resume(returning: $0)
      }
    }
  }

  private static func register(_ type: UTType, url: URL, on provider: NSItemProvider) {
    provider.registerFileRepresentation(forTypeIdentifier: type.identifier, fileOptions: [], visibility: .all) {
      $0(url, false, nil)
      return nil
    }
  }

  @MainActor
  private static func testDocumentRequests(heic: Data, in root: URL) async throws {
    let controller = PickerPresenter()
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 400, height: 700))
    window.rootViewController = controller
    window.addSubview(controller.view)

    let url = root.appendingPathComponent("attachment.heic")
    try heic.write(to: url)
    var delivered = [(UInt32, String, String, Data)]()
    let first: UInt32 = 6
    let cancelled: UInt32 = 10
    let current: UInt32 = 14
    let oversized: UInt32 = 18
    var resume: CheckedContinuation<Void, Never>?
    let picker = NativeMediaPicker(controller: controller) { request, name, mime, data in
      delivered.append((request, name, mime, data))
      if request == current || request == oversized {
        resume?.resume()
        resume = nil
      }
    }

    picker.open(first)
    let old = try require(controller.takeDocumentPicker())
    picker.documentPicker(old, didPickDocumentsAt: [url])
    picker.open(cancelled)
    let second = try require(controller.takeDocumentPicker())
    picker.documentPickerWasCancelled(second)
    picker.documentPickerWasCancelled(second)
    picker.open(current)
    let live = try require(controller.takeDocumentPicker())
    // The file queue sends the stale result before the current result.
    await withCheckedContinuation { continuation in
      resume = continuation
      picker.documentPicker(live, didPickDocumentsAt: [url])
    }
    precondition(delivered.map { $0.0 } == [cancelled, current])
    precondition(delivered[0].3.isEmpty)
    precondition(delivered[1].1 == "attachment.heic" && delivered[1].2 == "image/heic" && delivered[1].3 == heic)

    let large = root.appendingPathComponent("large.heic")
    try Data().write(to: large)
    let file = try FileHandle(forWritingTo: large)
    try file.truncate(atOffset: 32 * 1024 * 1024 + 1)
    try file.close()
    picker.open(oversized)
    let rejected = try require(controller.takeDocumentPicker())
    await withCheckedContinuation { continuation in
      resume = continuation
      picker.documentPicker(rejected, didPickDocumentsAt: [large])
    }
    precondition(delivered.map { $0.0 } == [cancelled, current, oversized])
    precondition(delivered[2].1.isEmpty && delivered[2].2.isEmpty && delivered[2].3.isEmpty)
    print("PASS: HEIC document bytes, stale result, duplicate cancel, and size limit")
  }

  private static let luma = [20, 90, 165, 235]

  private static func makeImage(type: UTType, orientation: CGImagePropertyOrientation?) throws -> Data {
    let context = try require(CGContext(
      data: nil, width: 96, height: 64, bitsPerComponent: 8, bytesPerRow: 0,
      space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
    ))
    for (index, gray) in luma.enumerated() {
      context.setFillColor(gray: CGFloat(gray) / 255, alpha: 1)
      context.fill(CGRect(x: index % 2 * 48, y: index < 2 ? 32 : 0, width: 48, height: 32))
    }
    let data = NSMutableData()
    let dest = try require(CGImageDestinationCreateWithData(data, type.identifier as CFString, 1, nil))
    let properties = orientation.map { [kCGImagePropertyOrientation: $0.rawValue] as CFDictionary }
    CGImageDestinationAddImage(dest, try require(context.makeImage()), properties)
    precondition(CGImageDestinationFinalize(dest))
    return data as Data
  }

  private static func require<T>(_ value: T?, line: UInt = #line) throws -> T {
    guard let value else {
      throw NSError(domain: "NativeMediaAndEdgeBackCheck", code: Int(line))
    }
    return value
  }
}

@MainActor
private final class PickerPresenter: UIViewController {
  private var shown: UIViewController?

  override var presentedViewController: UIViewController? { shown }

  override func present(_ controller: UIViewController, animated: Bool, completion: (() -> Void)? = nil) {
    shown = controller
    completion?()
  }

  func takeDocumentPicker() -> UIDocumentPickerViewController? {
    defer { shown = nil }
    return shown as? UIDocumentPickerViewController
  }
}
