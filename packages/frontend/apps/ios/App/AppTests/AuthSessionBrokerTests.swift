import Foundation
import XCTest

private final class InMemoryCredentialStore: AuthCredentialStore, @unchecked Sendable {
  private let lock = NSLock()
  private var items: [String: Data] = [:]
  var failNextWrites = 0

  func read(_ endpoint: String) throws -> Data? {
    lock.lock()
    defer { lock.unlock() }
    return items[endpoint]
  }

  func write(_ endpoint: String, data: Data) throws {
    lock.lock()
    defer { lock.unlock() }
    if failNextWrites > 0 {
      failNextWrites -= 1
      throw AuthError.credentialStoreUnavailable
    }
    items[endpoint] = data
  }

  func delete(_ endpoint: String) throws {
    lock.lock()
    defer { lock.unlock() }
    items.removeValue(forKey: endpoint)
  }

  func rawData(_ endpoint: String) -> Data? {
    lock.lock()
    defer { lock.unlock() }
    return items[endpoint]
  }
}

private final class RecordingRefreshServer: AuthRefreshTransport, @unchecked Sendable {
  struct RecordedRequest {
    let url: URL
    let headers: [String: String]
    let refreshToken: String?
  }

  private let lock = NSLock()
  private var activeRefreshToken: String
  private var consumedRefreshToken: String?
  private var consumedAttemptId: String?
  private var rotatedResponse: AuthTokenResponse?
  private var revoked = false
  private var dropNextSuccessResponse = false
  private var scriptedResponses: [@Sendable (URL, [String: String], Data) throws -> (Data, HTTPURLResponse)] = []
  private(set) var requests: [RecordedRequest] = []

  init(initialRefreshToken: String, dropFirstResponse: Bool = false) {
    self.activeRefreshToken = initialRefreshToken
    self.dropNextSuccessResponse = dropFirstResponse
  }

  func enqueue(
    _ handler: @escaping @Sendable (URL, [String: String], Data) throws -> (Data, HTTPURLResponse)
  ) {
    lock.lock()
    scriptedResponses.append(handler)
    lock.unlock()
  }

  func post(_ url: URL, headers: [String: String], body: Data) async throws -> (
    Data, HTTPURLResponse
  ) {
    let json = (try? JSONSerialization.jsonObject(with: body) as? [String: String]) ?? [:]
    let token = json["refreshToken"]
    let attemptId = headers["x-affine-refresh-attempt"]

    lock.lock()
    requests.append(RecordedRequest(url: url, headers: headers, refreshToken: token))
    if !scriptedResponses.isEmpty {
      let handler = scriptedResponses.removeFirst()
      lock.unlock()
      return try handler(url, headers, body)
    }
    if revoked {
      lock.unlock()
      return Self.jsonResponse(url: url, statusCode: 401, body: ["code": "AUTH_SESSION_REVOKED"])
    }
    if token == activeRefreshToken {
      let next = Self.makeResponse(accessToken: "access-2", refreshToken: "refresh-2", expiresIn: 900)
      consumedRefreshToken = activeRefreshToken
      consumedAttemptId = attemptId
      activeRefreshToken = next.refreshToken
      rotatedResponse = next
      let shouldDrop = dropNextSuccessResponse
      dropNextSuccessResponse = false
      lock.unlock()
      if shouldDrop {
        throw URLError(.networkConnectionLost)
      }
      return try Self.tokenResponse(url: url, response: next)
    }
    if token == consumedRefreshToken {
      if let expected = consumedAttemptId, let provided = attemptId, expected == provided,
        let rotated = rotatedResponse
      {
        lock.unlock()
        return try Self.tokenResponse(url: url, response: rotated)
      }
      revoked = true
      lock.unlock()
      return Self.jsonResponse(url: url, statusCode: 401, body: ["code": "REFRESH_TOKEN_REUSED"])
    }
    lock.unlock()
    return Self.jsonResponse(url: url, statusCode: 401, body: ["code": "REFRESH_TOKEN_INVALID"])
  }

  static func makeResponse(
    accessToken: String,
    refreshToken: String,
    expiresIn: Int
  ) -> AuthTokenResponse {
    AuthTokenResponse(
      tokenType: "Bearer",
      accessToken: accessToken,
      expiresIn: expiresIn,
      refreshToken: refreshToken,
      refreshExpiresAt: "2030-01-01T00:00:00.000Z",
      session: AuthSessionInfo(
        id: "00000000-0000-4000-8000-000000000001",
        absoluteExpiresAt: "2031-01-01T00:00:00.000Z"))
  }

  static func tokenResponse(url: URL, response: AuthTokenResponse) throws -> (Data, HTTPURLResponse) {
    let data = try JSONEncoder().encode(response)
    let http = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!
    return (data, http)
  }

  static func jsonResponse(url: URL, statusCode: Int, body: [String: String]) -> (
    Data, HTTPURLResponse
  ) {
    let data = try! JSONSerialization.data(withJSONObject: body)
    let http = HTTPURLResponse(url: url, statusCode: statusCode, httpVersion: nil, headerFields: nil)!
    return (data, http)
  }
}

final class AuthSessionBrokerTests: XCTestCase {
  private let endpoint = "https://selfhosted.example"

  func testRefreshResponseLossRecoversAcrossRetryAndRestartWithPersistedAttemptId() async throws {
    let store = InMemoryCredentialStore()
    let server = RecordingRefreshServer(initialRefreshToken: "refresh-1", dropFirstResponse: true)
    let firstBroker = AuthSessionBroker(
      credentialStore: store,
      transport: server,
      clientVersion: { "0.27.4" },
      retryDelaysNanoseconds: [])
    _ = try await firstBroker.store(
      endpoint,
      response: RecordingRefreshServer.makeResponse(
        accessToken: "access-1", refreshToken: "refresh-1", expiresIn: 1))

    do {
      _ = try await firstBroker.refreshAccessToken(endpoint)
      XCTFail("Expected response loss error on initial refresh attempt")
    } catch {
      // Expected transient network drop after server committed rotation.
    }

    // Stored credential must remain intact after response loss.
    XCTAssertNotNil(store.rawData(endpoint))

    // Simulate app restart with a fresh broker instance reading persisted state.
    let restartedBroker = AuthSessionBroker(
      credentialStore: store,
      transport: server,
      clientVersion: { "0.27.4" },
      retryDelaysNanoseconds: [])
    let recovered = try await restartedBroker.refreshAccessToken(endpoint)

    XCTAssertEqual(recovered.accessToken, "access-2")
    XCTAssertEqual(recovered.refreshToken, "refresh-2")
    XCTAssertEqual(server.requests.count, 2)
    let firstAttempt = server.requests[0].headers["x-affine-refresh-attempt"]
    let secondAttempt = server.requests[1].headers["x-affine-refresh-attempt"]
    XCTAssertNotNil(firstAttempt)
    XCTAssertEqual(firstAttempt, secondAttempt)
    XCTAssertNotNil(UUID(uuidString: firstAttempt ?? ""))
  }

  func testTransientKeychainWriteFailureRetainsPendingRotationWithoutDuplicateRefresh() async throws {
    let store = InMemoryCredentialStore()
    let server = RecordingRefreshServer(initialRefreshToken: "refresh-1")
    let broker = AuthSessionBroker(
      credentialStore: store,
      transport: server,
      clientVersion: { "0.27.4" },
      retryDelaysNanoseconds: [])
    _ = try await broker.store(
      endpoint,
      response: RecordingRefreshServer.makeResponse(
        accessToken: "access-1", refreshToken: "refresh-1", expiresIn: 1))

    // Fail the post-refresh write (after attemptId persist if any).
    server.enqueue { url, _, _ in
      store.failNextWrites = 1
      return try RecordingRefreshServer.tokenResponse(
        url: url,
        response: RecordingRefreshServer.makeResponse(
          accessToken: "access-2", refreshToken: "refresh-2", expiresIn: 900))
    }

    do {
      _ = try await broker.refreshAccessToken(endpoint)
      XCTFail("Expected storage write failure")
    } catch {
      // Expected transient Keychain failure.
    }

    let recovered = try await broker.refreshAccessToken(endpoint)
    XCTAssertEqual(recovered.accessToken, "access-2")
    XCTAssertEqual(server.requests.count, 1)
  }

  func testTransientFailuresPreserveStoredCredential() async throws {
    let cases: [(String, @Sendable (URL, [String: String], Data) throws -> (Data, HTTPURLResponse))] = [
      ("network_offline", { _, _, _ in throw URLError(.notConnectedToInternet) }),
      ("service_unavailable", { url, _, _ in
        RecordingRefreshServer.jsonResponse(url: url, statusCode: 503, body: [:])
      }),
      ("rate_limited", { url, _, _ in
        RecordingRefreshServer.jsonResponse(
          url: url, statusCode: 429, body: ["code": "TOO_MANY_REQUESTS"])
      }),
      ("unknown_401", { url, _, _ in
        RecordingRefreshServer.jsonResponse(
          url: url, statusCode: 401, body: ["code": "UNKNOWN_PROXY_ERROR"])
      }),
    ]

    for (name, handler) in cases {
      let store = InMemoryCredentialStore()
      let server = RecordingRefreshServer(initialRefreshToken: "refresh-1")
      let broker = AuthSessionBroker(
        credentialStore: store,
        transport: server,
        clientVersion: { "0.27.4" },
        retryDelaysNanoseconds: [])
      _ = try await broker.store(
        endpoint,
        response: RecordingRefreshServer.makeResponse(
          accessToken: "access-1", refreshToken: "refresh-1", expiresIn: 900))
      server.enqueue(handler)

      do {
        _ = try await broker.refreshAccessToken(endpoint)
        XCTFail("Expected failure for case \(name)")
      } catch {
        // Expected transient error.
      }

      XCTAssertNotNil(store.rawData(endpoint), "Credential deleted for transient case \(name)")
      let cached = try await broker.validAccessToken(endpoint, minValidity: 0)
      XCTAssertEqual(cached?.accessToken, "access-1", "Cached access token lost for case \(name)")
    }
  }

  func testPermanentAuthErrorsClearStoredCredential() async throws {
    let permanentCodes = [
      "ACCESS_TOKEN_INVALID",
      "AUTH_SESSION_EXPIRED",
      "AUTH_SESSION_REVOKED",
      "REFRESH_TOKEN_INVALID",
      "REFRESH_TOKEN_REUSED",
      "UNSUPPORTED_CLIENT_VERSION",
    ]

    for code in permanentCodes {
      let store = InMemoryCredentialStore()
      let server = RecordingRefreshServer(initialRefreshToken: "refresh-1")
      let broker = AuthSessionBroker(
        credentialStore: store,
        transport: server,
        clientVersion: { "0.27.4" },
        retryDelaysNanoseconds: [])
      _ = try await broker.store(
        endpoint,
        response: RecordingRefreshServer.makeResponse(
          accessToken: "access-1", refreshToken: "refresh-1", expiresIn: 1))
      server.enqueue { url, _, _ in
        RecordingRefreshServer.jsonResponse(url: url, statusCode: 401, body: ["code": code])
      }

      do {
        _ = try await broker.refreshAccessToken(endpoint)
        XCTFail("Expected permanent error \(code)")
      } catch {
        // Expected permanent error.
      }

      XCTAssertNil(store.rawData(endpoint), "Credential not cleared for permanent error \(code)")
    }
  }

  func testRefreshAttemptIdIsClearedAfterRotationAndLegacyRecordsDecode() async throws {
    let store = InMemoryCredentialStore()
    let legacyJson = """
      {
        "version": 1,
        "tokenType": "Bearer",
        "accessToken": "legacy-access",
        "accessExpiresAt": 0,
        "refreshToken": "refresh-1",
        "refreshExpiresAt": "2030-01-01T00:00:00.000Z",
        "session": {
          "id": "00000000-0000-4000-8000-000000000001",
          "absoluteExpiresAt": "2031-01-01T00:00:00.000Z"
        }
      }
      """
    try store.write(endpoint, data: Data(legacyJson.utf8))
    let server = RecordingRefreshServer(initialRefreshToken: "refresh-1")
    let broker = AuthSessionBroker(
      credentialStore: store,
      transport: server,
      clientVersion: { "0.27.4" },
      retryDelaysNanoseconds: [])

    let rotated = try await broker.refreshAccessToken(endpoint)
    XCTAssertEqual(rotated.accessToken, "access-2")
    XCTAssertNil(rotated.refreshAttemptId)
    let storedData = try XCTUnwrap(store.rawData(endpoint))
    let storedPair = try JSONDecoder().decode(StoredAuthTokenPair.self, from: storedData)
    XCTAssertNil(storedPair.refreshAttemptId)
  }

  func testAuthPluginErrorCodeMapping() {
    let cases: [(Error, String)] = [
      (
        AuthServerError(code: "AUTH_SESSION_REVOKED", statusCode: 401, message: "revoked"),
        "AUTH_SESSION_REVOKED"
      ),
      (
        AuthServerError(code: "REFRESH_TOKEN_REUSED", statusCode: 401, message: "reused"),
        "REFRESH_TOKEN_REUSED"
      ),
      (
        AuthServerError(code: nil, statusCode: 429, message: "rate limited"),
        "TOO_MANY_REQUESTS"
      ),
      (
        AuthServerError(code: "UNKNOWN_PROXY_ERROR", statusCode: 401, message: "proxy"),
        "AUTH_SESSION_TEMPORARILY_UNAVAILABLE"
      ),
      (AuthOperationCancelled(), "AUTH_OPERATION_CANCELLED"),
      (AuthError.tokenNotFound, "AUTH_SESSION_EMPTY"),
      (URLError(.notConnectedToInternet), "AUTH_SESSION_TEMPORARILY_UNAVAILABLE"),
    ]

    for (error, expected) in cases {
      XCTAssertEqual(authPluginErrorCode(for: error), expected)
    }
  }
}
