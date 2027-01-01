import { decodeHTMLAttribute } from 'entities';

export * from './headers';
export * from './url';

export function getDecodedAttribute(
  element: { getAttribute(name: string): string | null },
  name: string
) {
  const value = element.getAttribute(name);
  return value && decodeHTMLAttribute(value);
}

export function parseJson<T>(data: string): T | null {
  try {
    if (data && typeof data === 'object') return data;
    return JSON.parse(data);
  } catch {
    return null;
  }
}
