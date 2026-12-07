import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const { mockBase64ToUint8Array, mockConvertFileSrc } = vi.hoisted(() => ({
  mockBase64ToUint8Array: vi.fn((data: string) =>
    Uint8Array.from(data.split('').map(char => char.charCodeAt(0)))
  ),
  mockConvertFileSrc: vi.fn((path: string) => `capacitor://localhost${path}`),
}));

vi.mock('@affine/core/modules/workspace-engine', () => ({
  base64ToUint8Array: mockBase64ToUint8Array,
}));

vi.mock('@capacitor/core', () => ({
  Capacitor: {
    convertFileSrc: mockConvertFileSrc,
  },
}));

import { decodePayload, MOBILE_BLOB_FILE_PREFIX } from './payload';

describe('decodePayload', () => {
  const fetchMock = vi.fn<typeof fetch>();

  beforeEach(() => {
    fetchMock.mockReset();
    mockBase64ToUint8Array.mockClear();
    mockConvertFileSrc.mockClear();
    vi.stubGlobal('fetch', fetchMock);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('decodes inline base64 payloads without file IO', async () => {
    const decoded = await decodePayload('ZGF0YQ==', MOBILE_BLOB_FILE_PREFIX);
    expect(decoded).toEqual(Uint8Array.from([90, 71, 70, 48, 89, 81, 61, 61]));
    expect(mockBase64ToUint8Array).toHaveBeenCalledWith('ZGF0YQ==');
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it.each([
    [
      'iOS device',
      '/var/mobile/Containers/Data/Application/abc/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
      Uint8Array.from([1, 2, 3, 4]),
    ],
    [
      'iOS device under /private',
      '/private/var/mobile/Containers/Data/Application/abc/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
      Uint8Array.from([2, 3, 4, 5]),
    ],
    [
      'iOS Simulator CoreSimulator',
      '/Users/alice/Library/Developer/CoreSimulator/Devices/11111111-1111-1111-1111-111111111111/data/Containers/Data/Application/22222222-2222-2222-2222-222222222222/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
      Uint8Array.from([5, 6, 7, 8]),
    ],
    [
      'iOS Simulator file URL with encoded space in user name',
      'file:///Users/Jane%20Doe/Library/Developer/CoreSimulator/Devices/11111111-1111-1111-1111-111111111111/data/Containers/Data/Application/22222222-2222-2222-2222-222222222222/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
      Uint8Array.from([6, 7, 8, 9]),
    ],
    [
      'iOS Simulator XCTestDevices',
      '/Users/alice/Library/Developer/XCTestDevices/11111111-1111-1111-1111-111111111111/data/Containers/Data/Application/22222222-2222-2222-2222-222222222222/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
      Uint8Array.from([7, 8, 9, 10]),
    ],
    [
      'iOS Simulator Xcode Previews',
      '/Users/alice/Library/Developer/Xcode/UserData/Previews/Simulator Devices/11111111-1111-1111-1111-111111111111/data/Containers/Data/Application/22222222-2222-2222-2222-222222222222/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
      Uint8Array.from([8, 9, 10, 11]),
    ],
    [
      'iOS Simulator tmp fallback',
      '/Users/alice/Library/Developer/CoreSimulator/Devices/11111111-1111-1111-1111-111111111111/data/Containers/Data/Application/22222222-2222-2222-2222-222222222222/tmp/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
      Uint8Array.from([9, 10, 11, 12]),
    ],
    [
      'Android',
      '/data/user/0/com.affine.app/cache/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
      Uint8Array.from([4, 3, 2, 1]),
    ],
  ])('reads valid %s cache file tokens', async (_label, path, expected) => {
    fetchMock.mockResolvedValue({
      ok: true,
      status: 200,
      arrayBuffer: async () => expected.buffer,
    } as Response);

    const decoded = await decodePayload(
      `${MOBILE_BLOB_FILE_PREFIX}${path}`,
      MOBILE_BLOB_FILE_PREFIX
    );

    const expectedFileUrl = path.startsWith('file://')
      ? path
      : `file://${path}`;
    expect(decoded).toEqual(expected);
    expect(mockConvertFileSrc).toHaveBeenCalledWith(expectedFileUrl);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it.each([
    [
      'suffix-only paths outside expected cache shape',
      '/attacker/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
    ],
    [
      'random cache roots',
      '/random/cache/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
    ],
    [
      'encoded traversal segments',
      '/var/mobile/Containers/Data/Application/abc/Library/Caches/nbstore-blob-cache/%2E%2E/fedcba9876543210.blob',
    ],
    [
      'arbitrary /Users cache paths outside simulator containers',
      '/Users/alice/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
    ],
    [
      'simulator paths with non-UUID device id',
      '/Users/alice/Library/Developer/CoreSimulator/Devices/not-a-uuid/data/Containers/Data/Application/22222222-2222-2222-2222-222222222222/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
    ],
    [
      'simulator paths with non-UUID container id',
      '/Users/alice/Library/Developer/CoreSimulator/Devices/11111111-1111-1111-1111-111111111111/data/Containers/Data/Application/not-a-uuid/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
    ],
    [
      'simulator paths with extra container nesting',
      '/Users/alice/Library/Developer/CoreSimulator/Devices/11111111-1111-1111-1111-111111111111/data/Containers/Data/Application/22222222-2222-2222-2222-222222222222/extra/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
    ],
    [
      'simulator paths under unknown Developer subdirectories',
      '/Users/alice/Library/Developer/Other/11111111-1111-1111-1111-111111111111/data/Containers/Data/Application/22222222-2222-2222-2222-222222222222/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
    ],
    [
      'simulator paths with encoded traversal in user segment',
      '/Users/%2E%2E/Library/Developer/CoreSimulator/Devices/11111111-1111-1111-1111-111111111111/data/Containers/Data/Application/22222222-2222-2222-2222-222222222222/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob',
    ],
  ])('rejects %s', async (_label, path) => {
    await expect(
      decodePayload(
        `${MOBILE_BLOB_FILE_PREFIX}${path}`,
        MOBILE_BLOB_FILE_PREFIX
      )
    ).rejects.toThrow('Refusing to read mobile payload outside cache dir');
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('retries once with refreshed payload when token read fails', async () => {
    const path =
      '/var/mobile/Containers/Data/Application/abc/Library/Caches/nbstore-blob-cache/0123456789abcdef/fedcba9876543210.blob';
    const payload = `${MOBILE_BLOB_FILE_PREFIX}${path}`;
    const expected = Uint8Array.from([9, 8, 7]);

    fetchMock
      .mockResolvedValueOnce({
        ok: false,
        status: 404,
      } as Response)
      .mockResolvedValueOnce({
        ok: true,
        status: 200,
        arrayBuffer: async () => expected.buffer,
      } as Response);

    const reloadedPayload = vi.fn(async () => payload);
    const decoded = await decodePayload(payload, MOBILE_BLOB_FILE_PREFIX, {
      onTokenReadFailure: reloadedPayload,
    });

    expect(decoded).toEqual(expected);
    expect(reloadedPayload).toHaveBeenCalledTimes(1);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });
});
