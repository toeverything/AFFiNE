import { afterEach, describe, expect, test, vi } from 'vitest';

import { AudioMedia } from './audio-media';

vi.mock('@affine/debug', () => ({ DebugLogger: class {} }));
vi.mock('@toeverything/infra', () => ({ Entity: class {} }));

describe('audio waveform context ownership', () => {
  afterEach(() => vi.unstubAllGlobals());

  test.each([false, true])(
    'releases the decoder context (decode fails: %s)',
    async fails => {
      const close = vi.fn().mockResolvedValue(undefined);
      const failure = new Error('unsupported audio');
      vi.stubGlobal(
        'AudioContext',
        class {
          close = close;
          async decodeAudioData() {
            if (fails) throw failure;
            return { getChannelData: () => new Float32Array(2000) };
          }
        }
      );
      const media = Object.create(AudioMedia.prototype) as {
        calculateStatsFromBuffer(buffer: Blob): Promise<{ waveform: number[] }>;
      };

      const result = media.calculateStatsFromBuffer(new Blob(['audio']));
      if (fails) {
        await expect(result).rejects.toBe(failure);
      } else {
        await expect(result).resolves.toHaveProperty('waveform');
      }
      expect(close).toHaveBeenCalledOnce();
    }
  );
});
