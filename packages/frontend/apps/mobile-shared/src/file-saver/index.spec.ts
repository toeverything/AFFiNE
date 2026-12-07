import { base64ToUint8Array } from '@affine/core/modules/workspace-engine/utils/base64';
import { describe, expect, it, vi } from 'vitest';

import type { FileSaverPlugin } from './definitions';
import { FILE_SAVER_CHUNK_SIZE, saveBlobWithFileSaver } from './index';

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
  it('stages the blob in chunks and saves it', async () => {
    const bytes = new Uint8Array(FILE_SAVER_CHUNK_SIZE * 2 + 5).map(
      (_, i) => i % 251
    );
    const { plugin, appended } = createPlugin();

    await saveBlobWithFileSaver(
      plugin,
      new Blob([bytes], { type: 'application/pdf' }),
      'report.pdf'
    );

    expect(plugin.begin).toHaveBeenCalledWith({
      name: 'report.pdf',
      mimeType: 'application/pdf',
    });
    expect(appended).toHaveLength(3);
    expect(decode(appended).every((byte, i) => byte === bytes[i])).toBe(true);
    expect(decode(appended)).toHaveLength(bytes.length);
    expect(plugin.save).toHaveBeenCalledWith({ id: 'staged' });
    expect(plugin.discard).not.toHaveBeenCalled();
  });

  it('saves an empty blob without appending', async () => {
    const { plugin } = createPlugin();

    await saveBlobWithFileSaver(plugin, new Blob([]), 'empty');

    expect(plugin.begin).toHaveBeenCalledWith({
      name: 'empty',
      mimeType: 'application/octet-stream',
    });
    expect(plugin.append).not.toHaveBeenCalled();
    expect(plugin.save).toHaveBeenCalledWith({ id: 'staged' });
  });

  it('discards the staged file when a chunk fails', async () => {
    const { plugin } = createPlugin({
      append: vi.fn(async () => {
        throw new Error('disk full');
      }),
    });

    await expect(
      saveBlobWithFileSaver(plugin, new Blob(['data']), 'a.txt')
    ).rejects.toThrow('disk full');

    expect(plugin.discard).toHaveBeenCalledWith({ id: 'staged' });
    expect(plugin.save).not.toHaveBeenCalled();
  });

  it('discards the staged file when the native UI fails', async () => {
    const { plugin } = createPlugin({
      save: vi.fn(async () => {
        throw new Error('no activity');
      }),
    });

    await expect(
      saveBlobWithFileSaver(plugin, new Blob(['data']), 'a.txt')
    ).rejects.toThrow('no activity');

    expect(plugin.discard).toHaveBeenCalledWith({ id: 'staged' });
  });
});
