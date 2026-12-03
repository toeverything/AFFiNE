export function canonicalAuthEndpoint(endpoint: string) {
  try {
    const url = new URL(endpoint);
    return url.protocol === 'http:' || url.protocol === 'https:'
      ? url.origin
      : endpoint;
  } catch {
    return endpoint;
  }
}

const permanentAuthErrorCodes = new Set([
  'ACCESS_TOKEN_INVALID',
  'AUTH_SESSION_EMPTY',
  'AUTH_SESSION_EXPIRED',
  'AUTH_SESSION_REVOKED',
  'REFRESH_TOKEN_INVALID',
  'REFRESH_TOKEN_REUSED',
  'UNSUPPORTED_CLIENT_VERSION',
]);

export function shouldRefreshAccessToken(code: unknown) {
  return code === 'ACCESS_TOKEN_EXPIRED' || code === 'ACCESS_TOKEN_INVALID';
}

export function shouldClearAuthSession(code: unknown) {
  return code === 'AUTH_SESSION_REVOKED' || code === 'AUTH_SESSION_EXPIRED';
}

export function isTerminalAuthError(error: unknown) {
  const code =
    typeof error === 'object' && error && 'code' in error ? error.code : null;
  return typeof code === 'string' && permanentAuthErrorCodes.has(code);
}
