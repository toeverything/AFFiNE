import type { Readable } from 'node:stream';

import { BlobQuotaExceeded, StorageQuotaExceeded } from '../error';
import { OneKB } from './unit';

export type CheckExceededResult =
  | {
      storageQuotaExceeded: boolean;
      blobQuotaExceeded: boolean;
    }
  | undefined;

export async function readBuffer(
  readable: Readable,
  checkExceeded: (recvSize: number) => CheckExceededResult
): Promise<Buffer> {
  const chunks: Uint8Array[] = [];
  let totalSize = 0;

  for await (const chunk of readable) {
    totalSize += chunk.length;
    const result = checkExceeded(totalSize);
    if (result?.blobQuotaExceeded) {
      throw new BlobQuotaExceeded();
    }
    if (result?.storageQuotaExceeded) {
      throw new StorageQuotaExceeded();
    }
    chunks.push(chunk);
  }

  const result = checkExceeded(totalSize);
  if (result?.blobQuotaExceeded) {
    throw new BlobQuotaExceeded();
  }
  if (result?.storageQuotaExceeded) {
    throw new StorageQuotaExceeded();
  }
  return Buffer.concat(chunks, totalSize);
}

export async function readBufferWithLimit(
  readable: Readable,
  limit: number = 500 * OneKB
): Promise<Buffer> {
  return readBuffer(readable, size =>
    size > limit
      ? { blobQuotaExceeded: true, storageQuotaExceeded: false }
      : undefined
  );
}

export async function readableToBuffer(readable: Readable) {
  const chunks: Buffer[] = [];
  for await (const chunk of readable) {
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}
