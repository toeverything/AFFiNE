import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  computeWaveform,
  createAudioClient,
  installAudioHostBridge,
  WAVEFORM_SAMPLES,
} from '../src/audio-client.js';

const settle = () => new Promise(resolve => setImmediate(resolve));

/**
 * A fake media stack: audio elements whose metadata loads on the next turn, one decode
 * context type, Blob URLs, and a manual report queue.
 */
function createHarness({
  elementDuration = 12,
  metadataFails = false,
  metadataNever = false,
  decode = 'ok',
  sampleRateFrames = 4000,
  playRejects = false,
} = {}) {
  const elements = [];
  const contexts = [];
  const decodedBuffers = [];
  const blobs = [];
  const revoked = [];
  const reports = [];
  const queue = [];
  let urlSeq = 0;

  class FakeAudio {
    constructor() {
      this.listeners = new Map();
      this.attrs = { src: '' };
      this.currentTime = 0;
      this.duration = NaN;
      this.playbackRate = 1;
      this.defaultPlaybackRate = 1;
      this.preload = '';
      this.ended = false;
      this.paused = true;
      this.error = null;
      this.readyState = 0;
      this.loads = 0;
      elements.push(this);
    }
    get src() {
      return this.attrs.src;
    }
    set src(url) {
      this.attrs.src = url;
      setImmediate(() => {
        if (this.attrs.src !== url || metadataNever) return;
        if (metadataFails) {
          this.error = { message: 'MEDIA_ERR_SRC_NOT_SUPPORTED' };
          this.emit('error');
        } else {
          this.duration = elementDuration;
          this.readyState = 1;
          this.emit('loadedmetadata');
        }
      });
    }
    removeAttribute(name) {
      this.attrs[name] = '';
    }
    load() {
      this.loads += 1;
    }
    play() {
      this.paused = false;
      return playRejects
        ? Promise.reject(new Error('NotAllowedError'))
        : Promise.resolve();
    }
    pause() {
      if (this.paused) return;
      this.paused = true;
      this.emit('pause');
    }
    addEventListener(type, fn) {
      if (!this.listeners.has(type)) this.listeners.set(type, new Set());
      this.listeners.get(type).add(fn);
    }
    removeEventListener(type, fn) {
      this.listeners.get(type)?.delete(fn);
    }
    listenerCount() {
      let n = 0;
      for (const set of this.listeners.values()) n += set.size;
      return n;
    }
    emit(type) {
      for (const fn of this.listeners.get(type) ?? []) fn();
    }
  }

  class FakeContext {
    constructor() {
      if (decode === 'throws') throw new Error('NotSupportedError');
      this.closed = false;
      contexts.push(this);
    }
    decodeAudioData(buffer) {
      decodedBuffers.push(buffer);
      // A real decode takes the buffer away from the caller.
      structuredClone(buffer, { transfer: [buffer] });
      if (decode === 'fail') {
        return Promise.reject(new Error('EncodingError'));
      }
      const channel = new Float32Array(sampleRateFrames);
      for (let i = 0; i < channel.length; i++) channel[i] = i % 2 ? -0.5 : 0.25;
      channel[0] = 1;
      return Promise.resolve({
        duration: 30,
        getChannelData: () => channel,
      });
    }
    close() {
      this.closed = true;
      return Promise.resolve();
    }
  }

  class FakeBlob {
    constructor(parts, options) {
      this.parts = parts;
      this.type = options.type;
      blobs.push(this);
    }
  }

  const wasm = {
    deliver_audio_probe: (id, duration, waveform) =>
      reports.push(['probe', id, duration, waveform]),
    deliver_audio_probe_error: (id, message) =>
      reports.push(['probe_error', id, message]),
    deliver_audio_playback_state: (id, state, pos, dur, message) =>
      reports.push(['state', id, state, pos, dur, message]),
  };

  const client = createAudioClient({
    wasm,
    createAudio: () => new FakeAudio(),
    AudioContextCtor: decode === 'missing' ? null : FakeContext,
    urls: {
      createObjectURL: () => `blob:audio-${++urlSeq}`,
      revokeObjectURL: url => revoked.push(url),
    },
    BlobCtor: FakeBlob,
    schedule: task => queue.push(task),
  });

  const flushReports = () => {
    while (queue.length) queue.shift()();
  };

  return {
    client,
    elements,
    contexts,
    decodedBuffers,
    blobs,
    revoked,
    reports,
    flushReports,
    FakeAudio,
  };
}

/** A Uint8Array that views a buffer, as a Wasm memory view does. */
function wasmView(values) {
  const memory = new ArrayBuffer(64);
  const view = new Uint8Array(memory, 8, values.length);
  view.set(values);
  return { memory, view };
}

void test('computeWaveform averages absolute samples into 1000 points scaled to a peak of 1', () => {
  const cases = [
    {
      name: 'normalized',
      data: Float32Array.from({ length: 2000 }, (_, i) => (i < 2 ? -1 : 0.5)),
      check: w => {
        assert.equal(w.length, WAVEFORM_SAMPLES);
        assert.equal(w[0], 1);
        assert.equal(w[1], 0.5);
        assert.equal(w[999], 0.5);
      },
    },
    {
      name: 'silent channel stays zero',
      data: new Float32Array(3000),
      check: w => assert.ok(w.every(v => v === 0)),
    },
    {
      name: 'a channel shorter than 1000 samples gives NaN points as audio-media.ts does',
      data: new Float32Array(10).fill(0.5),
      check: w => assert.ok(w.every(Number.isNaN)),
    },
  ];
  for (const { name, data, check } of cases) {
    check(computeWaveform(data), name);
  }
});

void test('probe copies the bytes out of Wasm memory and gives decodeAudioData its own buffer', async () => {
  const h = createHarness();
  const { memory, view } = wasmView([1, 2, 3, 4]);
  h.client.probe(1, 7, 'audio/mpeg', view);
  // Wasm memory grows: every view of the old memory detaches.
  structuredClone(memory, { transfer: [memory] });
  assert.equal(view.byteLength, 0);

  await settle();
  await settle();
  const [blob] = h.blobs;
  assert.equal(blob.type, 'audio/mpeg');
  assert.deepEqual([...blob.parts[0]], [1, 2, 3, 4], 'the Blob keeps its copy');
  assert.equal(h.decodedBuffers.length, 1);
  assert.notEqual(h.decodedBuffers[0], blob.parts[0].buffer);
  assert.equal(h.decodedBuffers[0].byteLength, 0, 'the decode copy was taken');
  assert.equal(blob.parts[0].byteLength, 4, 'the Blob copy stays attached');

  const [kind, id, duration, waveform] = h.reports[0];
  assert.deepEqual([kind, id, duration], ['probe', 7, 12]);
  assert.equal(waveform.length, WAVEFORM_SAMPLES);
  assert.equal(Math.max(...waveform), 1);
  const metadataElement = h.elements[0];
  assert.equal(metadataElement.preload, 'metadata');
  assert.equal(metadataElement.src, '', 'the metadata element lets the URL go');
  assert.equal(metadataElement.listenerCount(), 0);

  // A resource that a playback opened takes one copy for its probe and keeps its Blob.
  h.client.play(1, 9, 8, 'audio/ogg', new Uint8Array([5]), 0, 1);
  h.client.probe(1, 8, 'audio/ogg', new Uint8Array([5, 6]));
  assert.equal(h.blobs.length, 2);
  await settle();
  await settle();
  assert.equal(h.decodedBuffers.length, 2);

  const untyped = createHarness();
  untyped.client.probe(1, 8, '', new Uint8Array([9]));
  assert.equal(untyped.blobs[0].type, 'audio/ogg');
});

void test('a waveform that does not decode keeps the element duration and a flat track', async () => {
  const cases = [
    {
      name: 'decode fails, metadata loads',
      options: { decode: 'fail' },
      want: ['probe', 12, 'flat'],
    },
    {
      name: 'no AudioContext, metadata loads',
      options: { decode: 'missing' },
      want: ['probe', 12, 'flat'],
    },
    {
      name: 'the AudioContext constructor throws, metadata loads',
      options: { decode: 'throws' },
      want: ['probe', 12, 'flat'],
    },
    {
      name: 'metadata without a duration takes the decoded duration',
      options: { elementDuration: Infinity },
      want: ['probe', 30, 'decoded'],
    },
    {
      name: 'nothing loads',
      options: { decode: 'fail', metadataFails: true },
      want: ['probe_error', 'EncodingError'],
    },
    {
      name: 'nothing loads and the AudioContext constructor throws',
      options: { decode: 'throws', metadataFails: true },
      want: ['probe_error', 'NotSupportedError'],
    },
  ];
  for (const { name, options, want } of cases) {
    const h = createHarness(options);
    h.client.probe(1, 3, 'audio/wav', new Uint8Array([1, 2]));
    await settle();
    await settle();
    assert.equal(h.reports.length, 1, `${name}: one answer`);
    const report = h.reports[0];
    if (want[0] === 'probe_error') {
      assert.deepEqual(report, ['probe_error', 3, want[1]], name);
      continue;
    }
    assert.equal(report[0], 'probe', name);
    assert.equal(report[2], want[1], name);
    const flat = report[3].every(v => v === 0);
    assert.equal(report[3].length, WAVEFORM_SAMPLES, name);
    assert.equal(flat, want[2] === 'flat', name);
  }

  // The element still plays after a failed decode.
  const h = createHarness({ decode: 'fail' });
  h.client.probe(1, 3, 'audio/wav', new Uint8Array([1]));
  await settle();
  h.client.play(1, 11, 3, 'audio/wav', new Uint8Array([1]), 0, 1);
  const el = h.elements.at(-1);
  assert.equal(el.paused, false);
  assert.equal(h.client.position(11), 0);
});

void test('one element plays at a time across blocks and scopes, with a start before metadata, seek, rate and pitch', async () => {
  const h = createHarness();
  h.client.play(1, 21, 4, 'audio/ogg', new Uint8Array([1]), 3, 1.5);
  const first = h.elements.at(-1);
  // `play()` runs at once. The start waits for metadata, and seeks move it.
  assert.equal(first.paused, false);
  assert.equal(first.currentTime, 0);
  assert.equal(h.client.position(21), 3);
  h.client.seek(21, 4);
  assert.equal(h.client.position(21), 4);
  assert.equal(first.playbackRate, 1.5);
  assert.equal(first.defaultPlaybackRate, 1.5);
  assert.equal(first.preservesPitch, true);
  await settle();
  assert.equal(first.currentTime, 4, 'the start applies at loadedmetadata');
  h.flushReports();
  assert.deepEqual(h.reports, [['state', 21, 'duration', NaN, 12, '']]);
  h.reports.length = 0;

  h.client.seek(21, 50);
  assert.equal(first.currentTime, 12, 'a seek stays inside the duration');
  h.client.seek(21, 5);
  h.client.setRate(21, 2);
  assert.equal(first.playbackRate, 2);
  assert.equal(h.client.position(21), 5);

  // A seek before metadata of a playback from 0 also waits for metadata.
  const fromZero = createHarness();
  fromZero.client.play(1, 23, 4, 'audio/ogg', new Uint8Array([1]), 0, 1);
  const zeroEl = fromZero.elements.at(-1);
  fromZero.client.seek(23, 7);
  assert.equal(zeroEl.currentTime, 0);
  assert.equal(fromZero.client.position(23), 7);
  await settle();
  assert.equal(zeroEl.currentTime, 7);
  assert.equal(fromZero.client.position(23), 7);

  // Block B of scope 2 starts: block A of scope 1 pauses and reports where.
  h.client.play(2, 22, 5, 'audio/ogg', new Uint8Array([2]), 0, 1);
  const second = h.elements.at(-1);
  assert.equal(first.paused, true);
  assert.equal(first.src, '');
  assert.equal(first.listenerCount(), 0);
  assert.ok(Number.isNaN(h.client.position(21)));
  // An event of the replaced element changes nothing.
  first.emit('ended');
  h.flushReports();
  assert.deepEqual(h.reports, [['state', 21, 'paused', 5, NaN, '']]);
  h.reports.length = 0;

  // Commands for the replaced playback do nothing.
  h.client.seek(21, 1);
  assert.ok(Number.isNaN(h.client.pause(21)));
  h.client.stop(21);
  assert.equal(second.paused, false);

  // The end reads the position and the duration before the element unloads.
  second.currentTime = 12;
  second.duration = 12;
  second.ended = true;
  second.paused = true;
  second.emit('pause');
  second.emit('ended');
  h.flushReports();
  assert.deepEqual(h.reports, [['state', 22, 'ended', 12, 12, '']]);
  assert.equal(second.src, '');
});

void test('an explicit pause returns the position at once, other pauses and failures report', async () => {
  const h = createHarness();
  h.client.play(1, 31, 6, 'audio/ogg', new Uint8Array([1]), 0, 1);
  const el = h.elements.at(-1);
  el.currentTime = 4;
  assert.equal(h.client.pause(31), 4);
  assert.equal(el.paused, true);
  assert.equal(el.listenerCount(), 0);
  h.flushReports();
  assert.deepEqual(h.reports, [], 'the caller records an explicit pause');

  // A pause that the browser makes ends the playback and reports once.
  h.client.play(1, 32, 6, 'audio/ogg', new Uint8Array([1]), 0, 1);
  const outside = h.elements.at(-1);
  outside.currentTime = 2;
  outside.pause();
  assert.equal(outside.src, '');
  assert.ok(Number.isNaN(h.client.position(32)));

  h.client.play(1, 33, 6, 'audio/ogg', new Uint8Array([1]), 0, 1);
  const again = h.elements.at(-1);
  again.error = { message: 'MEDIA_ERR_DECODE' };
  again.emit('error');
  h.flushReports();
  assert.deepEqual(h.reports, [
    ['state', 32, 'paused', 2, NaN, ''],
    ['state', 33, 'failed', NaN, NaN, 'MEDIA_ERR_DECODE'],
  ]);
  assert.equal(h.blobs.length, 1, 'later playbacks reuse the Blob URL');

  const refused = createHarness({ playRejects: true });
  refused.client.play(1, 41, 6, 'audio/ogg', new Uint8Array([1]), 2, 1);
  await settle();
  refused.flushReports();
  assert.deepEqual(
    refused.reports.find(r => r[2] === 'paused'),
    ['state', 41, 'paused', 2, NaN, '']
  );
  assert.ok(Number.isNaN(refused.client.position(41)));
});

void test('invalidate, releaseScope and dispose stop audio, cancel metadata loads and revoke every Blob URL', async () => {
  const h = createHarness();
  h.client.probe(1, 51, 'audio/ogg', new Uint8Array([1]));
  h.client.probe(1, 52, 'audio/ogg', new Uint8Array([2]));
  h.client.probe(2, 53, 'audio/ogg', new Uint8Array([3]));
  await settle();
  await settle();
  assert.equal(h.contexts.length, 1, 'every decode shares one AudioContext');

  h.client.play(1, 61, 51, 'audio/ogg', new Uint8Array([1]), 0, 1);
  const el = h.elements.at(-1);
  h.client.invalidate(51);
  assert.equal(el.paused, true);
  assert.deepEqual(h.revoked, ['blob:audio-1']);

  // A probe answer for an invalidated resource is dropped.
  h.reports.length = 0;
  h.client.probe(1, 54, 'audio/ogg', new Uint8Array([4]));
  h.client.invalidate(54);
  await settle();
  await settle();
  assert.deepEqual(
    h.reports.filter(r => r[0] !== 'state'),
    []
  );

  h.client.play(1, 62, 52, 'audio/ogg', new Uint8Array([2]), 0, 1);
  const scopeOne = h.elements.at(-1);
  h.client.releaseScope(1);
  assert.equal(scopeOne.paused, true);
  assert.deepEqual(h.client.openUrls, ['blob:audio-3']);

  h.client.play(2, 63, 53, 'audio/ogg', new Uint8Array([3]), 0, 1);
  const scopeTwo = h.elements.at(-1);
  h.client.dispose();
  assert.equal(scopeTwo.paused, true);
  assert.deepEqual(h.client.openUrls, []);
  assert.equal(h.contexts[0].closed, true);
  assert.deepEqual([...h.revoked].sort(), [
    'blob:audio-1',
    'blob:audio-2',
    'blob:audio-3',
    'blob:audio-4',
  ]);
  h.reports.length = 0;
  h.flushReports();
  assert.deepEqual(h.reports, [], 'a disposed client reports nothing');
  assert.throws(() => h.client.probe(1, 70, '', new Uint8Array([1])));

  // A metadata load that never ends stops with its resource and answers nothing.
  for (const close of [
    c => c.invalidate(81),
    c => c.releaseScope(1),
    c => c.dispose(),
  ]) {
    const hung = createHarness({ metadataNever: true, decode: 'fail' });
    hung.client.probe(1, 81, 'audio/ogg', new Uint8Array([1]));
    const loader = hung.elements[0];
    assert.equal(loader.listenerCount(), 2);
    close(hung.client);
    assert.equal(loader.listenerCount(), 0);
    assert.equal(loader.src, '');
    await settle();
    await settle();
    assert.deepEqual(hung.reports, []);
  }
});

void test('installAudioHostBridge installs one client per mount and disposes it when the page leaves', () => {
  const listeners = new Map();
  class FakeAudio {}
  const env = {
    Audio: FakeAudio,
    URL: { createObjectURL: () => 'blob:x', revokeObjectURL() {} },
    Blob: class {},
    addEventListener: (type, fn) => {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(fn);
    },
    removeEventListener: (type, fn) => listeners.get(type)?.delete(fn),
  };
  const wasm = {
    deliver_audio_probe() {},
    deliver_audio_probe_error() {},
    deliver_audio_playback_state() {},
  };

  installAudioHostBridge(env, {});
  assert.equal(
    env.__affineAudioHost,
    undefined,
    'a build without the exports gets no client'
  );

  installAudioHostBridge(env, wasm);
  const first = env.__affineAudioHost;
  assert.equal(typeof first.play, 'function');
  installAudioHostBridge(env, wasm);
  const second = env.__affineAudioHost;
  assert.notEqual(second, first);
  assert.throws(
    () => first.probe(1, 1, '', new Uint8Array()),
    'a replaced client is disposed'
  );
  assert.equal(
    listeners.get('pagehide').size,
    1,
    'the replaced client leaves no listener'
  );
  const pageHide = event =>
    [...listeners.get('pagehide')].forEach(fn => fn(event));
  pageHide({ persisted: true });
  assert.equal(
    env.__affineAudioHost,
    second,
    'a page kept for back navigation keeps its client'
  );
  pageHide({ persisted: false });
  assert.equal(env.__affineAudioHost, undefined);
  assert.equal(listeners.get('pagehide').size, 0);

  // A mount of a build without the exports still disposes the earlier client.
  installAudioHostBridge(env, wasm);
  const third = env.__affineAudioHost;
  installAudioHostBridge(env, {});
  assert.equal(env.__affineAudioHost, undefined);
  assert.throws(() => third.probe(1, 1, '', new Uint8Array()));
  assert.equal(listeners.get('pagehide').size, 0);
});
