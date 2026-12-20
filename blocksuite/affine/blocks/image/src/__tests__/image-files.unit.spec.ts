import { describe, expect, it } from 'vitest';

import { normalizeImageFiles } from '../image-files';

// A 1×1 PNG.
const PNG_BYTES = Uint8Array.from(
  atob(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC'
  ),
  c => c.charCodeAt(0)
);

function createUntypedFile(
  parts: BlobPart[],
  name: string,
  options?: FilePropertyBag
) {
  const file = new File(parts, name, options);
  expect(file.type).toBe('');
  return file;
}

function createUnreadableFile(name: string) {
  const file = createUntypedFile([PNG_BYTES], name);
  file.slice = () =>
    ({
      arrayBuffer: () =>
        Promise.reject(new DOMException('gone', 'NotReadableError')),
    }) as Blob;
  return file;
}

interface ExpectedFile {
  name: string;
  type: string;
  lastModified?: number;
  bytes: Uint8Array;
}

interface TestCase {
  name: string;
  createFiles: () => File[];
  expected: ExpectedFile[];
}

const CASES: TestCase[] = [
  {
    name: 'keeps files typed as images and drops other types',
    createFiles: () => [
      new File([PNG_BYTES], 'a.png', { type: 'image/png' }),
      new File(['hello'], 'a.txt', { type: 'text/plain' }),
    ],
    expected: [{ name: 'a.png', type: 'image/png', bytes: PNG_BYTES }],
  },
  {
    name: 'detects the type of an untyped image from its content',
    createFiles: () => [
      // Android WebView's showOpenFilePicker() returns files like this.
      createUntypedFile([PNG_BYTES], '22.png', { lastModified: 1234 }),
    ],
    expected: [
      {
        name: '22.png',
        type: 'image/png',
        lastModified: 1234,
        bytes: PNG_BYTES,
      },
    ],
  },
  {
    name: 'drops untyped files whose content is not an image',
    createFiles: () => [createUntypedFile(['plain text'], 'notes')],
    expected: [],
  },
  {
    name: 'drops an untyped file that cannot be read and keeps the rest',
    createFiles: () => [
      createUnreadableFile('gone.png'),
      new File([PNG_BYTES], 'a.png', { type: 'image/png' }),
    ],
    expected: [{ name: 'a.png', type: 'image/png', bytes: PNG_BYTES }],
  },
  {
    name: 'keeps the order of the files',
    createFiles: () => [
      createUntypedFile([PNG_BYTES], 'first.png'),
      new File([PNG_BYTES], 'second.png', { type: 'image/png' }),
    ],
    expected: [
      { name: 'first.png', type: 'image/png', bytes: PNG_BYTES },
      { name: 'second.png', type: 'image/png', bytes: PNG_BYTES },
    ],
  },
];

describe('normalizeImageFiles', () => {
  it.each(CASES)('$name', async ({ createFiles, expected }) => {
    const result = await normalizeImageFiles(createFiles());

    const actual = await Promise.all(
      result.map(async file => ({
        name: file.name,
        type: file.type,
        lastModified: file.lastModified,
        bytes: new Uint8Array(await file.arrayBuffer()),
      }))
    );

    expect(actual).toEqual(
      expected.map((item, index) => ({
        lastModified: result[index]?.lastModified,
        ...item,
      }))
    );
  });
});
