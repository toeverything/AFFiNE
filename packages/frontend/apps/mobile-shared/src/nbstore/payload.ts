import { base64ToUint8Array } from '@affine/core/modules/workspace-engine';
import { Capacitor } from '@capacitor/core';

export const MOBILE_BLOB_FILE_PREFIX = '__AFFINE_BLOB_FILE__:';
export const MOBILE_PAYLOAD_INLINE_THRESHOLD_BYTES = 1024 * 1024;
const MOBILE_PAYLOAD_CACHE_DIR = 'nbstore-blob-cache';
const MOBILE_PAYLOAD_BUCKET_PATTERN = /^[0-9a-f]{16}$/;
const MOBILE_PAYLOAD_FILE_PATTERN = /^[0-9a-f]{16}\.blob$/;
const MOBILE_PAYLOAD_PARENT_DIRS = new Set(['cache', 'Caches', 'T', 'tmp']);
const MOBILE_ANDROID_PACKAGE_PATTERN =
  /^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$/;
const MOBILE_UUID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const IOS_SIMULATOR_DEVICE_SETS: readonly (readonly string[])[] = [
  ['CoreSimulator', 'Devices'],
  ['XCTestDevices'],
  ['Xcode', 'UserData', 'Previews', 'Simulator Devices'],
];

function isIosSimulatorContainer(containerParts: string[]): boolean {
  if (
    containerParts.length < 11 ||
    containerParts[0] !== 'Users' ||
    !containerParts[1] ||
    containerParts[2] !== 'Library' ||
    containerParts[3] !== 'Developer'
  ) {
    return false;
  }

  const deviceId = containerParts.at(-6);
  const containerId = containerParts.at(-1);
  if (
    !deviceId ||
    !containerId ||
    !MOBILE_UUID_PATTERN.test(deviceId) ||
    containerParts.at(-5) !== 'data' ||
    containerParts.at(-4) !== 'Containers' ||
    containerParts.at(-3) !== 'Data' ||
    containerParts.at(-2) !== 'Application' ||
    !MOBILE_UUID_PATTERN.test(containerId)
  ) {
    return false;
  }

  const deviceSet = containerParts.slice(4, -6);
  return IOS_SIMULATOR_DEVICE_SETS.some(
    expected =>
      expected.length === deviceSet.length &&
      expected.every((segment, index) => deviceSet[index] === segment)
  );
}

function normalizeTokenFilePath(rawPath: string): string {
  const trimmedPath = rawPath.trim();
  if (!trimmedPath) {
    throw new Error('Invalid mobile payload token: empty file path');
  }

  return trimmedPath.startsWith('file://')
    ? trimmedPath
    : `file://${trimmedPath}`;
}

function assertMobileCachePath(fileUrl: string): void {
  let pathname: string;
  try {
    const parsedUrl = new URL(fileUrl);
    if (parsedUrl.protocol !== 'file:') {
      throw new Error('unexpected protocol');
    }
    pathname = parsedUrl.pathname;
  } catch {
    throw new Error('Invalid mobile payload token: malformed file URL');
  }

  let decodedSegments: string[];
  try {
    decodedSegments = pathname
      .split('/')
      .filter(Boolean)
      .map(segment => {
        const decoded = decodeURIComponent(segment);
        if (
          !decoded ||
          decoded === '.' ||
          decoded === '..' ||
          decoded.includes('/') ||
          decoded.includes('\\')
        ) {
          throw new Error('path traversal');
        }
        return decoded;
      });
  } catch {
    throw new Error(
      `Refusing to read mobile payload outside cache dir: ${fileUrl}`
    );
  }

  const fileName = decodedSegments.at(-1);
  const bucket = decodedSegments.at(-2);
  const cacheDir = decodedSegments.at(-3);
  const parentDir = decodedSegments.at(-4);
  const cacheParent = decodedSegments.at(-5);

  if (
    !fileName ||
    !bucket ||
    !cacheDir ||
    !parentDir ||
    cacheDir !== MOBILE_PAYLOAD_CACHE_DIR ||
    !MOBILE_PAYLOAD_BUCKET_PATTERN.test(bucket) ||
    !MOBILE_PAYLOAD_FILE_PATTERN.test(fileName) ||
    !MOBILE_PAYLOAD_PARENT_DIRS.has(parentDir) ||
    !isAllowedCacheParent(decodedSegments, parentDir, cacheParent)
  ) {
    throw new Error(
      `Refusing to read mobile payload outside cache dir: ${fileUrl}`
    );
  }
}

function isAllowedCacheParent(
  parts: string[],
  parentDir: string,
  cacheParent: string | undefined
): boolean {
  if (parentDir === 'Caches') {
    return (
      cacheParent === 'Library' &&
      (['var', 'private'].includes(parts[0]) ||
        isIosSimulatorContainer(parts.slice(0, -5)))
    );
  }

  if (parentDir === 'cache') {
    if (parts[0] !== 'data' || !cacheParent) {
      return false;
    }
    if (!MOBILE_ANDROID_PACKAGE_PATTERN.test(cacheParent)) {
      return false;
    }

    if (parts[1] === 'data') {
      return true;
    }
    if (parts[1] === 'user') {
      return !!parts[2] && /^[0-9]+$/.test(parts[2]);
    }
    return false;
  }

  if (parentDir === 'tmp') {
    return (
      parts[0] === 'tmp' ||
      (parts[0] === 'private' && parts[1] === 'var' && parts[2] === 'tmp') ||
      isIosSimulatorContainer(parts.slice(0, -4))
    );
  }

  if (parentDir === 'T') {
    return parts[0] === 'var' && parts[1] === 'folders';
  }

  return false;
}

async function readTokenPayload(filePath: string): Promise<Uint8Array> {
  const response = await fetch(Capacitor.convertFileSrc(filePath));
  if (!response.ok) {
    throw new Error(
      `Failed to read mobile payload file: ${filePath} (status ${response.status})`
    );
  }

  return new Uint8Array(await response.arrayBuffer());
}

export interface DecodePayloadOptions {
  onTokenReadFailure?: (error: Error) => Promise<string | null | undefined>;
}

export async function decodePayload(
  data: string,
  prefix: string,
  options?: DecodePayloadOptions
): Promise<Uint8Array> {
  if (!data.startsWith(prefix)) {
    return base64ToUint8Array(data);
  }

  const normalizedPath = normalizeTokenFilePath(data.slice(prefix.length));
  assertMobileCachePath(normalizedPath);

  try {
    return await readTokenPayload(normalizedPath);
  } catch (error) {
    const reloadPayload = options?.onTokenReadFailure;
    if (!reloadPayload) {
      throw error;
    }

    const refreshedPayload = await reloadPayload(
      error instanceof Error ? error : new Error(String(error))
    );
    if (!refreshedPayload) {
      throw error;
    }

    return decodePayload(refreshedPayload, prefix);
  }
}
