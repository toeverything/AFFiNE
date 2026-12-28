import { UserFriendlyError } from '@affine/error';
import {
  abortBlobUploadMutation,
  BlobUploadMethod,
  completeBlobUploadMutation,
  createBlobUploadMutation,
  deleteBlobMutation,
  getBlobUploadPartUrlQuery,
  listBlobsQuery,
  releaseDeletedBlobsMutation,
  setBlobMutation,
  workspaceBlobQuotaQuery,
} from '@affine/graphql';

import {
  BlobInvalidError,
  type BlobRecord,
  type ListedBlobRecord,
  OverCapacityError,
  OverSizeError,
} from '../../storage';
import type { HttpConnection } from './http';

const UPLOAD_REQUEST_TIMEOUT = 0;
const BLOB_QUOTA_TTL_MS = 60_000;

class DirectUploadUnsupportedError extends Error {}

function isBlobInvalidError(error: unknown) {
  const friendly = UserFriendlyError.fromAny(error);
  return (
    friendly.is('BLOB_INVALID') ||
    friendly.code === 'BLOB_INVALID' ||
    (error instanceof Error && error.name === 'BLOB_INVALID')
  );
}

function toStrictArrayBuffer(
  data: ArrayBuffer | ArrayBufferLike | ArrayBufferView
): ArrayBuffer {
  if (data instanceof ArrayBuffer) {
    return data;
  }

  if (ArrayBuffer.isView(data)) {
    if (data.buffer instanceof ArrayBuffer) {
      if (data.byteOffset === 0 && data.byteLength === data.buffer.byteLength) {
        return data.buffer;
      }
      return data.buffer.slice(
        data.byteOffset,
        data.byteOffset + data.byteLength
      );
    }

    const bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    return copy.buffer;
  }

  const bytes = new Uint8Array(data);
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return copy.buffer;
}

export class CloudBlobWriter {
  private quota?: {
    expiresAt: number;
    value: Promise<{ size: number; label: string }>;
  };

  constructor(
    private readonly connection: HttpConnection,
    private readonly workspaceId: string,
    private readonly serverBaseUrl: string
  ) {}

  async set(blob: BlobRecord, signal?: AbortSignal) {
    let sizeLabel: string | null = null;
    try {
      signal?.throwIfAborted();
      const { size, label } = await this.getBlobSizeLimit();
      signal?.throwIfAborted();
      sizeLabel = label;
      if (blob.data.byteLength > size) {
        this.quota = undefined;
        throw new OverSizeError(label);
      }

      const init = await this.connection.gql({
        query: createBlobUploadMutation,
        variables: {
          workspaceId: this.workspaceId,
          key: blob.key,
          size: blob.data.byteLength,
          mime: blob.mime,
        },
        context: { signal },
      });

      const upload = init.createBlobUpload;
      if (upload.alreadyUploaded) {
        return;
      }
      if (upload.method === BlobUploadMethod.GRAPHQL) {
        await this.uploadViaGraphql(blob, signal);
        return;
      }

      try {
        if (upload.method === BlobUploadMethod.PRESIGNED) {
          if (!upload.uploadUrl) {
            throw new Error('Missing upload URL for presigned upload.');
          }
          await this.uploadViaPresigned(
            upload.uploadUrl,
            upload.headers,
            blob.data,
            signal
          );
          await this.completeUpload(blob.key, undefined, undefined, signal);
          return;
        }

        if (upload.method === BlobUploadMethod.MULTIPART) {
          if (!upload.uploadId || !upload.partSize) {
            throw new Error(
              'Missing upload ID or part size for multipart upload.'
            );
          }
          const parts = await this.uploadViaMultipart(
            blob.key,
            upload.uploadId,
            upload.partSize,
            blob.data,
            upload.uploadedParts,
            signal
          );
          await this.completeUpload(blob.key, upload.uploadId, parts, signal);
          return;
        }
        throw new Error('Unsupported blob upload method');
      } catch (error) {
        const blobInvalid = isBlobInvalidError(error);
        if (!signal?.aborted && !blobInvalid) {
          console.warn(
            '[blob] direct upload failed',
            {
              workspaceId: this.workspaceId,
              key: blob.key,
              size: blob.data.byteLength,
              mime: blob.mime,
              method: upload.method,
              uploadId: upload.uploadId,
            },
            error
          );
        }
        if (upload.method === BlobUploadMethod.MULTIPART && upload.uploadId) {
          await this.tryAbortMultipartUpload(blob.key, upload.uploadId);
        }
        signal?.throwIfAborted();
        if (!(error instanceof DirectUploadUnsupportedError)) {
          throw error;
        }
      }

      await this.uploadViaGraphql(blob, signal);
    } catch (err) {
      const userFriendlyError = UserFriendlyError.fromAny(err);
      if (isBlobInvalidError(err)) {
        throw new BlobInvalidError(
          userFriendlyError.message ||
            (err instanceof Error ? err.message : ''),
          { cause: err }
        );
      }
      if (userFriendlyError.is('STORAGE_QUOTA_EXCEEDED')) {
        this.quota = undefined;
        throw new OverCapacityError();
      }
      if (userFriendlyError.is('BLOB_QUOTA_EXCEEDED')) {
        this.quota = undefined;
        throw new OverSizeError(sizeLabel);
      }
      if (userFriendlyError.is('CONTENT_TOO_LARGE')) {
        throw new OverSizeError(
          null,
          'Upload stopped by network proxy: file size exceeds the set limit.'
        );
      }
      throw err;
    }
  }

  async delete(key: string, permanently: boolean) {
    await this.connection.gql({
      query: deleteBlobMutation,
      variables: { workspaceId: this.workspaceId, key, permanently },
    });
  }

  async release() {
    await this.connection.gql({
      query: releaseDeletedBlobsMutation,
      variables: { workspaceId: this.workspaceId },
    });
  }

  async listManageable() {
    const blobs: ListedBlobRecord[] = [];
    const first = 1000;
    let after: string | undefined;
    while (true) {
      const result = await this.connection.gql({
        query: listBlobsQuery,
        variables: { workspaceId: this.workspaceId, first, after },
      });
      const page = result.workspace.blobs;
      blobs.push(
        ...page.map(blob => ({
          ...blob,
          createdAt: blob.createdAt ? new Date(blob.createdAt) : undefined,
        }))
      );
      if (page.length < first) return blobs;
      after = page[page.length - 1].key;
    }
  }

  private async uploadViaGraphql(blob: BlobRecord, signal?: AbortSignal) {
    await this.connection.gql({
      query: setBlobMutation,
      variables: {
        workspaceId: this.workspaceId,
        blob: new File([toStrictArrayBuffer(blob.data)], blob.key, {
          type: blob.mime,
        }),
      },
      context: { signal },
      timeout: UPLOAD_REQUEST_TIMEOUT,
    });
  }

  private async uploadViaPresigned(
    uploadUrl: string,
    headers: Record<string, string> | null | undefined,
    data: Uint8Array,
    signal?: AbortSignal
  ) {
    const res = await this.fetchUpload(uploadUrl, {
      method: 'PUT',
      headers: headers ?? undefined,
      body: toStrictArrayBuffer(data),
      signal,
    });
    if (!res.ok) {
      throw new Error(`Presigned upload failed with status ${res.status}`);
    }
  }

  private async uploadViaMultipart(
    key: string,
    uploadId: string,
    partSize: number,
    data: Uint8Array,
    uploadedParts: { partNumber: number; etag: string }[] | null | undefined,
    signal?: AbortSignal
  ) {
    const partsMap = new Map<number, string>();
    for (const part of uploadedParts ?? []) {
      partsMap.set(part.partNumber, part.etag);
    }
    const totalParts = Math.ceil(data.byteLength / partSize);

    for (let partNumber = 1; partNumber <= totalParts; partNumber += 1) {
      if (partsMap.has(partNumber)) {
        continue;
      }
      const start = (partNumber - 1) * partSize;
      const chunk = data.subarray(
        start,
        Math.min(start + partSize, data.byteLength)
      );
      const part = await this.connection.gql({
        query: getBlobUploadPartUrlQuery,
        variables: {
          workspaceId: this.workspaceId,
          key,
          uploadId,
          partNumber,
        },
        context: { signal },
      });
      const res = await this.fetchUpload(
        part.workspace.blobUploadPartUrl.uploadUrl,
        {
          method: 'PUT',
          headers: part.workspace.blobUploadPartUrl.headers ?? undefined,
          body: toStrictArrayBuffer(chunk),
          signal,
        }
      );
      if (!res.ok) {
        throw new Error(
          `Multipart upload failed at part ${partNumber} with status ${res.status}`
        );
      }
      const etag = res.headers.get('etag');
      if (!etag) {
        throw new Error(`Missing ETag for part ${partNumber}.`);
      }
      partsMap.set(partNumber, etag);
    }

    if (partsMap.size !== totalParts) {
      throw new Error('Multipart upload has missing parts.');
    }
    return [...partsMap.entries()]
      .sort((left, right) => left[0] - right[0])
      .map(([partNumber, etag]) => ({ partNumber, etag }));
  }

  private async completeUpload(
    key: string,
    uploadId: string | undefined,
    parts: { partNumber: number; etag: string }[] | undefined,
    signal?: AbortSignal
  ) {
    await this.connection.gql({
      query: completeBlobUploadMutation,
      variables: { workspaceId: this.workspaceId, key, uploadId, parts },
      context: { signal },
      timeout: UPLOAD_REQUEST_TIMEOUT,
    });
  }

  private async tryAbortMultipartUpload(key: string, uploadId: string) {
    try {
      await this.connection.gql({
        query: abortBlobUploadMutation,
        variables: { workspaceId: this.workspaceId, key, uploadId },
      });
    } catch (error) {
      console.warn(
        '[blob] failed to abort multipart upload',
        {
          workspaceId: this.workspaceId,
          key,
          uploadId,
        },
        error
      );
    }
  }

  private async fetchUpload(input: string, init: RequestInit) {
    const res = await globalThis.fetch(
      new URL(input, this.serverBaseUrl).toString(),
      init
    );
    if (res.status === 501) {
      throw new DirectUploadUnsupportedError('Direct upload is not supported');
    }
    if (res.status === 413) {
      throw new UserFriendlyError({
        status: 413,
        code: 'CONTENT_TOO_LARGE',
        type: 'CONTENT_TOO_LARGE',
        name: 'CONTENT_TOO_LARGE',
        message: 'Content too large',
      });
    }
    return res;
  }

  private getBlobSizeLimit() {
    if (this.quota && this.quota.expiresAt > Date.now()) {
      return this.quota.value;
    }

    const value = this.connection
      .gql({
        query: workspaceBlobQuotaQuery,
        variables: { id: this.workspaceId },
      })
      .then(({ workspace: { quota } }) => ({
        size: quota.blobLimit,
        label: quota.humanReadable.blobLimit,
      }))
      .catch(error => {
        if (this.quota?.value === value) this.quota = undefined;
        throw error;
      });
    this.quota = { value, expiresAt: Date.now() + BLOB_QUOTA_TTL_MS };
    return value;
  }
}
