import ImageIO
import PhotosUI
import UniformTypeIdentifiers
import UIKit

@MainActor
final class NativeMediaPicker: NSObject, PHPickerViewControllerDelegate,
  UIImagePickerControllerDelegate, UINavigationControllerDelegate, UIDocumentPickerDelegate {
  private weak var controller: UIViewController?
  private let deliver: (UInt32, String, String, Data) -> Void
  private var request: UInt32 = 0
  private weak var activePicker: UIViewController?
  nonisolated private static let limit = 32 * 1024 * 1024
  nonisolated private static let worker = DispatchQueue(label: "app.affine.media-picker", qos: .userInitiated)

  convenience init(controller: MetalHostViewController) {
    self.init(controller: controller) { [weak controller] request, name, mime, data in
      controller?.deliverPickedMedia(request, name: name, mime: mime, data: data)
    }
  }

  init(controller: UIViewController, deliver: @escaping (UInt32, String, String, Data) -> Void) {
    self.controller = controller
    self.deliver = deliver
  }

  func open(_ request: UInt32) {
    guard let controller else { return }
    guard controller.presentedViewController == nil, controller.view.window != nil else {
      deliver(request, "", "", Data())
      return
    }
    self.request = request
    activePicker = nil
    if request & 3 == 2 {
      let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
      picker.delegate = self
      present(picker, on: controller)
    } else if UIImagePickerController.isSourceTypeAvailable(.camera) {
      let chooser = UIAlertController(title: "Add image", message: nil, preferredStyle: .actionSheet)
      chooser.addAction(UIAlertAction(title: "Photo Library", style: .default) { [weak self] _ in
        self?.afterChooserDismissal(request) { $0.openLibrary(request) }
      })
      chooser.addAction(UIAlertAction(title: "Camera", style: .default) { [weak self] _ in
        self?.afterChooserDismissal(request) { $0.openCamera(request) }
      })
      chooser.addAction(UIAlertAction(title: "Cancel", style: .cancel) { [weak self] _ in
        self?.finish(request)
      })
      chooser.popoverPresentationController?.sourceView = controller.view
      chooser.popoverPresentationController?.sourceRect = controller.view.bounds
      controller.present(chooser, animated: true)
    } else {
      openLibrary(request)
    }
  }

  private func present(_ picker: UIViewController, on controller: UIViewController) {
    activePicker = picker
    controller.present(picker, animated: true)
  }

  private func afterChooserDismissal(_ request: UInt32, open: @escaping (NativeMediaPicker) -> Void) {
    guard self.request == request else { return }
    if let transition = controller?.presentedViewController?.transitionCoordinator,
      transition.isAnimated,
      transition.animate(alongsideTransition: nil, completion: { [weak self] _ in
        if let self, self.request == request { open(self) }
      })
    {
      return
    }
    open(self)
  }

  private func openLibrary(_ request: UInt32) {
    guard let controller, controller.presentedViewController == nil else {
      finish(request)
      return
    }
    var configuration = PHPickerConfiguration()
    configuration.filter = .images
    configuration.preferredAssetRepresentationMode = .compatible
    let picker = PHPickerViewController(configuration: configuration)
    picker.delegate = self
    present(picker, on: controller)
  }

  private func openCamera(_ request: UInt32) {
    guard let controller, controller.presentedViewController == nil,
      UIImagePickerController.isSourceTypeAvailable(.camera)
    else {
      finish(request)
      return
    }
    let picker = UIImagePickerController()
    picker.sourceType = .camera
    picker.delegate = self
    present(picker, on: controller)
  }

  private func takeResult(from picker: UIViewController) -> UInt32? {
    guard activePicker === picker else { return nil }
    activePicker = nil
    return request
  }

  private func finish(_ completed: UInt32, name: String = "", mime: String = "", data: Data = Data()) {
    guard completed != 0, request == completed else { return }
    request = 0
    activePicker = nil
    if data.isEmpty || data.count > Self.limit {
      deliver(completed, "", "", Data())
    } else {
      deliver(completed, name, mime, data)
    }
  }

  nonisolated private static func read(_ url: URL) -> Data? {
    guard let file = try? FileHandle(forReadingFrom: url) else { return nil }
    defer { try? file.close() }
    guard let bytes = try? file.read(upToCount: limit + 1), bytes.count <= limit else { return nil }
    return bytes
  }

  struct Photo: Sendable {
    let name: String
    let mime: String
    let data: Data
  }

  static func loadPhoto(
    from provider: NSItemProvider, completion: @escaping @Sendable (Photo?) -> Void
  ) {
    let direct: Set<UTType> = [.jpeg, .png, .webP, .gif, .bmp]
    let types = provider.registeredTypeIdentifiers.compactMap { UTType($0) }.filter { $0.conforms(to: .image) }
    let compatible = types.filter { direct.contains($0) }
    let fallback = types.first { !direct.contains($0) }
    let name = provider.suggestedName ?? "Photo"

    Task {
      for type in compatible + [fallback].compactMap({ $0 }) {
        let (provided, bytes): (Bool, Data?) = await withCheckedContinuation { continuation in
          provider.loadFileRepresentation(forTypeIdentifier: type.identifier) { url, _ in
            // The provider deletes the file when this callback returns.
            continuation.resume(returning: (url != nil, url.flatMap(read)))
          }
        }
        if !provided { continue }
        guard let bytes else {
          completion(nil)
          return
        }
        let mime = direct.contains(type) ? type.preferredMIMEType : nil
        worker.async {
          completion(photoWithUprightPixels(bytes, name: name, compatibleMIME: mime))
        }
        return
      }
      completion(nil)
    }
  }

  nonisolated private static func photoWithUprightPixels(
    _ data: Data, name: String, compatibleMIME: String?
  ) -> Photo? {
    let source = CGImageSourceCreateWithData(data as CFData, nil)
    let properties = source.flatMap {
      CGImageSourceCopyPropertiesAtIndex($0, 0, nil) as? [CFString: Any]
    }
    let orientation = properties?[kCGImagePropertyOrientation] as? Int ?? 1
    if let compatibleMIME {
      let animatedGIF = compatibleMIME == "image/gif" && (source.map(CGImageSourceGetCount) ?? 0) > 1
      if !(2...8).contains(orientation) || animatedGIF {
        return Photo(name: name, mime: compatibleMIME, data: data)
      }
    }

    guard let source,
      let width = properties?[kCGImagePropertyPixelWidth] as? Int,
      let height = properties?[kCGImagePropertyPixelHeight] as? Int,
      let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
        kCGImageSourceCreateThumbnailFromImageAlways: true,
        kCGImageSourceCreateThumbnailWithTransform: true,
        kCGImageSourceThumbnailMaxPixelSize: max(width, height),
      ] as CFDictionary)
    else { return nil }

    let jpeg = NSMutableData()
    guard let output = CGImageDestinationCreateWithData(jpeg, UTType.jpeg.identifier as CFString, 1, nil)
    else { return nil }
    CGImageDestinationAddImage(output, image, [
      kCGImageDestinationLossyCompressionQuality: 0.9,
    ] as CFDictionary)
    guard CGImageDestinationFinalize(output), jpeg.length <= limit else { return nil }
    let stem = (name as NSString).deletingPathExtension
    return Photo(name: stem + ".jpg", mime: "image/jpeg", data: jpeg as Data)
  }

  func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
    guard let request = takeResult(from: picker) else { return }
    picker.dismiss(animated: true)
    guard let provider = results.first?.itemProvider else {
      finish(request)
      return
    }
    Self.loadPhoto(from: provider) { [weak self] photo in
      DispatchQueue.main.async {
        if let photo {
          self?.finish(request, name: photo.name, mime: photo.mime, data: photo.data)
        } else {
          self?.finish(request)
        }
      }
    }
  }

  func imagePickerController(
    _ picker: UIImagePickerController,
    didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]
  ) {
    guard let request = takeResult(from: picker) else { return }
    picker.dismiss(animated: true)
    guard let image = info[.originalImage] as? UIImage else {
      finish(request)
      return
    }
    Self.worker.async { [weak self] in
      let bytes = image.jpegData(compressionQuality: 0.9) ?? Data()
      DispatchQueue.main.async {
        self?.finish(request, name: "Camera.jpg", mime: "image/jpeg", data: bytes)
      }
    }
  }

  func imagePickerControllerDidCancel(_ picker: UIImagePickerController) {
    guard let request = takeResult(from: picker) else { return }
    picker.dismiss(animated: true)
    finish(request)
  }

  func documentPicker(_ picker: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
    guard let request = takeResult(from: picker) else { return }
    guard let url = urls.first else {
      finish(request)
      return
    }
    let name = url.lastPathComponent
    let mime = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
    Self.worker.async { [weak self] in
      let scoped = url.startAccessingSecurityScopedResource()
      defer { if scoped { url.stopAccessingSecurityScopedResource() } }
      let data = Self.read(url) ?? Data()
      DispatchQueue.main.async { self?.finish(request, name: name, mime: mime, data: data) }
    }
  }

  func documentPickerWasCancelled(_ picker: UIDocumentPickerViewController) {
    guard let request = takeResult(from: picker) else { return }
    finish(request)
  }
}

@MainActor
final class ShellEdgeBack: NSObject, UIGestureRecognizerDelegate {
  private let canSwipe: () -> Bool
  private let commit: () -> Bool
  private weak var content: UIView?
  private lazy var pan = UIScreenEdgePanGestureRecognizer(target: self, action: #selector(move(_:)))

  convenience init(controller: MetalHostViewController) {
    self.init(canSwipe: { [weak controller] in
      guard let controller, controller.presentedViewController == nil,
        let handle = controller.hostPointer
      else { return false }
      return affine_ios_host_can_swipe_back(handle)
    }, commit: { [weak controller] in
      guard let controller, let handle = controller.hostPointer,
        affine_ios_host_handle_back(handle)
      else { return false }
      controller.renderFrameNow()
      controller.syncDocumentSelectionFromEditor()
      return true
    })
  }

  init(canSwipe: @escaping () -> Bool, commit: @escaping () -> Bool) {
    self.canSwipe = canSwipe
    self.commit = commit
  }

  func install(on view: UIView, content: UIView, languageTag: String) {
    self.content = content
    // The shell uses the preferred language even when UIKit has no localization for it.
    if view.semanticContentAttribute == .unspecified,
      Locale.Language(identifier: languageTag).characterDirection == .rightToLeft
    {
      view.semanticContentAttribute = .forceRightToLeft
    }
    view.clipsToBounds = true
    pan.delegate = self
    view.addGestureRecognizer(pan)
    syncDirection()
  }

  func syncDirection() {
    guard let view = pan.view else { return }
    let edge: UIRectEdge = view.effectiveUserInterfaceLayoutDirection == .rightToLeft ? .right : .left
    guard pan.edges != edge else { return }
    if pan.state == .began || pan.state == .changed {
      pan.isEnabled = false
      content?.transform = .identity
      pan.isEnabled = true
    }
    pan.edges = edge
  }

  func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
    canSwipe()
  }

  @objc private func move(_ pan: UIScreenEdgePanGestureRecognizer) {
    guard let view = pan.view else { return }
    updatePreview(state: pan.state, translation: pan.translation(in: view).x, velocity: pan.velocity(in: view).x)
  }

  func updatePreview(state: UIGestureRecognizer.State, translation: CGFloat, velocity: CGFloat) {
    guard let content, let view = pan.view else { return }
    let width = max(view.bounds.width, 1)
    let sign: CGFloat = pan.edges == .right ? -1 : 1
    let offset = min(width, max(0, translation * sign))
    if state == .began || state == .changed {
      content.transform = CGAffineTransform(translationX: offset * sign, y: 0)
      return
    }
    if state == .ended, offset >= width * 0.30 || (offset > 16 && velocity * sign > 650),
      canSwipe(), commit()
    {
      content.transform = .identity
      return
    }
    UIView.animate(withDuration: 0.2, delay: 0, options: [.beginFromCurrentState, .curveEaseOut]) {
      content.transform = .identity
    }
  }
}
