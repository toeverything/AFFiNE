import AffineGraphQL
import Capacitor
import Foundation
import UIKit

public class AuthPlugin: CAPPlugin, CAPBridgedPlugin {
  public let identifier = "AuthPlugin"
  public let jsName = "Auth"
  public let pluginMethods: [CAPPluginMethod] = [
    CAPPluginMethod(name: "showNativeSignIn", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "signInMagicLink", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "signInOauth", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "signInOpenApp", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "signInPassword", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "signOut", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "getValidAccessToken", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "refreshAccessToken", returnType: CAPPluginReturnPromise),
    CAPPluginMethod(name: "clearEndpointSession", returnType: CAPPluginReturnPromise),
  ]

  private let broker = AuthSessionBroker(clientVersion: { AppConfigManager.getAffineVersion() })
  private let authCookieNames = Set(["affine_session", "affine_user_id", "affine_csrf_token"])
  private var isNativeSignInPresented = false

  @objc public func showNativeSignIn(_ call: CAPPluginCall) {
    Task { @MainActor [weak self] in
      guard let self else {
        call.reject("Failed to show native sign-in")
        return
      }

      do {
        let webView = try self.webView.get("AFFiNE is still loading. Please try again in a moment.")
        if self.isNativeSignInPresented {
          call.resolve(["success": false])
          return
        }

        self.isNativeSignInPresented = true
        defer { self.isNativeSignInPresented = false }

        let isSignedIn = try await PaywallAuthGuard.ensureSignedIn(using: webView)
        call.resolve(["success": isSignedIn])
      } catch {
        call.reject("Failed to show native sign-in", nil, error)
      }
    }
  }

  private func canonicalEndpoint(_ endpoint: String) -> String {
    guard let url = URL(string: endpoint), let scheme = url.scheme, let host = url.host else {
      return endpoint
    }

    let normalizedScheme = scheme.lowercased()
    let normalizedHost = host.lowercased()
    let defaultPort: Int?
    if normalizedScheme == "http" {
      defaultPort = 80
    } else if normalizedScheme == "https" {
      defaultPort = 443
    } else {
      defaultPort = nil
    }
    let port = url.port.flatMap { $0 == defaultPort ? nil : ":\($0)" } ?? ""
    return "\(normalizedScheme)://\(normalizedHost)\(port)"
  }

  @objc public func getValidAccessToken(_ call: CAPPluginCall) {
    Task {
      do {
        let endpoint = try call.getStringEnsure("endpoint")
        let pair = try await broker.validAccessToken(endpoint)
        if let pair {
          AuthAccessTokenCache.shared.set(
            pair.accessToken, expiresAt: pair.accessExpiresAt, for: endpoint)
        }
        call.resolve(["token": pair?.accessToken ?? NSNull()])
      } catch {
        call.reject("Failed to get access token, \(error)", authPluginErrorCode(for: error), error)
      }
    }
  }

  @objc public func clearEndpointSession(_ call: CAPPluginCall) {
    Task {
      do {
        let endpoint = try call.getStringEnsure("endpoint")
        try await broker.clear(endpoint)
        AuthAccessTokenCache.shared.remove(for: endpoint)
        call.resolve(["ok": true])
      } catch {
        call.reject("Failed to clear auth session, \(error)", authPluginErrorCode(for: error), error)
      }
    }
  }

  @objc public func refreshAccessToken(_ call: CAPPluginCall) {
    Task {
      do {
        let endpoint = try call.getStringEnsure("endpoint")
        let pair = try await broker.refreshAccessToken(endpoint)
        AuthAccessTokenCache.shared.set(
          pair.accessToken, expiresAt: pair.accessExpiresAt, for: endpoint)
        call.resolve(["token": pair.accessToken])
      } catch {
        call.reject(
          "Failed to refresh access token, \(error)", authPluginErrorCode(for: error), error)
      }
    }
  }

  @objc public func signInMagicLink(_ call: CAPPluginCall) {
    Task {
      do {
        let endpoint = try call.getStringEnsure("endpoint")
        let email = try call.getStringEnsure("email")
        let token = try call.getStringEnsure("token")
        let clientNonce = call.getString("clientNonce")

        let (data, response) = try await self.fetch(
          endpoint, method: "POST", action: "/api/auth/magic-link",
          headers: [
            "x-affine-client-kind": "native"
          ], body: ["email": email, "token": token, "client_nonce": clientNonce])

        if response.statusCode >= 400 {
          throw authServerError(data, statusCode: response.statusCode)
        }

        try await self.exchangeSession(endpoint, data)
        call.resolve(["ok": true])
      } catch {
        call.reject("Failed to sign in, \(error)", authPluginErrorCode(for: error), error)
      }
    }
  }

  @objc public func signInOauth(_ call: CAPPluginCall) {
    Task {
      do {
        let endpoint = try call.getStringEnsure("endpoint")
        let code = try call.getStringEnsure("code")
        let state = try call.getStringEnsure("state")
        let clientNonce = call.getString("clientNonce")

        let (data, response) = try await self.fetch(
          endpoint, method: "POST", action: "/api/oauth/callback",
          headers: [
            "x-affine-client-kind": "native"
          ], body: ["code": code, "state": state, "client_nonce": clientNonce])

        if response.statusCode >= 400 {
          throw authServerError(data, statusCode: response.statusCode)
        }

        try await self.exchangeSession(endpoint, data)
        call.resolve(["ok": true])
      } catch {
        call.reject("Failed to sign in, \(error)", authPluginErrorCode(for: error), error)
      }
    }
  }

  @objc public func signInPassword(_ call: CAPPluginCall) {
    Task {
      do {
        let endpoint = try call.getStringEnsure("endpoint")
        let email = try call.getStringEnsure("email")
        let password = try call.getStringEnsure("password")
        let verifyToken = call.getString("verifyToken")
        let challenge = call.getString("challenge")

        let (data, response) = try await self.fetch(
          endpoint, method: "POST", action: "/api/auth/sign-in",
          headers: [
            "x-affine-client-kind": "native",
            "x-captcha-token": verifyToken,
            "x-captcha-challenge": challenge,
            "x-captcha-provider": verifyToken == nil
              ? nil : (challenge == nil ? "turnstile" : "hashcash"),
          ], body: ["email": email, "password": password])

        if response.statusCode >= 400 {
          throw authServerError(data, statusCode: response.statusCode)
        }

        try await self.exchangeSession(endpoint, data)
        call.resolve(["ok": true])
      } catch {
        call.reject("Failed to sign in, \(error)", authPluginErrorCode(for: error), error)
      }
    }
  }

  @objc public func signInOpenApp(_ call: CAPPluginCall) {
    Task {
      do {
        let endpoint = try call.getStringEnsure("endpoint")
        let code = try call.getStringEnsure("code")

        let (data, response) = try await self.fetch(
          endpoint, method: "POST", action: "/api/auth/open-app/sign-in",
          headers: [
            "x-affine-client-kind": "native"
          ], body: ["code": code])

        if response.statusCode >= 400 {
          throw authServerError(data, statusCode: response.statusCode)
        }

        try await self.exchangeSession(endpoint, data)
        call.resolve(["ok": true])
      } catch {
        call.reject("Failed to sign in, \(error)", authPluginErrorCode(for: error), error)
      }
    }
  }

  @objc public func signOut(_ call: CAPPluginCall) {
    Task {
      do {
        let endpoint = try call.getStringEnsure("endpoint")
        try await broker.signOut(endpoint)
        AuthAccessTokenCache.shared.remove(for: endpoint)
        self.clearAuthCookies(endpoint)
        call.resolve(["ok": true])
      } catch {
        call.reject("Failed to sign out, \(error)", authPluginErrorCode(for: error), error)
      }
    }
  }

  private func exchangeCodeFromResponse(_ data: Data) throws -> String {
    guard let json = try JSONSerialization.jsonObject(with: data) as? [String: Any],
      let code = json["exchangeCode"] as? String
    else {
      throw AuthError.exchangeCodeNotFound
    }

    return code
  }

  private func exchangeSession(_ endpoint: String, _ signInData: Data) async throws {
    let code = try exchangeCodeFromResponse(signInData)
    let (data, response) = try await self.fetch(
      endpoint, method: "POST", action: "/api/auth/session/exchange",
      headers: [
        "x-affine-client-kind": "native"
      ],
      body: [
        "code": code,
        "installationId": self.installationId(),
        "platform": "ios",
        "deviceName": UIDevice.current.name,
      ])

    if response.statusCode >= 400 {
      throw authServerError(data, statusCode: response.statusCode)
    }

    let pair = try await broker.store(
      endpoint, response: JSONDecoder().decode(AuthTokenResponse.self, from: data))
    AuthAccessTokenCache.shared.set(
      pair.accessToken, expiresAt: pair.accessExpiresAt, for: endpoint)
    self.clearAuthCookies(endpoint)
  }

  private func installationId() -> String {
    let key = "app.affine.pro.auth-installation-id"
    if let value = UserDefaults.standard.string(forKey: key) { return value }
    let value = UUID().uuidString
    UserDefaults.standard.set(value, forKey: key)
    return value
  }

  private func clearAuthCookies(_ endpoint: String) {
    guard let url = URL(string: endpoint), let host = url.host else {
      return
    }
    let normalizedHost = host.lowercased()

    HTTPCookieStorage.shared.cookies?.forEach { cookie in
      let domain = cookie.domain.lowercased().trimmingCharacters(
        in: CharacterSet(charactersIn: "."))
      let domainMatches = normalizedHost == domain || normalizedHost.hasSuffix(".\(domain)")
      if domainMatches && authCookieNames.contains(cookie.name) {
        HTTPCookieStorage.shared.deleteCookie(cookie)
      }
    }
  }

  private func fetch(
    _ endpoint: String, method: String, action: String, headers: [String: String?], body: Encodable?
  ) async throws -> (Data, HTTPURLResponse) {
    guard let targetUrl = URL(string: "\(endpoint)\(action)") else {
      throw AuthError.invalidEndpoint
    }

    var request = URLRequest(url: targetUrl)
    request.httpMethod = method
    request.httpShouldHandleCookies = false
    for (key, value) in headers {
      request.setValue(value, forHTTPHeaderField: key)
    }
    if body != nil {
      request.setValue("application/json", forHTTPHeaderField: "Content-Type")
      request.httpBody = try JSONEncoder().encode(body!)
    }
    request.setValue(AppConfigManager.getAffineVersion(), forHTTPHeaderField: "x-affine-version")
    request.timeoutInterval = 10  // time out 10s

    let (data, response) = try await URLSession.shared.data(for: request)
    guard let httpResponse = response as? HTTPURLResponse else {
      throw AuthError.internalError
    }
    return (data, httpResponse)
  }
}
