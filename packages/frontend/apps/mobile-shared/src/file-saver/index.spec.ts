import { base64ToUint8Array } from '@affine/core/modules/workspace-engine/utils/base64';
import { describe, expect, it, vi } from 'vitest';

import {
  FILE_SAVER_CHUNK_SIZE,
  type FileSaverPlugin,
  saveBlobWithFileSaver,
} from './index';

vi.mock('@capacitor/core', () => ({
  registerPlugin: vi.fn(() => ({})),
}));

function createPlugin(overrides: Partial<FileSaverPlugin> = {}) {
  const appended: string[] = [];
  const plugin = {
    begin: vi.fn(async () => ({ id: 'staged' })),
    append: vi.fn(async ({ data }: { id: string; data: string }) => {
      appended.push(data);
    }),
    save: vi.fn(async () => ({ saved: true })),
    discard: vi.fn(async () => {}),
    ...overrides,
  } satisfies FileSaverPlugin;
  return { plugin, appended };
}

function decode(chunks: string[]) {
  const parts = chunks.map(base64ToUint8Array);
  const bytes = new Uint8Array(parts.reduce((size, p) => size + p.length, 0));
  let offset = 0;
  for (const part of parts) {
    bytes.set(part, offset);
    offset += part.length;
  }
  return bytes;
}

describe('saveBlobWithFileSaver', () => {
  it.each([
    {
      label: 'a multi-chunk blob with an explicit MIME type',
      bytes: new Uint8Array(FILE_SAVER_CHUNK_SIZE * 2 + 5).map(
        (_, i) => i % 251
      ),
      type: 'application/pdf',
      name: 'report.pdf',
      expectedMimeType: 'application/pdf',
      expectedChunks: 3,
    },
    {
      label: 'an empty blob with the default MIME type',
      bytes: new Uint8Array(0),
      type: undefined,
      name: 'empty',
      expectedMimeType: 'application/octet-stream',
      expectedChunks: 0,
    },
  ])(
    'stages and saves $label',
    async ({ bytes, type, name, expectedMimeType, expectedChunks }) => {
      const { plugin, appended } = createPlugin();

      await saveBlobWithFileSaver(
        plugin,
        new Blob(bytes.length ? [bytes] : [], type ? { type } : undefined),
        name
      );

      expect(plugin.begin).toHaveBeenCalledWith({
        name,
        mimeType: expectedMimeType,
      });
      expect(plugin.append).toHaveBeenCalledTimes(expectedChunks);
      expect(appended).toHaveLength(expectedChunks);
      const decoded = decode(appended);
      expect(decoded).toHaveLength(bytes.length);
      expect(decoded.every((byte, i) => byte === bytes[i])).toBe(true);
      expect(plugin.save).toHaveBeenCalledWith({ id: 'staged' });
      expect(plugin.discard).not.toHaveBeenCalled();
    }
  );

  it.each([
    {
      stage: 'append' as const,
      errorMessage: 'disk full',
      expectSaveCalled: false,
    },
    {
      stage: 'save' as const,
      errorMessage: 'no activity',
      expectSaveCalled: true,
    },
  ])(
    'discards the staged file and rethrows when $stage fails',
    async ({ stage, errorMessage, expectSaveCalled }) => {
      const { plugin } = createPlugin({
        [stage]: vi.fn(async () => {
          throw new Error(errorMessage);
        }),
      });

      await expect(
        saveBlobWithFileSaver(plugin, new Blob(['data']), 'a.txt')
      ).rejects.toThrow(errorMessage);

      expect(plugin.discard).toHaveBeenCalledWith({ id: 'staged' });
      if (expectSaveCalled) {
        expect(plugin.save).toHaveBeenCalledWith({ id: 'staged' });
      } else {
        expect(plugin.save).not.toHaveBeenCalled();
      }
    }
  );
});
