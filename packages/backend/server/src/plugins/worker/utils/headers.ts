import { IncomingHttpHeaders } from 'node:http';

import { fixUrl } from './url';

export type OriginRule = string | RegExp | ((origin: string) => boolean);
export type OriginRules = OriginRule | OriginRule[];

const DISALLOWED_ORIGIN_SCHEMES = new Set([
  'javascript:',
  'data:',
  'vbscript:',
  'blob:',
  'about:',
]);

function isString(s: OriginRule): s is string {
  return typeof s === 'string' || s instanceof String;
}

export function extractOrigin(input: string): string | null {
  try {
    const url = new URL(input);
    // URL.origin is the opaque "null" for non-special schemes such as
    // assets:// (desktop), capacitor:// (mobile) and file://. Build the origin
    // the way a browser serializes it in an Origin header.
    return url.origin === 'null' ? `${url.protocol}//${url.host}` : url.origin;
  } catch {
    return null;
  }
}

export function normalizeAllowedOrigin(input: string): string | null {
  const trimmed = input.trim();
  if (!trimmed) {
    return null;
  }

  if (/^[a-zA-Z][a-zA-Z\d+.-]*:\/\//.test(trimmed)) {
    try {
      const url = new URL(trimmed);
      if (DISALLOWED_ORIGIN_SCHEMES.has(url.protocol)) {
        return null;
      }
      return url.origin === 'null'
        ? `${url.protocol}//${url.host}`
        : url.origin;
    } catch {
      return null;
    }
  }

  return fixUrl(trimmed)?.origin ?? null;
}

export function isOriginAllowed(origin: string, allowedOrigin: OriginRules) {
  if (Array.isArray(allowedOrigin)) {
    for (const allowed of allowedOrigin) {
      if (isOriginAllowed(origin, allowed)) {
        return true;
      }
    }
    return false;
  } else if (isString(allowedOrigin)) {
    return origin === allowedOrigin;
  } else if (allowedOrigin instanceof RegExp) {
    return allowedOrigin.test(origin);
  }
  return allowedOrigin(origin);
}

export function isRefererAllowed(referer: string, allowedOrigin: OriginRules) {
  const origin = extractOrigin(referer);
  return origin ? isOriginAllowed(origin, allowedOrigin) : false;
}

const headerFilters = [/^Sec-/i, /^Accept/i, /^User-Agent$/i];
const headerExcludes = [/^Accept-Encoding$/i];

export function cloneHeader(source: IncomingHttpHeaders) {
  const headers: Record<string, string> = {};

  Object.entries(source).forEach(([key, value]) => {
    if (
      headerFilters.some(filter => filter.test(key)) &&
      !headerExcludes.some(filter => filter.test(key))
    ) {
      if (Array.isArray(value)) {
        headers[key] = value.join(',');
      } else if (value) {
        headers[key] = value;
      }
    }
  });

  return headers;
}

export function getCorsHeaders(origin?: string | null): {
  [key: string]: string;
} {
  if (origin) {
    return {
      'Access-Control-Allow-Origin': origin,
    };
  } else {
    return {};
  }
}
