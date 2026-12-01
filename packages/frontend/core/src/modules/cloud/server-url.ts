export function normalizeServerBaseUrl(baseUrl: string) {
  return baseUrl.trim().replace(/\/+$/, '');
}
