import { describe, expect, test, vi } from 'vitest';

import { AudioMedia } from './audio-media';

vi.mock('@affine/debug', () => ({ DebugLogger: class {} }));
vi.mock('@toeverything/infra', () => ({ Entity: class {} }));

describe('AudioMedia seeking', () => {
  test.each([
    [30, 30],
    [-5, 0],
    [120, 100],
  ])('clamps a seek to %s seconds to %s', (requested, expected) => {
    const media = Object.create(AudioMedia.prototype) as AudioMedia;
    const audio = { src: 'blob:recording', duration: 100, currentTime: 10 };
    const state = {
      state: 'paused',
      seekOffset: 10,
      updateTime: 0,
      playbackRate: 1,
    };
    const setValue = vi.fn();
    Object.assign(media, {
      audioElement: audio,
      available: false,
      playbackState$: { getValue: () => state, setValue },
    });

    media.seekTo(requested);

    expect(audio.currentTime).toBe(expected);
    expect(setValue).toHaveBeenCalledWith(
      expect.objectContaining({ seekOffset: expected })
    );
  });
});
