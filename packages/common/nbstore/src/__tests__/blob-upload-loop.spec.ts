import { firstValueFrom } from 'rxjs';
import { expect, test, vi } from 'vitest';

import {
  BlobInvalidError,
  type BlobRecord,
  type BlobSyncStorage,
} from '../storage';
import { DummyBlobStorage } from '../storage/dummy/blob';
import { DummyBlobSyncStorage } from '../storage/dummy/blob-sync';
import { BlobSyncPeer } from '../sync/blob/peer';

test.each([
  { error: new BlobInvalidError('blob size mismatch'), permanent: true },
  { error: new BlobInvalidError('blob mime mismatch'), permanent: true },
  {
    error: new BlobInvalidError('storage key is deleted'),
    permanent: true,
    manual: true,
  },
  {
    error: new BlobInvalidError('storage key is not reusable'),
    permanent: true,
  },
  { error: new BlobInvalidError('Blob invalid'), permanent: true },
  {
    error: new BlobInvalidError('pending reservation: blob size mismatch'),
    permanent: false,
  },
  { error: new BlobInvalidError('Blob reservation changed'), permanent: false },
  { error: new Error('Network disconnected'), permanent: false },
])(
  'uploads other blobs and retries $error.message only when eligible',
  async ({ error, permanent, manual }) => {
    vi.useFakeTimers();
    const local = new DummyBlobStorage();
    const remote = new DummyBlobStorage();
    Object.defineProperty(remote, 'isReadonly', { value: false });
    const blob: BlobRecord = {
      key: 'conflict',
      mime: 'image/svg+xml',
      data: new Uint8Array([1, 2]),
    };
    const png: BlobRecord = {
      key: 'other',
      mime: 'image/png',
      data: new Uint8Array([3]),
    };
    vi.spyOn(local, 'get').mockImplementation(async key =>
      key === blob.key ? blob : png
    );
    vi.spyOn(local, 'list').mockResolvedValue(
      [blob, png].map(({ key, mime, data }) => ({
        key,
        mime,
        size: data.length,
      }))
    );
    let outage = true;
    const upload = vi.spyOn(remote, 'set').mockImplementation(async record => {
      if (record.key === blob.key && record.data[0] === 1 && outage)
        throw error;
    });
    const uploaded = new Map<string, Date | null>();
    const metadata: BlobSyncStorage = {
      ...new DummyBlobSyncStorage(),
      async setBlobUploadedAt(_peer, key, time) {
        uploaded.set(key, time);
      },
      async getBlobUploadedAt(_peer, key) {
        return uploaded.get(key) ?? null;
      },
    };
    const peer = new BlobSyncPeer('cloud', local, remote, metadata);
    const controller = new AbortController();
    const loop = peer.fullUploadLoop(controller.signal);
    const attempts = () =>
      upload.mock.calls
        .map(([record]) => record.key)
        .filter(key => key === blob.key).length;

    try {
      await vi.advanceTimersByTimeAsync(0);
      expect(attempts()).toBe(1);
      expect(uploaded.get(blob.key)).toBeNull();
      expect(uploaded.get(png.key)).toBeInstanceOf(Date);
      expect(await firstValueFrom(peer.blobPeerState$(blob.key))).toMatchObject(
        {
          needUpload: true,
          uploading: false,
          errorMessage: error.message,
        }
      );

      await vi.advanceTimersByTimeAsync(45_000);
      expect(attempts()).toBe(permanent ? 1 : 3);
      expect(uploaded.get(blob.key)).toBeNull();

      if (permanent && !manual) {
        // Keep the same size, MIME, and key to exercise the content check.
        blob.data = new Uint8Array([4, 2]);
      } else {
        outage = false;
      }
      if (manual) {
        await peer.uploadBlob(blob);
      } else {
        await vi.advanceTimersByTimeAsync(60_000);
      }
      expect(attempts()).toBe(permanent ? 2 : 4);
      expect(uploaded.get(blob.key)).toBeInstanceOf(Date);
      expect(await firstValueFrom(peer.blobPeerState$(blob.key))).toMatchObject(
        {
          needUpload: false,
          uploading: false,
          errorMessage: null,
        }
      );
      expect(
        upload.mock.calls.filter(([record]) => record.key === png.key)
      ).toHaveLength(1);
    } finally {
      controller.abort();
      await loop;
      vi.useRealTimers();
    }
  }
);
