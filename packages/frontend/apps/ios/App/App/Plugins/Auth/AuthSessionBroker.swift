import Foundation
import Security

struct AuthSessionInfo: Codable, Equatable {
  let id: String
  let absoluteExpiresAt: String
}

struct AuthTokenResponse: Codable, Equatable {
  let tokenType: String
  let accessToken: String
  let expiresIn: Int
  let refreshToken: String
  let refreshExpiresAt: String
  let session: AuthSessionInfo
}

struct StoredAuthTokenPair: Codable, Equatable {
  let version: Int
  let tokenType: String
  let accessToken: String
  let accessExpiresAt: Date
  let refreshToken: String
  let refreshAttemptId: String?
  let refreshExpiresAt: String
  let session: AuthSessionInfo

  func withRefreshAttemptId(_ attemptId: String?) -> StoredAuthTokenPair {
    StoredAuthTokenPair(
      version: version,
      tokenType: tokenType,
      accessToken: accessToken,
      accessExpiresAt: accessExpiresAt,
      refreshToken: refreshToken,
      refreshAttemptId: attemptId,
      refreshExpiresAt: refreshExpiresAt,
      session: session)
  }
}

private struct AuthErrorResponse: Decodable {
  let code: String?
  let name: String?
  let message: String?
}

private let permanentAuthCodes: Set<String> = [
  "ACCESS_TOKEN_INVALID",
  "AUTH_SESSION_EXPIRED",
  "AUTH_SESSION_REVOKED",
  "REFRESH_TOKEN_INVALID",
  "REFRESH_TOKEN_REUSED",
  "UNSUPPORTED_CLIENT_VERSION",
]

private let publicAuthCodes: Set<String> = permanentAuthCodes.union([
  "ACCESS_TOKEN_EXPIRED",
  "AUTH_SESSION_TEMPORARILY_UNAVAILABLE",
  "TOO_MANY_REQUESTS",
])

struct AuthServerError: Error, CustomStringConvertible {
  let code: String?
  let statusCode: Int
  let message: String

  var description: String { message }

  var permanentlyInvalidatesSession: Bool {
    guard let code else { return false }
    return permanentAuthCodes.contains(code)
  }
}

func authServerError(_ data: Data, statusCode: Int) -> AuthServerError {
  let response = try? JSONDecoder().decode(AuthErrorResponse.self, from: data)
  return AuthServerError(
    code: response?.code ?? response?.name,
    statusCode: statusCode,
    message: response?.message ?? "Authentication request failed with status \(statusCode)")
}

func authPluginErrorCode(for error: Error) -> String {
  if let serverError = error as? AuthServerError {
    if let code = serverError.code, publicAuthCodes.contains(code) {
      return code
    }
    if serverError.statusCode == 429 {
      return "TOO_MANY_REQUESTS"
    }
    return "AUTH_SESSION_TEMPORARILY_UNAVAILABLE"
  }
  if error is AuthOperationCancelled || error is CancellationError {
    return "AUTH_OPERATION_CANCELLED"
  }
  if let authError = error as? AuthError, authError == .tokenNotFound {
    return "AUTH_SESSION_EMPTY"
  }
  return "AUTH_SESSION_TEMPORARILY_UNAVAILABLE"
}

struct AuthOperationCancelled: Error {}

enum AuthError: Error, Equatable {
  case invalidEndpoint, internalError, credentialStoreUnavailable, tokenNotFound,
    exchangeCodeNotFound, exchangeFailed, invalidTokenResponse
}

protocol AuthCredentialStore: Sendable {
  func read(_ endpoint: String) throws -> Data?
  func write(_ endpoint: String, data: Data) throws
  func delete(_ endpoint: String) throws
}

struct KeychainAuthCredentialStore: AuthCredentialStore {
  private let tokenService = "app.affine.pro.auth-token"

  private func query(_ endpoint: String) -> [String: Any] {
    [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: tokenService,
      kSecAttrAccount as String: endpoint,
    ]
  }

  func read(_ endpoint: String) throws -> Data? {
    var query = query(endpoint)
    query[kSecReturnData as String] = true
    query[kSecMatchLimit as String] = kSecMatchLimitOne
    var item: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &item)
    if status == errSecItemNotFound { return nil }
    if status == errSecInteractionNotAllowed || status == errSecNotAvailable {
      throw AuthError.credentialStoreUnavailable
    }
    guard status == errSecSuccess, let data = item as? Data else {
      throw AuthError.internalError
    }
    return data
  }

  func write(_ endpoint: String, data: Data) throws {
    var add = query(endpoint)
    add[kSecValueData as String] = data
    add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
    let update = [kSecValueData as String: data]
    let status = SecItemUpdate(query(endpoint) as CFDictionary, update as CFDictionary)
    if status == errSecItemNotFound {
      guard SecItemAdd(add as CFDictionary, nil) == errSecSuccess else {
        throw AuthError.internalError
      }
    } else if status != errSecSuccess {
      throw AuthError.internalError
    }
  }

  func delete(_ endpoint: String) throws {
    let status = SecItemDelete(query(endpoint) as CFDictionary)
    guard status == errSecSuccess || status == errSecItemNotFound else {
      throw AuthError.internalError
    }
  }
}

protocol AuthRefreshTransport: Sendable {
  func post(_ url: URL, headers: [String: String], body: Data) async throws -> (
    Data, HTTPURLResponse
  )
}

struct URLSessionAuthRefreshTransport: AuthRefreshTransport {
  func post(_ url: URL, headers: [String: String], body: Data) async throws -> (
    Data, HTTPURLResponse
  ) {
    var request = URLRequest(url: url)
    request.httpMethod = "POST"
    request.httpShouldHandleCookies = false
    for (key, value) in headers {
      request.setValue(value, forHTTPHeaderField: key)
    }
    request.httpBody = body
    request.timeoutInterval = 10
    let (data, response) = try await URLSession.shared.data(for: request)
    guard let httpResponse = response as? HTTPURLResponse else {
      throw AuthError.internalError
    }
    return (data, httpResponse)
  }
}

private struct AuthRefreshOperation {
  let id: UUID
  let task: Task<StoredAuthTokenPair, Error>
}

actor AuthSessionBroker {
  private let credentialStore: AuthCredentialStore
  private let transport: AuthRefreshTransport
  private let clientVersion: @Sendable () -> String
  private let retryDelaysNanoseconds: [UInt64]?
  private var refreshTasks: [String: AuthRefreshOperation] = [:]
  private var mutationEpochs: [String: UInt] = [:]
  private var pendingPairs: [String: StoredAuthTokenPair] = [:]

  init(
    credentialStore: AuthCredentialStore = KeychainAuthCredentialStore(),
    transport: AuthRefreshTransport = URLSessionAuthRefreshTransport(),
    clientVersion: @escaping @Sendable () -> String = { "0.0.0" },
    retryDelaysNanoseconds: [UInt64]? = nil
  ) {
    self.credentialStore = credentialStore
    self.transport = transport
    self.clientVersion = clientVersion
    self.retryDelaysNanoseconds = retryDelaysNanoseconds
  }

  func store(_ endpoint: String, response: AuthTokenResponse) throws -> StoredAuthTokenPair {
    invalidateRefresh(canonicalEndpoint(endpoint))
    let pair = try tokenPair(response)
    try write(endpoint, pair)
    return pair
  }

  func validAccessToken(_ endpoint: String, minValidity: TimeInterval = 120) async throws
    -> StoredAuthTokenPair?
  {
    guard let pair = try read(endpoint) else { return nil }
    if pair.accessExpiresAt.timeIntervalSinceNow > minValidity {
      return pair
    }
    return try await refresh(endpoint)
  }

  func refreshAccessToken(_ endpoint: String) async throws -> StoredAuthTokenPair {
    try await refresh(endpoint)
  }

  func signOut(_ endpoint: String) async throws {
    let key = canonicalEndpoint(endpoint)
    let pair = try read(endpoint)
    invalidateRefresh(key)
    try delete(endpoint)
    guard let pair else { return }
    _ = try await request(
      endpoint, action: "/api/auth/session/revoke",
      body: ["refreshToken": pair.refreshToken])
  }

  func clear(_ endpoint: String) throws {
    invalidateRefresh(canonicalEndpoint(endpoint))
    try delete(endpoint)
  }

  private func refresh(_ endpoint: String) async throws -> StoredAuthTokenPair {
    let key = canonicalEndpoint(endpoint)
    if let operation = refreshTasks[key] { return try await operation.task.value }
    let pendingPair = pendingPairs[key]
    let current = pendingPair == nil ? try read(endpoint) : nil
    if pendingPair == nil && current == nil { throw AuthError.tokenNotFound }
    let epoch = mutationEpochs[key, default: 0]
    let operationId = UUID()
    let task = Task {
      do {
        if let pendingPair {
          return try self.persistRotatedPair(pendingPair, endpoint: endpoint, key: key, epoch: epoch)
        }
        guard let current else { throw AuthError.tokenNotFound }
        let attemptId = current.refreshAttemptId ?? UUID().uuidString.lowercased()
        if current.refreshAttemptId == nil {
          guard !Task.isCancelled, self.mutationEpochs[key, default: 0] == epoch else {
            throw AuthOperationCancelled()
          }
          try self.write(endpoint, current.withRefreshAttemptId(attemptId))
          guard !Task.isCancelled, self.mutationEpochs[key, default: 0] == epoch else {
            throw AuthOperationCancelled()
          }
        }
        let data = try await self.request(
          endpoint, action: "/api/auth/session/refresh",
          body: ["refreshToken": current.refreshToken],
          extraHeaders: ["x-affine-refresh-attempt": attemptId])
        let response = try JSONDecoder().decode(AuthTokenResponse.self, from: data)
        let pair = try self.tokenPair(response)
        return try self.persistRotatedPair(pair, endpoint: endpoint, key: key, epoch: epoch)
      } catch let error as AuthServerError where error.permanentlyInvalidatesSession {
        if self.mutationEpochs[key, default: 0] == epoch {
          self.pendingPairs[key] = nil
          try? self.delete(endpoint)
        }
        throw error
      }
    }
    refreshTasks[key] = AuthRefreshOperation(id: operationId, task: task)
    defer {
      if refreshTasks[key]?.id == operationId {
        refreshTasks[key] = nil
      }
    }
    return try await task.value
  }

  private func persistRotatedPair(
    _ pair: StoredAuthTokenPair,
    endpoint: String,
    key: String,
    epoch: UInt
  ) throws -> StoredAuthTokenPair {
    guard !Task.isCancelled, mutationEpochs[key, default: 0] == epoch else {
      throw AuthOperationCancelled()
    }
    pendingPairs[key] = pair
    try write(endpoint, pair)
    guard !Task.isCancelled, mutationEpochs[key, default: 0] == epoch else {
      throw AuthOperationCancelled()
    }
    if pendingPairs[key] == pair {
      pendingPairs[key] = nil
    }
    return pair
  }

  private func invalidateRefresh(_ key: String) {
    mutationEpochs[key, default: 0] &+= 1
    refreshTasks[key]?.task.cancel()
    refreshTasks[key] = nil
    pendingPairs[key] = nil
  }

  private func tokenPair(_ response: AuthTokenResponse) throws -> StoredAuthTokenPair {
    guard response.tokenType == "Bearer", !response.accessToken.isEmpty,
      !response.refreshToken.isEmpty, (1...86_400).contains(response.expiresIn),
      parseAuthISO8601Date(response.refreshExpiresAt) != nil,
      parseAuthISO8601Date(response.session.absoluteExpiresAt) != nil
    else {
      throw AuthError.invalidTokenResponse
    }
    return StoredAuthTokenPair(
      version: 1,
      tokenType: response.tokenType,
      accessToken: response.accessToken,
      accessExpiresAt: Date().addingTimeInterval(TimeInterval(response.expiresIn)),
      refreshToken: response.refreshToken,
      refreshAttemptId: nil,
      refreshExpiresAt: response.refreshExpiresAt,
      session: response.session)
  }

  private func request(
    _ endpoint: String,
    action: String,
    body: [String: String],
    extraHeaders: [String: String] = [:]
  ) async throws -> Data {
    guard let url = URL(string: "\(canonicalEndpoint(endpoint))\(action)") else {
      throw AuthError.invalidEndpoint
    }
    var headers = [
      "Content-Type": "application/json",
      "x-affine-client-kind": "native",
      "x-affine-version": clientVersion(),
    ]
    for (key, value) in extraHeaders {
      headers[key] = value
    }
    let encodedBody = try JSONEncoder().encode(body)
    let maxAttempts = (retryDelaysNanoseconds?.count ?? 2) + 1
    for attempt in 0..<maxAttempts {
      do {
        let (data, response) = try await transport.post(url, headers: headers, body: encodedBody)
        if response.statusCode < 400 { return data }
        let error = authServerError(data, statusCode: response.statusCode)
        guard response.statusCode >= 500, attempt < maxAttempts - 1 else { throw error }
      } catch let error as AuthServerError {
        if error.statusCode < 500 || attempt == maxAttempts - 1 { throw error }
      } catch {
        if Task.isCancelled { throw AuthOperationCancelled() }
        if attempt == maxAttempts - 1 { throw error }
      }
      let delay =
        retryDelaysNanoseconds?[attempt]
        ?? UInt64((200 * (1 << attempt)) + Int.random(in: 0...150)) * 1_000_000
      if delay > 0 {
        try await Task.sleep(nanoseconds: delay)
      }
    }
    throw AuthError.internalError
  }

  private func canonicalEndpoint(_ endpoint: String) -> String {
    guard let url = URL(string: endpoint), let scheme = url.scheme, let host = url.host else {
      return endpoint
    }
    let normalizedScheme = scheme.lowercased()
    let defaultPort = normalizedScheme == "http" ? 80 : normalizedScheme == "https" ? 443 : nil
    let port = url.port.flatMap { $0 == defaultPort ? nil : ":\($0)" } ?? ""
    return "\(normalizedScheme)://\(host.lowercased())\(port)"
  }

  private func read(_ endpoint: String) throws -> StoredAuthTokenPair? {
    guard let data = try credentialStore.read(canonicalEndpoint(endpoint)) else { return nil }
    guard let pair = try? JSONDecoder().decode(StoredAuthTokenPair.self, from: data),
      pair.version == 1, pair.tokenType == "Bearer", !pair.accessToken.isEmpty,
      !pair.refreshToken.isEmpty, pair.accessExpiresAt.timeIntervalSince1970.isFinite,
      pair.refreshAttemptId.map({ UUID(uuidString: $0) != nil }) ?? true,
      parseAuthISO8601Date(pair.refreshExpiresAt) != nil,
      parseAuthISO8601Date(pair.session.absoluteExpiresAt) != nil
    else {
      try delete(endpoint)
      return nil
    }
    return pair
  }

  private func write(_ endpoint: String, _ pair: StoredAuthTokenPair) throws {
    let data = try JSONEncoder().encode(pair)
    try credentialStore.write(canonicalEndpoint(endpoint), data: data)
  }

  private func delete(_ endpoint: String) throws {
    try credentialStore.delete(canonicalEndpoint(endpoint))
  }
}
