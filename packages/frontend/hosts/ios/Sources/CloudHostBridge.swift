import AuthenticationServices
import Foundation
import Security
import UIKit

/// Keychain items of the cloud runtime. Each call returns the raw `OSStatus`; Rust maps
/// `errSecInteractionNotAllowed` (a locked device) to a temporary failure and only
/// `errSecItemNotFound` to a missing item.
protocol CloudKeychainStore: AnyObject, Sendable {
  func read(service: String, account: String) -> (OSStatus, Data)
  func write(_ data: Data, service: String, account: String) -> OSStatus
  func delete(service: String, account: String) -> OSStatus
  /// The account names of `service`, one name on each line.
  func list(service: String) -> (OSStatus, Data)
}

final class SystemKeychainStore: CloudKeychainStore, @unchecked Sendable {
  private func query(service: String, account: String?) -> [String: Any] {
    var query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service,
    ]
    if let account {
      query[kSecAttrAccount as String] = account
    }
    return query
  }

  func read(service: String, account: String) -> (OSStatus, Data) {
    var request = query(service: service, account: account)
    request[kSecReturnData as String] = true
    request[kSecMatchLimit as String] = kSecMatchLimitOne
    var item: CFTypeRef?
    let status = SecItemCopyMatching(request as CFDictionary, &item)
    return (status, (item as? Data) ?? Data())
  }

  func write(_ data: Data, service: String, account: String) -> OSStatus {
    let match = query(service: service, account: account)
    let status = SecItemUpdate(
      match as CFDictionary,
      [kSecValueData as String: data] as CFDictionary
    )
    guard status == errSecItemNotFound else {
      return status
    }
    var add = match
    add[kSecValueData as String] = data
    add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
    return SecItemAdd(add as CFDictionary, nil)
  }

  func delete(service: String, account: String) -> OSStatus {
    let status = SecItemDelete(query(service: service, account: account) as CFDictionary)
    return status == errSecItemNotFound ? errSecSuccess : status
  }

  func list(service: String) -> (OSStatus, Data) {
    var request = query(service: service, account: nil)
    request[kSecReturnAttributes as String] = true
    request[kSecMatchLimit as String] = kSecMatchLimitAll
    var items: CFTypeRef?
    let status = SecItemCopyMatching(request as CFDictionary, &items)
    let accounts = (items as? [[String: Any]] ?? []).compactMap { $0[kSecAttrAccount as String] as? String }
    return (status, Data(accounts.map { "\($0)\n" }.joined().utf8))
  }
}

/// Runs the host calls of the Rust cloud runtime (`src/cloud/`): Keychain items, `URLSession`
/// requests with binary bodies, and `URLSessionWebSocketTask` sockets. It also opens the
/// system sign-in sheets that the runtime asks for (`ASWebAuthenticationSession` and Sign in
/// with Apple) and passes `affine://authentication` callbacks back without logging them.
final class CloudHostBridge: NSObject, @unchecked Sendable {
  private let lock = NSLock()
  private var runtime: OpaquePointer?
  private var sockets: [UInt64: URLSessionWebSocketTask] = [:]
  private let keychain: CloudKeychainStore
  private let eventQueue: DispatchQueue
  private var urlSession: URLSession!
  private var authSession: ASWebAuthenticationSession?
  private var appleState: String?
  /// Ticks the connected workspaces once a second while at least one is connected.
  private var tickTimer: DispatchSourceTimer?
  weak var presentationWindow: UIWindow?
  /// Shell events (`account`, `signInStep`, `error`, ...) as decoded JSON objects.
  var onEvent: ((String, [String: Any]) -> Void)?

  init?(
    installationId: String,
    deviceName: String?,
    keychain: CloudKeychainStore = SystemKeychainStore(),
    eventQueue: DispatchQueue = .main
  ) {
    let created = installationId.withCString { id in
      Self.withOptionalCString(deviceName) { affine_ios_cloud_create(id, $0) }
    }
    guard let created else {
      return nil
    }
    self.keychain = keychain
    self.eventQueue = eventQueue
    runtime = created
    super.init()
    let configuration = URLSessionConfiguration.ephemeral
    configuration.httpShouldSetCookies = false
    configuration.httpCookieAcceptPolicy = .never
    configuration.httpCookieStorage = nil
    configuration.urlCache = nil
    configuration.requestCachePolicy = .reloadIgnoringLocalCacheData
    urlSession = URLSession(configuration: configuration, delegate: self, delegateQueue: nil)
    let thread = Thread { [self] in runLoop(created) }
    thread.name = "affine-cloud-host"
    thread.qualityOfService = .utility
    thread.start()
  }

  static var nowMs: Int64 {
    Int64((Date().timeIntervalSince1970 * 1000).rounded())
  }

  private static func withOptionalCString<R>(
    _ text: String?,
    _ body: (UnsafePointer<CChar>?) -> R
  ) -> R {
    guard let text else {
      return body(nil)
    }
    return text.withCString { body($0) }
  }

  /// Run `body` with the live runtime handle. The host thread frees the handle under the same
  /// lock, so `body` never sees a freed handle.
  @discardableResult
  private func withRuntime(_ body: (OpaquePointer) -> Bool) -> Bool {
    lock.lock()
    defer { lock.unlock() }
    guard let runtime else {
      return false
    }
    return body(runtime)
  }

  // MARK: Commands

  @discardableResult
  func restore() -> Bool {
    withRuntime { affine_ios_cloud_restore($0, Self.nowMs) }
  }

  @discardableResult
  func startOAuth(origin: String, provider: String) -> Bool {
    withRuntime { runtime in
      origin.withCString { o in
        provider.withCString { affine_ios_cloud_start_oauth(runtime, o, $0, Self.nowMs) }
      }
    }
  }

  /// `action`: 1 email, 2 password, 3 code, 4 send a code, 5 send a magic link, 6 cancel.
  @discardableResult
  func signIn(origin: String, action: UInt32, text: String?) -> Bool {
    withRuntime { runtime in
      origin.withCString { o in
        Self.withOptionalCString(text) {
          affine_ios_cloud_sign_in(runtime, o, action, $0, Self.nowMs)
        }
      }
    }
  }

  /// Pass an `affine://authentication` callback to Rust. Returns `false` for any other URL.
  @discardableResult
  func handleOpenUrl(_ url: URL) -> Bool {
    guard url.scheme?.lowercased() == "affine", url.host?.lowercased() == "authentication" else {
      return false
    }
    return withRuntime { runtime in
      url.absoluteString.withCString { affine_ios_cloud_open_url(runtime, $0, Self.nowMs) }
    }
  }

  @discardableResult
  func refresh(origin: String, userId: String) -> Bool {
    withRuntime { runtime in
      origin.withCString { o in
        userId.withCString { affine_ios_cloud_refresh(runtime, o, $0, Self.nowMs) }
      }
    }
  }

  /// `choice`: 0 none, 1 wait until synced, 2 save a local copy, 3 discard unsynced changes.
  @discardableResult
  func signOut(origin: String, userId: String, pendingUnsynced: UInt64, choice: UInt32) -> Bool {
    withRuntime { runtime in
      origin.withCString { o in
        userId.withCString {
          affine_ios_cloud_sign_out(runtime, o, $0, pendingUnsynced, choice, Self.nowMs)
        }
      }
    }
  }

  /// Finish a sign-out after the shell stored the local copy that `saveLocalCopy` asked for.
  @discardableResult
  func completeLocalCopySignOut(origin: String, userId: String) -> Bool {
    withRuntime { runtime in
      origin.withCString { o in
        userId.withCString {
          affine_ios_cloud_complete_local_copy_sign_out(runtime, o, $0, Self.nowMs)
        }
      }
    }
  }

  @discardableResult
  func connectWorkspace(origin: String, userId: String, workspaceId: String) -> Bool {
    withRuntime { runtime in
      origin.withCString { o in
        userId.withCString { u in
          workspaceId.withCString {
            affine_ios_cloud_connect_workspace(runtime, o, u, $0, Self.nowMs)
          }
        }
      }
    }
  }

  @discardableResult
  func disconnectWorkspace(origin: String, userId: String, workspaceId: String) -> Bool {
    withRuntime { runtime in
      origin.withCString { o in
        userId.withCString { u in
          workspaceId.withCString {
            affine_ios_cloud_disconnect_workspace(runtime, o, u, $0, Self.nowMs)
          }
        }
      }
    }
  }

  /// Advance heartbeats, timeouts, and the reconnect backoff of the connected workspaces.
  @discardableResult
  func tick() -> Bool {
    withRuntime { affine_ios_cloud_tick($0, Self.nowMs) }
  }

  /// Run `tick` once a second while `count` workspaces are connected, and stop at zero.
  private func updateTickTimer(count: Int) {
    lock.lock()
    defer { lock.unlock() }
    if count == 0 {
      tickTimer?.cancel()
      tickTimer = nil
      return
    }
    guard tickTimer == nil else {
      return
    }
    let timer = DispatchSource.makeTimerSource(queue: DispatchQueue.global(qos: .utility))
    timer.schedule(deadline: .now() + 1, repeating: 1, leeway: .milliseconds(200))
    timer.setEventHandler { [weak self] in self?.tick() }
    tickTimer = timer
    timer.resume()
  }

  /// Stop the runtime. The host thread frees it after the last call.
  func close() {
    updateTickTimer(count: 0)
    withRuntime { runtime in
      affine_ios_cloud_close(runtime)
      return true
    }
  }

  // MARK: Host thread

  private func runLoop(_ handle: OpaquePointer) {
    while let call = affine_ios_cloud_next_call(handle) {
      run(call.pointee)
      affine_ios_cloud_call_free(call)
    }
    lock.lock()
    runtime = nil
    let open = sockets.values
    sockets.removeAll()
    lock.unlock()
    open.forEach { $0.cancel(with: .goingAway, reason: nil) }
    urlSession.invalidateAndCancel()
    affine_ios_cloud_destroy(handle)
  }

  private static func text(_ pointer: UnsafeMutablePointer<CChar>?) -> String {
    pointer.map { String(cString: $0) } ?? ""
  }

  private static func body(_ call: AffineCloudCall) -> Data {
    guard call.has_body, let bytes = call.body else {
      return Data()
    }
    return Data(bytes: bytes, count: call.body_len)
  }

  private static func headers(_ text: String) -> [(String, String)] {
    text.split(separator: "\n").compactMap { line -> (String, String)? in
      let parts = line.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false)
      guard parts.count == 2 else {
        return nil
      }
      return (
        parts[0].trimmingCharacters(in: .whitespaces),
        parts[1].trimmingCharacters(in: .whitespaces)
      )
    }
  }

  private func run(_ call: AffineCloudCall) {
    let id = call.id
    switch Int(call.kind) {
    case AFFINE_CLOUD_CALL_KEYCHAIN:
      let service = Self.text(call.service)
      let account = Self.text(call.account)
      switch Int(call.op) {
      case AFFINE_CLOUD_KEYCHAIN_READ:
        let (status, data) = keychain.read(service: service, account: account)
        complete(id, status: Int64(status), body: data)
      case AFFINE_CLOUD_KEYCHAIN_WRITE:
        let status = keychain.write(Self.body(call), service: service, account: account)
        complete(id, status: Int64(status))
      case AFFINE_CLOUD_KEYCHAIN_DELETE:
        complete(id, status: Int64(keychain.delete(service: service, account: account)))
      default:
        let (status, data) = keychain.list(service: service)
        complete(id, status: Int64(status), body: data)
      }
    case AFFINE_CLOUD_CALL_HTTP:
      guard let url = URL(string: Self.text(call.url)) else {
        complete(id, status: -1)
        return
      }
      var request = URLRequest(url: url)
      request.httpMethod = Self.text(call.method)
      request.httpShouldHandleCookies = false
      for (name, value) in Self.headers(Self.text(call.headers)) {
        request.setValue(value, forHTTPHeaderField: name)
      }
      if call.has_body {
        request.httpBody = Self.body(call)
      }
      urlSession.dataTask(with: request) { [weak self] data, response, _ in
        guard let response = response as? HTTPURLResponse else {
          self?.complete(id, status: -1)
          return
        }
        let headers = response.allHeaderFields.compactMap { key, value -> String? in
          guard let key = key as? String else {
            return nil
          }
          return "\(key): \(value)\n"
        }.joined()
        self?.complete(id, status: Int64(response.statusCode), headers: headers, body: data ?? Data())
      }.resume()
    case AFFINE_CLOUD_CALL_WS_OPEN:
      let connection = call.connection
      guard let url = URL(string: Self.text(call.url)) else {
        socketEvent(connection, kind: 4, data: Data("invalid socket URL".utf8))
        return
      }
      var request = URLRequest(url: url)
      for (name, value) in Self.headers(Self.text(call.headers)) {
        request.setValue(value, forHTTPHeaderField: name)
      }
      let task = urlSession.webSocketTask(with: request)
      task.taskDescription = String(connection)
      lock.lock()
      sockets[connection] = task
      lock.unlock()
      task.resume()
      receive(task, connection: connection)
    case AFFINE_CLOUD_CALL_WS_TEXT, AFFINE_CLOUD_CALL_WS_BINARY:
      let connection = call.connection
      lock.lock()
      let task = sockets[connection]
      lock.unlock()
      let body = Self.body(call)
      let message: URLSessionWebSocketTask.Message =
        Int(call.kind) == AFFINE_CLOUD_CALL_WS_TEXT
        ? .string(String(decoding: body, as: UTF8.self)) : .data(body)
      task?.send(message) { [weak self] error in
        if let error {
          self?.socketEvent(connection, kind: 4, data: Data(error.localizedDescription.utf8))
        }
      }
    case AFFINE_CLOUD_CALL_WS_CLOSE:
      lock.lock()
      let task = sockets.removeValue(forKey: call.connection)
      lock.unlock()
      task?.cancel(with: .normalClosure, reason: nil)
    case AFFINE_CLOUD_CALL_EVENT:
      let text = String(decoding: Self.body(call), as: UTF8.self)
      eventQueue.async { [weak self] in self?.handleEvent(text) }
    default:
      break
    }
  }

  private func complete(_ id: UInt64, status: Int64, headers: String? = nil, body: Data = Data()) {
    withRuntime { runtime in
      Self.withOptionalCString(headers) { headerText in
        body.withUnsafeBytes { buffer in
          affine_ios_cloud_complete(
            runtime,
            id,
            status,
            headerText,
            buffer.bindMemory(to: UInt8.self).baseAddress,
            buffer.count
          )
        }
      }
    }
  }

  private func socketEvent(_ connection: UInt64, kind: UInt32, data: Data = Data()) {
    withRuntime { runtime in
      data.withUnsafeBytes { buffer in
        affine_ios_cloud_socket_event(
          runtime,
          connection,
          kind,
          buffer.bindMemory(to: UInt8.self).baseAddress,
          buffer.count,
          Self.nowMs
        )
      }
    }
  }

  private func receive(_ task: URLSessionWebSocketTask, connection: UInt64) {
    task.receive { [weak self] result in
      guard let self else {
        return
      }
      switch result {
      case .success(.string(let text)):
        socketEvent(connection, kind: 2, data: Data(text.utf8))
        receive(task, connection: connection)
      case .success(.data(let data)):
        socketEvent(connection, kind: 3, data: data)
        receive(task, connection: connection)
      case .success:
        receive(task, connection: connection)
      case .failure(let error):
        socketEvent(connection, kind: 4, data: Data(error.localizedDescription.utf8))
      }
    }
  }

  // MARK: Events and system sign-in sheets

  private func handleEvent(_ text: String) {
    guard
      let object = try? JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any],
      let type = object["type"] as? String
    else {
      return
    }
    switch type {
    case "authorize":
      if let raw = object["url"] as? String, let url = URL(string: raw) {
        presentAuthenticationSession(url, scheme: object["callbackScheme"] as? String ?? "affine")
      }
    case "appleAuthorize":
      presentAppleSignIn(state: object["state"] as? String ?? "")
    case "syncPeers":
      updateTickTimer(count: object["count"] as? Int ?? 0)
    default:
      break
    }
    onEvent?(type, object)
  }

  private func presentAuthenticationSession(_ url: URL, scheme: String) {
    let session = ASWebAuthenticationSession(url: url, callbackURLScheme: scheme) { [weak self] callback, _ in
      guard let self else {
        return
      }
      self.authSession = nil
      if let callback {
        handleOpenUrl(callback)
      }
    }
    session.presentationContextProvider = self
    authSession = session
    if !session.start() {
      authSession = nil
    }
  }

  private func presentAppleSignIn(state: String) {
    let request = ASAuthorizationAppleIDProvider().createRequest()
    request.requestedScopes = [.fullName, .email]
    request.state = state
    appleState = state
    let controller = ASAuthorizationController(authorizationRequests: [request])
    controller.delegate = self
    controller.presentationContextProvider = self
    controller.performRequests()
  }
}

extension CloudHostBridge: URLSessionWebSocketDelegate {
  func urlSession(
    _ session: URLSession,
    task: URLSessionTask,
    willPerformHTTPRedirection response: HTTPURLResponse,
    newRequest request: URLRequest,
    completionHandler: @escaping (URLRequest?) -> Void
  ) {
    // The adapters answer redirects themselves; the host never follows one.
    completionHandler(nil)
  }

  func urlSession(
    _ session: URLSession,
    webSocketTask: URLSessionWebSocketTask,
    didOpenWithProtocol protocol: String?
  ) {
    if let connection = webSocketTask.taskDescription.flatMap(UInt64.init) {
      socketEvent(connection, kind: 1)
    }
  }

  func urlSession(
    _ session: URLSession,
    webSocketTask: URLSessionWebSocketTask,
    didCloseWith closeCode: URLSessionWebSocketTask.CloseCode,
    reason: Data?
  ) {
    guard let connection = webSocketTask.taskDescription.flatMap(UInt64.init) else {
      return
    }
    lock.lock()
    sockets.removeValue(forKey: connection)
    lock.unlock()
    socketEvent(connection, kind: 4, data: Data("closed \(closeCode.rawValue)".utf8))
  }
}

extension CloudHostBridge: ASWebAuthenticationPresentationContextProviding,
  ASAuthorizationControllerPresentationContextProviding
{
  func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
    presentationWindow ?? ASPresentationAnchor()
  }

  func presentationAnchor(for controller: ASAuthorizationController) -> ASPresentationAnchor {
    presentationWindow ?? ASPresentationAnchor()
  }
}

extension CloudHostBridge: ASAuthorizationControllerDelegate {
  func authorizationController(
    controller: ASAuthorizationController,
    didCompleteWithAuthorization authorization: ASAuthorization
  ) {
    guard
      let credential = authorization.credential as? ASAuthorizationAppleIDCredential,
      let codeData = credential.authorizationCode,
      let code = String(data: codeData, encoding: .utf8)
    else {
      return
    }
    let state = credential.state ?? appleState ?? ""
    appleState = nil
    withRuntime { runtime in
      code.withCString { c in
        state.withCString { affine_ios_cloud_apple_credential(runtime, c, $0, Self.nowMs) }
      }
    }
  }

  func authorizationController(
    controller: ASAuthorizationController,
    didCompleteWithError error: Error
  ) {
    appleState = nil
  }
}
