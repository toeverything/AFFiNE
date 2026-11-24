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
  func hasNoRestorableCredentials() -> Bool {
    ["app.affine.pro.auth-token", "app.affine.pro.credential-vault"].allSatisfy { service in
      list(service: service).0 == errSecItemNotFound
    }
  }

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

/// A system sign-in sheet: `ASWebAuthenticationSession` or a Sign in with Apple controller.
protocol CloudSignInSheet: AnyObject {
  /// Open the sheet. Returns `false` when it cannot open.
  func start() -> Bool
  func cancel()
}

extension ASWebAuthenticationSession: CloudSignInSheet {}

extension ASAuthorizationController: CloudSignInSheet {
  func start() -> Bool {
    performRequests()
    return true
  }
}

/// The sheet that an `authorize` or `appleAuthorize` event asks for.
enum CloudSignInRequest {
  case web(URL, callbackScheme: String)
  case apple(state: String)
}

/// Runs the host calls of the Rust cloud runtime (`src/cloud/`): Keychain items, `URLSession`
/// requests with binary bodies, and `URLSessionWebSocketTask` sockets. It also opens the
/// system sign-in sheets that the runtime asks for (`ASWebAuthenticationSession` and Sign in
/// with Apple) and passes `affine://authentication` callbacks back without logging them.
final class CloudHostBridge: NSObject, @unchecked Sendable {
  /// The largest socket message that the host accepts, as on Android. A larger message ends
  /// the socket with one error.
  static let maxSocketMessageBytes = 64 * 1024 * 1024
  /// Request timeout for unary HTTP calls (aligned with Android `readTimeout = 60_000`).
  static let unaryRequestTimeoutSeconds: TimeInterval = 60
  /// Large idle timeout for streamed HTTP calls (aligned with Android `readTimeout = 0` so long
  /// SSE pauses or `suspend()` backpressure never trigger `NSURLErrorTimedOut`).
  static let streamRequestTimeoutSeconds: TimeInterval = 60 * 60 * 24 * 7

  /// One open system sign-in sheet. Only the active attempt can cancel the sign-in flow of its
  /// origin, so a late callback of a replaced sheet never cancels a newer sign-in.
  struct SignInAttempt {
    let token: UInt64
    let origin: String
    let sheet: CloudSignInSheet
    /// The `state` of an Apple sign-in, for a credential that does not return it.
    let state: String
    let rustAttempt: UInt64?
  }

  private let lock = NSLock()
  private let streamLock = NSLock()
  private var runtime: OpaquePointer?
  private var isClosed = false
  private var sockets: [UInt64: URLSessionWebSocketTask] = [:]
  private var streamTasks: [UInt64: URLSessionDataTask] = [:]
  private var streamIdsByTask: [Int: UInt64] = [:]
  private let keychain: CloudKeychainStore
  private let eventQueue: DispatchQueue
  /// Decodes the event JSON in arrival order, so a large event never blocks `eventQueue`.
  let decodeQueue = DispatchQueue(label: "affine.cloud.event-decode", qos: .userInitiated)
  private var urlSession: URLSession!
  /// The origin of the last `startOAuth`, which owns the next system sign-in sheet, until a
  /// cancel ends that sign-in.
  private var oauthOrigin: String?
  /// Counts the starts and cancels of OAuth sign-ins. An event opens a sheet only when no start
  /// or cancel came after the event reached the bridge.
  private var signInGeneration: UInt64 = 0
  private var signInAttempt: SignInAttempt?
  private var lastSignInToken: UInt64 = 0
  /// Makes the sheet of sign-in attempt `token` instead of the system sheet. The smoke test
  /// sets it, so no system sheet opens. It runs on `eventQueue` while the bridge holds its lock.
  var signInSheetFactory: ((CloudSignInRequest, UInt64) -> CloudSignInSheet)?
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
    configuration.timeoutIntervalForRequest = Self.streamRequestTimeoutSeconds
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

  /// Start an OAuth sign-in. Once Rust takes it, the open sheet ends at once: its late
  /// callbacks never reach Rust, and the next sheet belongs to `origin`.
  @discardableResult
  func startOAuth(origin: String, provider: String) -> Bool {
    var replaced: CloudSignInSheet?
    let accepted = withRuntime { runtime in
      let sent = origin.withCString { o in
        provider.withCString { affine_ios_cloud_start_oauth(runtime, o, $0, Self.nowMs) }
      }
      if sent {
        oauthOrigin = origin
        signInGeneration &+= 1
        replaced = endOpenSignIn()
      }
      return sent
    }
    cancelLater(replaced)
    return accepted
  }

  /// `action`: 1 email, 2 password, 3 code, 4 send a code, 5 send a magic link, 6 cancel. An
  /// email or a cancel that Rust takes also ends the open sheet and the sheet events that are
  /// still queued.
  @discardableResult
  func signIn(origin: String, action: UInt32, text: String?) -> Bool {
    var replaced: CloudSignInSheet?
    let accepted = withRuntime { runtime in
      let sent = origin.withCString { o in
        Self.withOptionalCString(text) {
          affine_ios_cloud_sign_in(runtime, o, action, $0, Self.nowMs)
        }
      }
      if sent && (action == 1 || action == 6) {
        oauthOrigin = nil
        signInGeneration &+= 1
        replaced = endOpenSignIn()
      }
      return sent
    }
    cancelLater(replaced)
    return accepted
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

  /// Whether the once-a-second `tick` runs.
  var isTicking: Bool {
    lock.lock()
    defer { lock.unlock() }
    return tickTimer != nil
  }

  /// The number of sockets that have not ended.
  var openSocketCount: Int {
    lock.lock()
    defer { lock.unlock() }
    return sockets.count
  }

  /// Run `tick` once a second while `count` workspaces are connected, and stop at zero. A
  /// closed bridge never starts the timer again.
  private func updateTickTimer(count: Int) {
    lock.lock()
    defer { lock.unlock() }
    if count == 0 || isClosed {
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

  /// Stop the runtime. The host thread frees it after the last call. A closed bridge drops
  /// the events that are still queued and opens no sign-in sheet. A second call does nothing.
  func close() {
    lock.lock()
    guard !isClosed else {
      lock.unlock()
      return
    }
    isClosed = true
    tickTimer?.cancel()
    tickTimer = nil
    let sheet = endOpenSignIn()
    if let runtime {
      affine_ios_cloud_close(runtime)
    }
    lock.unlock()
    cancelLater(sheet)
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
    streamLock.lock()
    let openStreams = Array(streamTasks.values)
    streamTasks.removeAll()
    streamIdsByTask.removeAll()
    streamLock.unlock()
    open.forEach { $0.cancel(with: .goingAway, reason: nil) }
    openStreams.forEach { $0.cancel() }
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
      guard let request = buildHttpRequest(call, timeoutInterval: Self.unaryRequestTimeoutSeconds) else {
        complete(id, status: -1)
        return
      }
      urlSession.dataTask(with: request) { [weak self] data, response, _ in
        guard let response = response as? HTTPURLResponse else {
          self?.complete(id, status: -1)
          return
        }
        let headers = Self.formatHeaders(response)
        self?.complete(id, status: Int64(response.statusCode), headers: headers, body: data ?? Data())
      }.resume()
    case AFFINE_CLOUD_CALL_HTTP_STREAM_OPEN:
      let stream = call.connection
      guard let request = buildHttpRequest(call, timeoutInterval: Self.streamRequestTimeoutSeconds) else {
        streamEnd(stream, ok: false)
        return
      }
      let task = urlSession.dataTask(with: request)
      streamLock.lock()
      streamTasks[stream] = task
      streamIdsByTask[task.taskIdentifier] = stream
      streamLock.unlock()
      task.resume()
    case AFFINE_CLOUD_CALL_HTTP_STREAM_CANCEL:
      let stream = call.connection
      streamLock.lock()
      let task = streamTasks.removeValue(forKey: stream)
      if let task {
        streamIdsByTask.removeValue(forKey: task.taskIdentifier)
      }
      streamLock.unlock()
      task?.cancel()
    case AFFINE_CLOUD_CALL_HTTP_STREAM_RESUME:
      let stream = call.connection
      streamLock.lock()
      streamTasks[stream]?.resume()
      streamLock.unlock()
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
      task.maximumMessageSize = Self.maxSocketMessageBytes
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
          self?.endSocket(connection, reason: error.localizedDescription)
        }
      }
    case AFFINE_CLOUD_CALL_WS_CLOSE:
      lock.lock()
      let task = sockets.removeValue(forKey: call.connection)
      lock.unlock()
      task?.cancel(with: .normalClosure, reason: nil)
    case AFFINE_CLOUD_CALL_EVENT:
      deliverEvent(Self.body(call))
    default:
      break
    }
  }

  private func buildHttpRequest(
    _ call: AffineCloudCall,
    timeoutInterval: TimeInterval
  ) -> URLRequest? {
    guard let url = URL(string: Self.text(call.url)) else {
      return nil
    }
    var request = URLRequest(url: url, timeoutInterval: timeoutInterval)
    request.httpMethod = Self.text(call.method)
    request.httpShouldHandleCookies = false
    for (name, value) in Self.headers(Self.text(call.headers)) {
      request.setValue(value, forHTTPHeaderField: name)
    }
    if call.has_body {
      request.httpBody = Self.body(call)
    }
    return request
  }

  private static func formatHeaders(_ response: HTTPURLResponse) -> String {
    response.allHeaderFields.compactMap { key, value -> String? in
      guard let key = key as? String else {
        return nil
      }
      return "\(key): \(value)\n"
    }.joined()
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

  @discardableResult
  private func streamHead(_ stream: UInt64, status: Int64, headers: String?) -> Bool {
    withRuntime { runtime in
      Self.withOptionalCString(headers) { headerText in
        affine_ios_cloud_stream_head(runtime, stream, status, headerText)
      }
    }
  }

  private func streamChunk(_ stream: UInt64, data: Data) -> Int32 {
    lock.lock()
    defer { lock.unlock() }
    guard let runtime else {
      return -1
    }
    return data.withUnsafeBytes { buffer in
      affine_ios_cloud_stream_chunk(
        runtime,
        stream,
        buffer.bindMemory(to: UInt8.self).baseAddress,
        buffer.count
      )
    }
  }

  private func streamEnd(_ stream: UInt64, ok: Bool) {
    withRuntime { runtime in
      affine_ios_cloud_stream_end(runtime, stream, ok)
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
        endSocket(connection, reason: error.localizedDescription)
      }
    }
  }

  /// Report the end of socket `connection` once and release its task. A socket that Rust
  /// closed reports nothing.
  private func endSocket(_ connection: UInt64, reason: String) {
    lock.lock()
    let task = sockets.removeValue(forKey: connection)
    lock.unlock()
    guard let task else {
      return
    }
    task.cancel(with: .goingAway, reason: nil)
    socketEvent(connection, kind: 4, data: Data(reason.utf8))
  }

  // MARK: Events and system sign-in sheets

  /// Decode one event on `decodeQueue` and handle it on `eventQueue`, in arrival order. The
  /// event keeps the sign-in generation of its arrival.
  func deliverEvent(_ json: Data) {
    lock.lock()
    let generation = signInGeneration
    lock.unlock()
    decodeQueue.async { [weak self] in
      guard
        let object = try? JSONSerialization.jsonObject(with: json) as? [String: Any],
        let type = object["type"] as? String
      else {
        return
      }
      self?.eventQueue.async { [weak self] in self?.handleEvent(type, object, generation: generation) }
    }
  }

  private func handleEvent(_ type: String, _ object: [String: Any], generation: UInt64) {
    let attempt = (object["attempt"] as? NSNumber)?.uint64Value
    lock.lock()
    let closed = isClosed
    lock.unlock()
    guard !closed else {
      return
    }
    switch type {
    case "authorize":
      if let raw = object["url"] as? String, let url = URL(string: raw) {
        let scheme = object["callbackScheme"] as? String ?? "affine"
        presentSignIn(.web(url, callbackScheme: scheme), state: "", generation: generation, attempt: attempt, eventOrigin: object["origin"] as? String)
      }
    case "appleAuthorize":
      let state = object["state"] as? String ?? ""
      presentSignIn(.apple(state: state), state: state, generation: generation, attempt: attempt, eventOrigin: object["origin"] as? String)
    case "syncPeers":
      updateTickTimer(count: object["count"] as? Int ?? 0)
    default:
      break
    }
    onEvent?(type, object)
  }

  /// Open the sheet of `request` as the active sign-in attempt for the origin of the last
  /// `startOAuth`, and cancel the sheet that it replaces. A closed bridge opens no sheet, and
  /// neither does an event of `generation` after a later start or cancel, nor an event whose
  /// Rust sign-in `attempt` a later step replaced, also when that step came before the event
  /// reached the bridge.
  private func presentSignIn(_ request: CloudSignInRequest, state: String, generation: UInt64, attempt: UInt64?, eventOrigin: String?) {
    lock.lock()
    guard
      !isClosed, let origin = eventOrigin ?? oauthOrigin, generation == signInGeneration,
      attempt == nil || runtime.map({ affine_ios_cloud_auth_attempt($0) }) == attempt
    else {
      lock.unlock()
      return
    }
    lastSignInToken += 1
    let token = lastSignInToken
    let sheet = signInSheetFactory?(request, token) ?? makeSystemSheet(request, token: token)
    let replaced = endOpenSignIn()
    signInAttempt = SignInAttempt(
      token: token,
      origin: origin,
      sheet: sheet,
      state: state,
      rustAttempt: attempt
    )
    lock.unlock()
    replaced?.cancel()
    if !sheet.start() {
      finishSignIn(token, cancelled: true)
    }
  }

  private func makeSystemSheet(_ request: CloudSignInRequest, token: UInt64) -> CloudSignInSheet {
    switch request {
    case .web(let url, let scheme):
      let session = ASWebAuthenticationSession(url: url, callbackURLScheme: scheme) { [weak self] callback, _ in
        self?.finishWebSignIn(token, callback: callback)
      }
      session.presentationContextProvider = self
      return session
    case .apple(let state):
      let request = ASAuthorizationAppleIDProvider().createRequest()
      request.requestedScopes = [.fullName, .email]
      request.state = state
      let controller = ASAuthorizationController(authorizationRequests: [request])
      controller.delegate = self
      controller.presentationContextProvider = self
      return controller
    }
  }

  /// End web sheet `token`. The callback URL of the active sheet goes to Rust, and an active
  /// sheet without one cancels the sign-in. A replaced sheet does nothing.
  func finishWebSignIn(_ token: UInt64, callback: URL?) {
    if finishSignIn(token, cancelled: callback == nil) != nil, let callback {
      handleOpenUrl(callback)
    }
  }

  /// End attempt `token` and return it while it is the active attempt; a cancelled attempt
  /// also cancels the sign-in flow of its origin. Returns `nil` for a replaced attempt.
  @discardableResult
  func finishSignIn(_ token: UInt64, cancelled: Bool) -> SignInAttempt? {
    lock.lock()
    guard let attempt = signInAttempt, attempt.token == token else {
      lock.unlock()
      return nil
    }
    let shouldCancel = cancelled && (
      attempt.rustAttempt == nil
        || runtime.map { affine_ios_cloud_auth_attempt($0) } == attempt.rustAttempt
    )
    signInAttempt = nil
    lock.unlock()
    if shouldCancel {
      signIn(origin: attempt.origin, action: 6, text: nil)
    }
    return attempt
  }

  /// End the active attempt and return its sheet. The caller holds `lock`.
  private func endOpenSignIn() -> CloudSignInSheet? {
    defer { signInAttempt = nil }
    return signInAttempt?.sheet
  }

  /// Cancel `sheet` on `eventQueue`, outside of `lock`.
  private func cancelLater(_ sheet: CloudSignInSheet?) {
    if let sheet {
      eventQueue.async { sheet.cancel() }
    }
  }

  private func activeSignInToken(of sheet: AnyObject) -> UInt64? {
    lock.lock()
    defer { lock.unlock() }
    return signInAttempt.flatMap { $0.sheet === sheet ? $0.token : nil }
  }
}

extension CloudHostBridge: URLSessionDataDelegate, URLSessionWebSocketDelegate {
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
    dataTask: URLSessionDataTask,
    didReceive response: URLResponse,
    completionHandler: @escaping (URLSession.ResponseDisposition) -> Void
  ) {
    streamLock.lock()
    let stream = streamIdsByTask[dataTask.taskIdentifier]
    streamLock.unlock()
    guard let stream else {
      completionHandler(.allow)
      return
    }
    guard let http = response as? HTTPURLResponse else {
      streamLock.lock()
      streamTasks.removeValue(forKey: stream)
      streamIdsByTask.removeValue(forKey: dataTask.taskIdentifier)
      streamLock.unlock()
      streamEnd(stream, ok: false)
      completionHandler(.cancel)
      return
    }
    let headers = Self.formatHeaders(http)
    if streamHead(stream, status: Int64(http.statusCode), headers: headers) {
      completionHandler(.allow)
    } else {
      streamLock.lock()
      streamTasks.removeValue(forKey: stream)
      streamIdsByTask.removeValue(forKey: dataTask.taskIdentifier)
      streamLock.unlock()
      completionHandler(.cancel)
    }
  }

  func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
    streamLock.lock()
    guard let stream = streamIdsByTask[dataTask.taskIdentifier] else {
      streamLock.unlock()
      return
    }
    // Hold `streamLock` across chunk push and suspend so a queued resume cannot overtake suspend.
    let flow = streamChunk(stream, data: data)
    if flow == 1 {
      dataTask.suspend()
      streamLock.unlock()
    } else if flow < 0 {
      streamTasks.removeValue(forKey: stream)
      streamIdsByTask.removeValue(forKey: dataTask.taskIdentifier)
      streamLock.unlock()
      dataTask.cancel()
    } else {
      streamLock.unlock()
    }
  }

  func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
    streamLock.lock()
    let stream = streamIdsByTask.removeValue(forKey: task.taskIdentifier)
    if let stream {
      streamTasks.removeValue(forKey: stream)
    }
    streamLock.unlock()
    if let stream {
      streamEnd(stream, ok: error == nil)
    }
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
    if let connection = webSocketTask.taskDescription.flatMap(UInt64.init) {
      endSocket(connection, reason: "closed \(closeCode.rawValue)")
    }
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
    guard let token = activeSignInToken(of: controller) else {
      return
    }
    guard
      let credential = authorization.credential as? ASAuthorizationAppleIDCredential,
      let codeData = credential.authorizationCode,
      let code = String(data: codeData, encoding: .utf8)
    else {
      finishSignIn(token, cancelled: true)
      return
    }
    guard let attempt = finishSignIn(token, cancelled: false) else {
      return
    }
    let state = credential.state ?? attempt.state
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
    if let token = activeSignInToken(of: controller) {
      finishSignIn(token, cancelled: true)
    }
  }
}
