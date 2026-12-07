import PhotosUI
import UniformTypeIdentifiers
import UIKit

@MainActor
final class NativeMediaPicker: NSObject, PHPickerViewControllerDelegate,
  UIImagePickerControllerDelegate, UINavigationControllerDelegate, UIDocumentPickerDelegate {
  private weak var controller: MetalHostViewController?
  private var request: UInt32 = 0
  nonisolated private static let limit = 32 * 1024 * 1024

  init(controller: MetalHostViewController) {
    self.controller = controller
  }

  func open(_ request: UInt32) {
    guard let controller else { return }
    guard self.request == 0, controller.presentedViewController == nil,
      controller.view.window != nil
    else {
      controller.deliverPickedMedia(request)
      return
    }
    self.request = request
    if request & 3 == 2 {
      let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
      picker.delegate = self
      controller.present(picker, animated: true)
    } else if UIImagePickerController.isSourceTypeAvailable(.camera) {
      let chooser = UIAlertController(title: "Add image", message: nil, preferredStyle: .actionSheet)
      chooser.addAction(UIAlertAction(title: "Photo Library", style: .default) { [weak self] _ in
        self?.afterChooserDismissal { $0.openLibrary() }
      })
      chooser.addAction(UIAlertAction(title: "Camera", style: .default) { [weak self] _ in
        self?.afterChooserDismissal { $0.openCamera() }
      })
      chooser.addAction(UIAlertAction(title: "Cancel", style: .cancel) { [weak self] _ in
        self?.finish()
      })
      chooser.popoverPresentationController?.sourceView = controller.view
      chooser.popoverPresentationController?.sourceRect = controller.view.bounds
      controller.present(chooser, animated: true)
    } else {
      openLibrary()
    }
  }

  private func afterChooserDismissal(_ open: @escaping (NativeMediaPicker) -> Void) {
    if let transition = controller?.presentedViewController?.transitionCoordinator,
      transition.isAnimated,
      transition.animate(alongsideTransition: nil, completion: { [weak self] _ in
        if let self { open(self) }
      })
    {
      return
    }
    open(self)
  }

  private func openLibrary() {
    guard let controller, controller.presentedViewController == nil else {
      finish()
      return
    }
    var configuration = PHPickerConfiguration()
    configuration.filter = .images
    configuration.preferredAssetRepresentationMode = .compatible
    let picker = PHPickerViewController(configuration: configuration)
    picker.delegate = self
    controller.present(picker, animated: true)
  }

  private func openCamera() {
    guard let controller, controller.presentedViewController == nil,
      UIImagePickerController.isSourceTypeAvailable(.camera)
    else {
      finish()
      return
    }
    let picker = UIImagePickerController()
    picker.sourceType = .camera
    picker.delegate = self
    controller.present(picker, animated: true)
  }

  private func finish(name: String = "", mime: String = "", data: Data = Data()) {
    let completed = request
    request = 0
    if completed != 0 { controller?.deliverPickedMedia(completed, name: name, mime: mime, data: data) }
  }

  nonisolated private static func read(_ url: URL) -> Data? {
    guard let file = try? FileHandle(forReadingFrom: url) else { return nil }
    defer { try? file.close() }
    guard let bytes = try? file.read(upToCount: limit + 1), bytes.count <= limit else { return nil }
    return bytes
  }

  func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
    picker.dismiss(animated: true)
    guard let provider = results.first?.itemProvider,
      let type = provider.registeredTypeIdentifiers.first(where: { UTType($0)?.conforms(to: .image) == true })
    else {
      finish()
      return
    }
    let name = provider.suggestedName ?? "Photo"
    provider.loadFileRepresentation(forTypeIdentifier: type) { [weak self] url, _ in
      let bytes = url.flatMap(Self.read) ?? Data()
      let mime = UTType(type)?.preferredMIMEType ?? "application/octet-stream"
      DispatchQueue.main.async { self?.finish(name: name, mime: mime, data: bytes) }
    }
  }

  func imagePickerController(
    _ picker: UIImagePickerController,
    didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]
  ) {
    picker.dismiss(animated: true)
    let bytes = (info[.originalImage] as? UIImage)?.jpegData(compressionQuality: 0.9) ?? Data()
    finish(name: "Camera.jpg", mime: "image/jpeg", data: bytes.count <= Self.limit ? bytes : Data())
  }

  func imagePickerControllerDidCancel(_ picker: UIImagePickerController) {
    picker.dismiss(animated: true)
    finish()
  }

  func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
    guard let url = urls.first else {
      finish()
      return
    }
    let name = url.lastPathComponent
    let mime = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
    DispatchQueue.global(qos: .userInitiated).async { [weak self] in
      let scoped = url.startAccessingSecurityScopedResource()
      defer { if scoped { url.stopAccessingSecurityScopedResource() } }
      let data = Self.read(url) ?? Data()
      DispatchQueue.main.async { self?.finish(name: name, mime: mime, data: data) }
    }
  }

  func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
    finish()
  }
}

@MainActor
final class ShellEdgeBack: NSObject, UIGestureRecognizerDelegate {
  private weak var controller: MetalHostViewController?
  private weak var content: UIView?

  init(controller: MetalHostViewController) {
    self.controller = controller
  }

  func install(on view: UIView, content: UIView) {
    self.content = content
    view.clipsToBounds = true
    let pan = UIScreenEdgePanGestureRecognizer(target: self, action: #selector(move(_:)))
    pan.edges = .left
    pan.delegate = self
    view.addGestureRecognizer(pan)
  }

  func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
    guard let controller, controller.presentedViewController == nil,
      let handle = controller.hostPointer
    else { return false }
    return affine_ios_host_can_swipe_back(handle)
  }

  @objc private func move(_ pan: UIScreenEdgePanGestureRecognizer) {
    guard let content, let view = pan.view else { return }
    let width = max(view.bounds.width, 1)
    let offset = min(width, max(0, pan.translation(in: view).x))
    if pan.state == .began || pan.state == .changed {
      content.transform = CGAffineTransform(translationX: offset, y: 0)
      return
    }
    if pan.state == .ended, offset > width * 0.30 || (offset > 16 && pan.velocity(in: view).x > 650),
      let controller, let handle = controller.hostPointer, affine_ios_host_can_swipe_back(handle),
      affine_ios_host_handle_back(handle)
    {
      content.transform = .identity
      controller.renderFrameNow()
      controller.syncDocumentSelectionFromEditor()
    } else {
      UIView.animate(withDuration: 0.2, delay: 0, options: [.beginFromCurrentState, .curveEaseOut]) {
        content.transform = .identity
      }
    }
  }
}
