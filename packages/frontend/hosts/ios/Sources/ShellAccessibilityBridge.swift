import UIKit

enum AccessibilityRefreshNotification {
  case automatic
  case suppress
  case post(UIAccessibility.Notification)
}

@MainActor
final class ShellAccessibilityBridge: NSObject {
  private weak var controller: MetalHostViewController?
  private var elements: [String: ShellAccessibilityElement] = [:]
  private var elementOrder: [String] = []
  private var lastPublishCount: UInt64?
  private var lastViewport: CGRect = .null
  private var lastLayoutDirection: UIUserInterfaceLayoutDirection?
  private var scrollViewport: CGRect = .null
  private var lastLayoutChange: TimeInterval?
  private var pendingLayoutChange: (work: DispatchWorkItem, reason: LayoutChangeReason)?
  private var layoutChangeTicket: UInt64 = 0
  fileprivate weak var focusedElement: ShellAccessibilityElement? {
    didSet {
      if oldValue !== focusedElement, pendingLayoutChange?.reason == .focusMove {
        cancelPendingLayoutChange()
      }
    }
  }

  /// The shortest time between two automatic layout changes.
  static let layoutChangeInterval: TimeInterval = 0.1

  private enum LayoutChangeReason {
    /// Only the focused element moved.
    case focusMove
    case order
  }

  var voiceOverRunning = { UIAccessibility.isVoiceOverRunning }
  var switchControlRunning = { UIAccessibility.isSwitchControlRunning }
  var postNotification: (UIAccessibility.Notification, Any?) -> Void = {
    UIAccessibility.post(notification: $0, argument: $1)
  }
  var currentTime: () -> TimeInterval = { CACurrentMediaTime() }
  var scheduleLayoutChange: (TimeInterval, DispatchWorkItem) -> Void = {
    DispatchQueue.main.asyncAfter(deadline: .now() + $0, execute: $1)
  }

  private var accessibilityEnabled: Bool {
    voiceOverRunning() || switchControlRunning()
  }

  init(controller: MetalHostViewController) {
    self.controller = controller
    super.init()
    let center = NotificationCenter.default
    for name in [
      UIAccessibility.voiceOverStatusDidChangeNotification,
      UIAccessibility.switchControlStatusDidChangeNotification,
    ] {
      center.addObserver(
        self, selector: #selector(handleAccessibilityStatusChange(_:)), name: name, object: nil)
    }
  }

  deinit {
    pendingLayoutChange?.work.cancel()
  }

  @objc private func handleAccessibilityStatusChange(_ notification: Notification) {
    refresh()
  }

  func refresh(notification: AccessibilityRefreshNotification = .automatic) {
    guard let controller, let host = controller.hostPointer,
      controller.textHostView.window != nil, accessibilityEnabled
    else {
      clear()
      return
    }
    let view = controller.textHostView
    let viewport = view.bounds
    let direction = controller.view.effectiveUserInterfaceLayoutDirection
    defer {
      switch notification {
      case .automatic: break
      case .suppress: break
      case .post(.layoutChanged): postLayoutChange()
      case .post(let notification):
        cancelPendingLayoutChange()
        postNotification(notification, nil)
      }
    }
    let publishCount = affine_ios_host_shell_accessibility_publish_count(host)
    guard publishCount != 0,
      publishCount != lastPublishCount || viewport != lastViewport || direction != lastLayoutDirection
    else {
      return
    }
    guard let raw = affine_ios_host_shell_accessibility_json(host) else {
      clear()
      return
    }
    let json = Data(bytes: raw, count: strlen(raw))
    affine_ios_string_free(raw)
    guard let tree = try? JSONDecoder().decode(Tree.self, from: json) else {
      clear()
      return
    }
    lastPublishCount = publishCount
    lastViewport = viewport
    lastLayoutDirection = direction
    let regions = tree.nodes[tree.rootId]?.children.compactMap { tree.nodes[$0] } ?? []
    let region = regions.first { $0.role == "dialog" } ?? regions.first { $0.role == "main" }
    scrollViewport = region?.bounds.rect?.intersection(viewport) ?? .null

    let oldFocusFrame = focusedElement?.accessibilityFrameInContainerSpace
    var pending = [tree.rootId]
    var visited = Set<String>()
    var next: [String: ShellAccessibilityElement] = [:]
    while let id = pending.popLast() {
      guard visited.insert(id).inserted,
        let node = tree.nodes[id], node.id == id, !node.state.hidden
      else { continue }
      pending.append(contentsOf: node.children.reversed())
      guard let traits = node.traits, !node.name.isEmpty || node.value?.isEmpty == false,
        let originalFrame = node.bounds.rect,
        let visible = Self.visibleFrameAndTapPoint(original: originalFrame, viewport: viewport)
      else { continue }

      let element = elements[id] ?? ShellAccessibilityElement(
        id: id, bridge: self, container: view)
      element.accessibilityLabel = node.name
      element.accessibilityValue = node.readableValue
      element.accessibilityTraits = traits
      element.accessibilityFrameInContainerSpace = visible.frame
      element.canActivate = node.canActivate
      next[id] = element
    }
    let sorted = next.values.sorted { lhs, rhs in
      let a = lhs.accessibilityFrameInContainerSpace
      let b = rhs.accessibilityFrameInContainerSpace
      if a.minY != b.minY { return a.minY < b.minY }
      if a.minX != b.minX { return direction == .rightToLeft ? a.minX > b.minX : a.minX < b.minX }
      return lhs.id < rhs.id
    }
    let order = sorted.map(\.id)
    elements = next
    let orderChanged = order != elementOrder
    if orderChanged {
      elementOrder = order
      view.accessibilityElements = sorted
    }
    if let focusedElement, next[focusedElement.id] !== focusedElement {
      self.focusedElement = nil
    }
    guard case .automatic = notification else { return }
    if orderChanged {
      throttleLayoutChange(.order)
    } else if let focusedElement, let oldFocusFrame,
      Self.frameMoved(oldFocusFrame, focusedElement.accessibilityFrameInContainerSpace)
    {
      throttleLayoutChange(.focusMove)
    }
  }

  private func postLayoutChange() {
    cancelPendingLayoutChange()
    lastLayoutChange = currentTime()
    postNotification(.layoutChanged, nil)
  }

  /// Posts the first change at once and the changes of the next 100 ms as one trailing change.
  private func throttleLayoutChange(_ reason: LayoutChangeReason) {
    let elapsed = lastLayoutChange.map { currentTime() - $0 } ?? .infinity
    guard elapsed < Self.layoutChangeInterval else { return postLayoutChange() }
    if let pending = pendingLayoutChange {
      if reason == .order { pendingLayoutChange = (pending.work, .order) }
      return
    }
    layoutChangeTicket &+= 1
    let ticket = layoutChangeTicket
    let work = DispatchWorkItem { [weak self] in
      MainActor.assumeIsolated { self?.flushLayoutChange(ticket) }
    }
    pendingLayoutChange = (work, reason)
    scheduleLayoutChange(Self.layoutChangeInterval - elapsed, work)
  }

  private func flushLayoutChange(_ ticket: UInt64) {
    guard let pending = pendingLayoutChange, ticket == layoutChangeTicket else { return }
    pendingLayoutChange = nil
    guard accessibilityEnabled else { return }
    if pending.reason == .focusMove {
      guard let focusedElement, elements[focusedElement.id] === focusedElement else { return }
    }
    postLayoutChange()
  }

  private func cancelPendingLayoutChange() {
    pendingLayoutChange?.work.cancel()
    pendingLayoutChange = nil
  }

  func clear() {
    cancelPendingLayoutChange()
    lastLayoutChange = nil
    if !elementOrder.isEmpty {
      controller?.textHostView.accessibilityElements = nil
    }
    elements.removeAll()
    elementOrder.removeAll()
    lastPublishCount = nil
    lastViewport = .null
    lastLayoutDirection = nil
    scrollViewport = .null
    focusedElement = nil
  }

  func scroll(_ direction: UIAccessibilityScrollDirection) -> Bool {
    guard let controller, let host = controller.hostPointer,
      controller.textHostView.window != nil, controller.presentedViewController == nil,
      accessibilityEnabled, !scrollViewport.isNull, !scrollViewport.isEmpty
    else { return false }
    let delta: CGFloat
    switch direction {
    case .up: delta = scrollViewport.height * 0.8
    case .down: delta = -scrollViewport.height * 0.8
    default: return false
    }
    let previous = elements.mapValues(\.accessibilityFrameInContainerSpace)
    var page = AffineIosPageScroll()
    let result = affine_ios_host_shell_accessibility_scroll(
      host, Float(scrollViewport.midX), Float(scrollViewport.midY), Float(delta), &page)
    guard result > 0 else { return false }
    controller.renderFrameNow(accessibilityNotification: .suppress)
    if result == 2 {
      cancelPendingLayoutChange()
      postNotification(.pageScrolled, Self.pageScrollAnnouncement(page))
      return true
    }
    // Each element has a name or a value.
    guard let changed = elementOrder.lazy.compactMap({ self.elements[$0] }).first(where: {
      previous[$0.id] != $0.accessibilityFrameInContainerSpace
    }) else { return false }
    cancelPendingLayoutChange()
    postNotification(
      .pageScrolled, changed.accessibilityLabel.flatMap { $0.isEmpty ? nil : $0 } ?? changed.accessibilityValue)
    return true
  }

  /// The Page position as a percent of the scroll range in the number format of `locale`.
  static func pageScrollAnnouncement(_ page: AffineIosPageScroll, locale: Locale = .autoupdatingCurrent) -> String {
    let range = Double(page.max_offset_y)
    let offset = Double(page.offset_y)
    // One unit of the last digit spans at most 50 pt of the range, with at most three digits.
    let digits = range > 0 ? ((0...3).first { pow(10, -Double($0)) * range / 100 <= 50 } ?? 3) : 0
    let unit = pow(10, -Double(digits))
    let shown: Double
    if offset <= 0 || range <= 0 {
      shown = 0
    } else if offset >= range {
      shown = 100
    } else {
      let percent = offset / range * 100
      let units = (percent / unit * 1e6).rounded() / 1e6
      // A position between the ends rounds toward 50% and never reads as an end.
      let rounded = (percent > 50 ? units.rounded(.down) : units.rounded(.up)) * unit
      shown = min(max(rounded, unit), 100 - unit)
    }
    let formatter = NumberFormatter()
    formatter.numberStyle = .percent
    formatter.locale = locale
    formatter.maximumFractionDigits = digits
    return formatter.string(from: NSNumber(value: shown / 100)) ?? ""
  }

  func escape() -> Bool {
    guard let controller, let host = controller.hostPointer,
      controller.textHostView.window != nil, controller.presentedViewController == nil,
      accessibilityEnabled
    else { return false }
    let route = affine_ios_host_shell_route(host)
    guard route != 0, affine_ios_host_handle_back(host) else { return false }
    let notification: UIAccessibility.Notification =
      affine_ios_host_shell_route(host) == route ? .layoutChanged : .screenChanged
    controller.renderFrameNow(accessibilityNotification: .post(notification))
    controller.syncDocumentSelectionFromEditor()
    return true
  }

  private static func frameMoved(_ a: CGRect, _ b: CGRect) -> Bool {
    max(abs(a.minX - b.minX), abs(a.maxX - b.maxX), abs(a.minY - b.minY), abs(a.maxY - b.maxY)) >= 1
  }

  fileprivate func perform(_ element: ShellAccessibilityElement, focus: Bool) -> Bool {
    guard let controller, let host = controller.hostPointer,
      controller.textHostView.window != nil, accessibilityEnabled,
      elements[element.id] === element, focus || element.canActivate
    else { return false }
    if focus { focusedElement = element }
    let result = element.id.withCString {
      affine_ios_host_shell_perform_accessibility_action(host, $0, focus)
    }
    switch result {
    case 1:
      if !focus { controller.textHostView.handleForwardedTouchCompletion() }
      controller.wakeDisplayLink()
      return true
    case -1 where !focus:
      let view = controller.textHostView
      guard let visible = Self.visibleFrameAndTapPoint(
        original: element.accessibilityFrameInContainerSpace, viewport: view.bounds)
      else { return false }
      return view.dispatchAccessibilityTap(at: visible.tapPoint)
    default:
      return false
    }
  }

  static func visibleFrameAndTapPoint(original: CGRect, viewport: CGRect)
    -> (frame: CGRect, tapPoint: CGPoint)?
  {
    let frame = original.intersection(viewport)
    guard !frame.isNull, !frame.isEmpty else { return nil }
    return (frame, CGPoint(x: frame.midX, y: frame.midY))
  }

  private struct Tree: Decodable {
    let rootId: String
    let nodes: [String: Node]
  }

  private struct Node: Decodable {
    let id: String
    let role: String
    let name: String
    let value: String?
    let state: State
    let bounds: Bounds
    let children: [String]

    var traits: UIAccessibilityTraits? {
      var traits: UIAccessibilityTraits
      switch role {
      case "button", "tab", "listItem": traits = .button
      case "link": traits = .link
      case "heading": traits = .header
      case "image": traits = .image
      case "textField": traits = id == "mobile.search.input" ? .searchField : .none
      case "alert", "status": traits = .staticText
      case "region", "document":
        guard children.isEmpty else { return nil }
        traits = .staticText
      default: return nil
      }
      if state.checked != nil, traits.contains(.button), #available(iOS 17.0, *) {
        traits.insert(.toggleButton)
      }
      if state.selected { traits.insert(.selected) }
      if state.disabled { traits.insert(.notEnabled) }
      return traits
    }

    var canActivate: Bool {
      !state.disabled && ["button", "tab", "listItem", "link", "textField"].contains(role)
    }

    var readableValue: String? {
      if let value { return value }
      if let checked = state.checked {
        return checked ? NSLocalizedString("On", comment: "Accessibility toggle state")
          : NSLocalizedString("Off", comment: "Accessibility toggle state")
      }
      if let expanded = state.expanded {
        return expanded ? NSLocalizedString("Expanded", comment: "Accessibility disclosure state")
          : NSLocalizedString("Collapsed", comment: "Accessibility disclosure state")
      }
      return nil
    }
  }

  private struct State: Decodable {
    let disabled: Bool
    let selected: Bool
    let checked: Bool?
    let expanded: Bool?
    let hidden: Bool
  }

  private struct Bounds: Decodable {
    let x: CGFloat
    let y: CGFloat
    let width: CGFloat
    let height: CGFloat

    var rect: CGRect? {
      guard x.isFinite, y.isFinite, width.isFinite, height.isFinite,
        width > 0, height > 0
      else { return nil }
      return CGRect(x: x, y: y, width: width, height: height)
    }
  }
}

@MainActor
private final class ShellAccessibilityElement: UIAccessibilityElement {
  let id: String
  weak var bridge: ShellAccessibilityBridge?
  var canActivate = false

  init(id: String, bridge: ShellAccessibilityBridge, container: UIView) {
    self.id = id
    self.bridge = bridge
    super.init(accessibilityContainer: container)
    isAccessibilityElement = true
    accessibilityIdentifier = id
  }

  override func accessibilityElementDidBecomeFocused() {
    _ = bridge?.perform(self, focus: true)
  }

  override func accessibilityElementDidLoseFocus() {
    if bridge?.focusedElement === self {
      bridge?.focusedElement = nil
    }
  }

  override func accessibilityActivate() -> Bool {
    bridge?.perform(self, focus: false) ?? false
  }
}
