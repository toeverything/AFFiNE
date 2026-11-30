import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

import { validateAndReduceImage } from '../reduce-image';

const { decode, toBlob } = vi.hoisted(() => ({
  decode: vi.fn(),
  toBlob: vi.fn(),
}));

vi.mock('image-blob-reduce', () => ({ default: () => ({ toBlob }) }));

const revokeObjectURL = vi.fn();

describe('avatar image validation', () => {
  beforeEach(() => {
    vi.stubGlobal(
      'Image',
      class {
        width = 100;
        height = 100;
        decode = decode;
      }
    );
    vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:avatar');
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(revokeObjectURL);
    decode.mockResolvedValue(undefined);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  test('releases the decoded source without waiting for another load event', async () => {
    const file = new File(['avatar'], 'avatar.png', { type: 'image/png' });
    expect(await validateAndReduceImage(file)).toMatchObject({
      name: file.name,
    });
    expect(revokeObjectURL).toHaveBeenCalledExactlyOnceWith('blob:avatar');
  });

  test('releases a source whose decoding fails', async () => {
    decode.mockRejectedValue(new Error('invalid image'));
    await expect(
      validateAndReduceImage(new File([], 'broken.png'))
    ).rejects.toThrow('Image could not be decoded');
    expect(revokeObjectURL).toHaveBeenCalledExactlyOnceWith('blob:avatar');
  });

  test('releases the decoded source even if compression fails', async () => {
    toBlob.mockRejectedValue(new Error('canvas unavailable'));
    const file = new File([new Uint8Array(11 * 1024 * 1024)], 'large.png');
    await expect(validateAndReduceImage(file)).rejects.toThrow(
      'Image processing failed'
    );
    expect(revokeObjectURL).toHaveBeenCalledExactlyOnceWith('blob:avatar');
  });
});
