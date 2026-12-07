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
  return Buffer.concat(chunks.map(chunk => Buffer.from(chunk, 'base64')));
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
    expect(decode(appended).equals(Buffer.from(bytes))).toBe(true);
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
});
