import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  downloadBlob,
  getNativeFileSaver,
  registerNativeFileSaver,
} from '../../utils';

describe('downloadBlob', () => {
  afterEach(() => {
    registerNativeFileSaver(null);
    vi.restoreAllMocks();
  });

  it('hands the blob to the registered native file saver', async () => {
    const blob = new Blob(['%PDF-1.7'], { type: 'application/pdf' });
    const nativeSaver = vi.fn(async () => {});
    const click = vi.spyOn(HTMLAnchorElement.prototype, 'dispatchEvent');
    registerNativeFileSaver(nativeSaver);

    await downloadBlob(blob, 'report.pdf');

    expect(nativeSaver).toHaveBeenCalledWith(blob, 'report.pdf');
    expect(click).not.toHaveBeenCalled();
  });

  it('propagates native file saver failures', async () => {
    registerNativeFileSaver(async () => {
      throw new Error('Native saver failed');
    });

    await expect(downloadBlob(new Blob(['x']), 'x.txt')).rejects.toThrow(
      'Native saver failed'
    );
  });

  it('clicks a download link when no native file saver is registered', async () => {
    const { createObjectURL, revokeObjectURL } = URL;
    URL.createObjectURL = vi.fn(() => 'blob:test');
    URL.revokeObjectURL = vi.fn();
    const dispatchEvent = vi
      .spyOn(HTMLAnchorElement.prototype, 'dispatchEvent')
      .mockReturnValue(true);

    try {
      expect(getNativeFileSaver()).toBeNull();
      await downloadBlob(new Blob(['x']), 'x.txt');

      expect(dispatchEvent).toHaveBeenCalledTimes(1);
      const link = dispatchEvent.mock.contexts[0] as HTMLAnchorElement;
      expect(link.download).toBe('x.txt');
      expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:test');
    } finally {
      URL.createObjectURL = createObjectURL;
      URL.revokeObjectURL = revokeObjectURL;
    }
  });
});
