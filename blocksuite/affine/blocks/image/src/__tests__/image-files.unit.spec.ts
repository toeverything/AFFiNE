import { describe, expect, it } from 'vitest';

import { normalizeImageFiles } from '../image-files';

// A 1×1 PNG.
const PNG_BYTES = Uint8Array.from(
  atob(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC'
  ),
  c => c.charCodeAt(0)
);

describe('normalizeImageFiles', () => {
  it('keeps files typed as images and drops other types', async () => {
    const png = new File([PNG_BYTES], 'a.png', { type: 'image/png' });
    const text = new File(['hello'], 'a.txt', { type: 'text/plain' });

    const result = await normalizeImageFiles([png, text]);

    expect(result).toEqual([png]);
  });

  it('detects the type of an untyped image from its content', async () => {
    // Android WebView's showOpenFilePicker() returns files like this.
    const untyped = new File([PNG_BYTES], '22.png', { lastModified: 1234 });
    expect(untyped.type).toBe('');

    const [file, ...rest] = await normalizeImageFiles([untyped]);

    expect(rest).toEqual([]);
    expect(file.type).toBe('image/png');
    expect(file.name).toBe('22.png');
    expect(file.lastModified).toBe(1234);
    expect(new Uint8Array(await file.arrayBuffer())).toEqual(PNG_BYTES);
  });

  it('drops untyped files whose content is not an image', async () => {
    const untyped = new File(['plain text'], 'notes');

    expect(await normalizeImageFiles([untyped])).toEqual([]);
  });

  it('drops an untyped file that cannot be read and keeps the rest', async () => {
    const unreadable = new File([PNG_BYTES], 'gone.png');
    unreadable.slice = () =>
      ({
        arrayBuffer: () =>
          Promise.reject(new DOMException('gone', 'NotReadableError')),
      }) as Blob;
    const png = new File([PNG_BYTES], 'a.png', { type: 'image/png' });

    const result = await normalizeImageFiles([unreadable, png]);

    expect(result).toEqual([png]);
  });

  it('keeps the order of the files', async () => {
    const first = new File([PNG_BYTES], 'first.png');
    const second = new File([PNG_BYTES], 'second.png', { type: 'image/png' });

    const result = await normalizeImageFiles([first, second]);

    expect(result.map(file => file.name)).toEqual(['first.png', 'second.png']);
  });
});
