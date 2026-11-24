import Foundation

/// Zero-CocoaPods Onboarding + Native Sign-In narrow bridge.
///
/// Enforces the two-stage sign-in state machine in Rust without issuing network requests directly:
/// 1. Stage 1 (`pending_exchange`): validates CSRF `state` (OAuth deep-link callback) or compact
///    3-segment JWS (Sign in with Apple) in Rust without prematurely marking sign-in completed.
/// 2. Stage 2 (`completed` / `sign_in_choice`): records the verified session subject via
///    `confirmSessionExchange` or resets on error via `failSessionExchange`.
@MainActor
final class OnboardingSignInBridge {
  /// Begins OAuth flow with CSRF state registered in Rust (`authenticating`).
  func beginOAuth(host: OpaquePointer, csrfState: String) -> Bool {
    csrfState.withCString { affine_ios_island_onboarding_begin_oauth(host, $0) }
  }

  /// Stage 1: handles `affine://auth/callback?code=...&state=...` deep link, verifies CSRF state in
  /// Rust, and transitions into `pending_exchange` without marking sign-in completed prematurely.
  func handleOAuthCallbackUrl(_ url: URL, host: OpaquePointer) -> Bool {
    guard
      let components = URLComponents(url: url, resolvingAgainstBaseURL: false),
      let items = components.queryItems,
      let code = items.first(where: { $0.name == "code" })?.value,
      let state = items.first(where: { $0.name == "state" })?.value
    else {
      return false
    }
    return code.withCString { cCode in
      state.withCString { cState in
        affine_ios_island_onboarding_complete_oauth(host, cCode, cState)
      }
    }
  }

  /// Records a verified Apple Sign-In credential into `pending_exchange` awaiting session confirmation.
  func completeAppleCredential(
    host: OpaquePointer,
    userIdentifier: String,
    identityTokenJws: String
  ) -> Bool {
    userIdentifier.withCString { cUid in
      identityTokenJws.withCString { cJws in
        affine_ios_island_onboarding_complete_apple(host, cUid, cJws)
      }
    }
  }

  /// Finalizes session exchange with the verified user `subject` (`completed`).
  func confirmSessionExchange(host: OpaquePointer, subject: String) -> Bool {
    subject.withCString { affine_ios_island_onboarding_confirm_session(host, $0) }
  }

  /// Marks session exchange as failed (`sign_in_choice`) so the user can retry.
  func failSessionExchange(host: OpaquePointer, reason: String) -> Bool {
    reason.withCString { affine_ios_island_onboarding_fail_session(host, $0) }
  }

  func stateJson(host: OpaquePointer) -> String {
    guard let ptr = affine_ios_island_onboarding_state_json(host) else {
      return "{}"
    }
    defer { affine_ios_string_free(ptr) }
    return String(cString: ptr)
  }
}
