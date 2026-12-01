import { describe, expect, test, vi } from 'vitest';

import { AudioMedia } from './audio-media';

vi.mock('@affine/debug', () => ({ DebugLogger: class {} }));
vi.mock('@toeverything/infra', () => ({ Entity: class {} }));

function waveformFor(channel: Float32Array) {
  const media = Object.create(AudioMedia.prototype) as {
    calculateWaveform(buffer: AudioBuffer): Promise<number[]>;
  };
  return media.calculateWaveform({
    getChannelData: () => channel,
  } as unknown as AudioBuffer);
}

describe('audio waveform sampling', () => {
  test('produces finite amplitudes for recordings shorter than 1000 samples', async () => {
    const waveform = await waveformFor(new Float32Array(32).fill(0.5));
    expect(waveform.length).toBeGreaterThan(0);
    expect(waveform.every(value => Number.isFinite(value) && value === 1)).toBe(
      true
    );
  });

  test('keeps silence finite for a short clip', async () => {
    const waveform = await waveformFor(new Float32Array(32));
    expect(waveform.every(value => value === 0)).toBe(true);
  });

  test('includes the last sample of a recording with a remainder', async () => {
    const channel = new Float32Array(1001);
    channel[1000] = 1;
    const waveform = await waveformFor(channel);
    expect(waveform).toHaveLength(1000);
    expect(waveform.at(-1)).toBe(1);
    expect(waveform.slice(0, -1).every(value => value === 0)).toBe(true);
  });
});
