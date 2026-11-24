// @ts-check

/**
 * Browser audio client of the Web hosts, installed as `globalThis.__affineAudioHost` for the
 * Rust `AudioPlaybackHost` (`blocksuite/crates/playground/src/wasm_preview/audio.rs`).
 *
 * Rust names each decoded blob with a `resourceId` and each playback with a `playId`, and
 * refuses reports for IDs that it replaced. This client keeps one Blob URL per open resource
 * and at most one playing `HTMLAudioElement`. It decodes waveforms with one shared
 * `AudioContext`, which `dispose` closes. It follows `AudioMedia` of `0.27.5`
 * (`packages/frontend/core/src/modules/media/entities/audio-media.ts`): 1000 waveform points
 * from the mean absolute sample of the first channel, scaled so that the largest is 1, the
 * duration of the element metadata, and a paused state when `play()` fails.
 */

/** Points in a waveform (`audio-media.ts` `calculateWaveform`). */
export const WAVEFORM_SAMPLES = 1000;

const DEFAULT_MIME_TYPE = 'audio/ogg';
const LOAD_FAILED = 'Failed to load audio';
const PLAY_FAILED = 'Failed to play audio';

/**
 * @typedef {Object} AudioWasmExports
 * @property {(resourceId: number, durationSecs: number, waveform: Float32Array) => void} deliver_audio_probe
 * @property {(resourceId: number, message: string) => void} deliver_audio_probe_error
 * @property {(playId: number, state: string, positionSecs: number, durationSecs: number, message: string) => void} deliver_audio_playback_state
 */

/**
 * @typedef {Object} AudioClientOptions
 * @property {AudioWasmExports} wasm
 * @property {() => HTMLAudioElement} [createAudio]
 * @property {(new () => BaseAudioContext) | null} [AudioContextCtor]
 * @property {{ createObjectURL: (blob: Blob) => string, revokeObjectURL: (url: string) => void }} [urls]
 * @property {typeof Blob} [BlobCtor]
 * @property {(task: () => void) => void} [schedule] Runs a report after the current Rust call.
 */

/**
 * Computes the normalized waveform of one channel as `audio-media.ts` does. A channel shorter
 * than `samples` gives `NaN` points there too; the Rust resampler draws them at the floor.
 *
 * @param {ArrayLike<number>} channelData
 * @param {number} [samples]
 * @returns {Float32Array}
 */
export function computeWaveform(channelData, samples = WAVEFORM_SAMPLES) {
  const blockSize = Math.floor(channelData.length / samples);
  const waveform = new Float32Array(samples);
  let maxValue = -Infinity;
  for (let i = 0; i < samples; i++) {
    const start = i * blockSize;
    let sum = 0;
    for (let j = start; j < start + blockSize; j++) {
      sum += Math.abs(channelData[j]);
    }
    const average = sum / blockSize;
    waveform[i] = average;
    maxValue = Math.max(maxValue, average);
  }
  if (maxValue > 0) {
    for (let i = 0; i < samples; i++) {
      waveform[i] = waveform[i] / maxValue;
    }
  }
  return waveform;
}

/** @param {unknown} error @param {string} fallback */
function messageOf(error, fallback) {
  const message = /** @type {{ message?: unknown } | null} */ (error)?.message;
  return typeof message === 'string' && message ? message : fallback;
}

/** @param {HTMLAudioElement} el */
function keepPitch(el) {
  const media = /** @type {any} */ (el);
  media.preservesPitch = true;
  if ('mozPreservesPitch' in media) media.mozPreservesPitch = true;
  if ('webkitPreservesPitch' in media) media.webkitPreservesPitch = true;
}

/** @param {HTMLAudioElement} el */
function unload(el) {
  el.pause();
  el.removeAttribute('src');
  el.load();
}

/**
 * @typedef {Object} ActivePlayback
 * @property {number} playId
 * @property {number} scopeId
 * @property {number} resourceId
 * @property {HTMLAudioElement} el
 * @property {() => void} detach
 * @property {number | null} pendingStartSecs The start position that waits for metadata.
 */

/**
 * @typedef {Object} ResourceEntry
 * @property {number} scopeId
 * @property {string} url
 * @property {(() => void) | null} cancelMetadata Stops the metadata load of a probe.
 */

/**
 * @param {AudioClientOptions} options
 */
export function createAudioClient(options) {
  const env = /** @type {any} */ (globalThis);
  const wasm = options.wasm;
  const createAudio =
    options.createAudio ??
    (() => /** @type {HTMLAudioElement} */ (new env.Audio()));
  const AudioContextCtor =
    options.AudioContextCtor === undefined
      ? (env.AudioContext ?? env.webkitAudioContext ?? null)
      : options.AudioContextCtor;
  const urls = options.urls ?? env.URL;
  const BlobCtor = options.BlobCtor ?? env.Blob;
  const schedule = options.schedule ?? (task => queueMicrotask(task));

  /** @type {Map<number, ResourceEntry>} */
  const resources = new Map();
  /** @type {ActivePlayback | null} */
  let active = null;
  /** @type {BaseAudioContext | null} */
  let decodeContext = null;
  let disposed = false;

  /**
   * @param {number} playId
   * @param {'playing' | 'paused' | 'ended' | 'failed' | 'duration'} state
   * @param {number} positionSecs
   * @param {number} durationSecs
   * @param {string} message
   */
  function report(playId, state, positionSecs, durationSecs, message) {
    schedule(() => {
      if (!disposed) {
        wasm.deliver_audio_playback_state(
          playId,
          state,
          positionSecs,
          durationSecs,
          message
        );
      }
    });
  }

  function assertLive() {
    if (disposed) throw new Error('The audio client was disposed.');
  }

  /** @param {ActivePlayback} playback */
  function currentPosition(playback) {
    return playback.pendingStartSecs ?? playback.el.currentTime;
  }

  /**
   * Opens a resource from bytes that no longer view Wasm memory.
   * @param {number} scopeId @param {number} resourceId @param {string} mimeType
   * @param {Uint8Array} owned
   * @returns {ResourceEntry}
   */
  function openResource(scopeId, resourceId, mimeType, owned) {
    const blob = new BlobCtor([owned], {
      type: mimeType || DEFAULT_MIME_TYPE,
    });
    const entry = {
      scopeId,
      url: urls.createObjectURL(blob),
      cancelMetadata: null,
    };
    resources.set(resourceId, entry);
    return entry;
  }

  /** @param {number} resourceId */
  function closeResource(resourceId) {
    const entry = resources.get(resourceId);
    if (!entry) return;
    resources.delete(resourceId);
    entry.cancelMetadata?.();
    urls.revokeObjectURL(entry.url);
  }

  /** Unloads the playing element. Returns its position. */
  function unloadActive() {
    if (!active) return NaN;
    const playback = active;
    const position = currentPosition(playback);
    active = null;
    playback.detach();
    unload(playback.el);
    return position;
  }

  /** Unloads the playing element and reports where it paused. */
  function pauseActive() {
    const playId = active?.playId;
    if (playId === undefined) return;
    report(playId, 'paused', unloadActive(), NaN, '');
  }

  /**
   * Reads the duration of `entry` from element metadata. Closing the resource stops the load.
   * @param {ResourceEntry} entry
   * @returns {Promise<number>}
   */
  function loadDuration(entry) {
    return new Promise((resolve, reject) => {
      const el = createAudio();
      const finish = (/** @type {() => void} */ settle) => {
        entry.cancelMetadata = null;
        el.removeEventListener('loadedmetadata', onMetadata);
        el.removeEventListener('error', onError);
        el.removeAttribute('src');
        el.load();
        settle();
      };
      const onMetadata = () => {
        const duration = el.duration;
        finish(() => resolve(duration));
      };
      const onError = () => {
        const error = el.error;
        finish(() => reject(error ?? new Error(LOAD_FAILED)));
      };
      entry.cancelMetadata = () => finish(() => reject(new Error(LOAD_FAILED)));
      el.addEventListener('loadedmetadata', onMetadata);
      el.addEventListener('error', onError);
      el.preload = 'metadata';
      el.src = entry.url;
    });
  }

  /** @param {ArrayBuffer} buffer @returns {Promise<AudioBuffer>} */
  function decode(buffer) {
    return new Promise((resolve, reject) => {
      if (!AudioContextCtor) {
        throw new Error('AudioContext is unavailable.');
      }
      decodeContext ??= new AudioContextCtor();
      // WebKit before the promise form only calls back.
      const pending = decodeContext.decodeAudioData(buffer, resolve, reject);
      pending?.then?.(resolve, reject);
    });
  }

  /**
   * @param {number} resourceId
   * @param {ResourceEntry} entry
   * @param {ArrayBuffer} buffer
   */
  async function readProbe(resourceId, entry, buffer) {
    const [metadata, decoded] = await Promise.allSettled([
      loadDuration(entry),
      decode(buffer),
    ]);
    if (disposed || resources.get(resourceId) !== entry) return;
    const elementDuration =
      metadata.status === 'fulfilled' ? metadata.value : NaN;
    const audioBuffer = decoded.status === 'fulfilled' ? decoded.value : null;
    // `audio-media.ts` takes the element duration. A recording without one (`Infinity`)
    // takes the decoded duration.
    const duration =
      Number.isFinite(elementDuration) && elementDuration > 0
        ? elementDuration
        : (audioBuffer?.duration ?? NaN);
    if (!(Number.isFinite(duration) && duration > 0)) {
      const reason =
        decoded.status === 'rejected'
          ? decoded.reason
          : metadata.status === 'rejected'
            ? metadata.reason
            : null;
      wasm.deliver_audio_probe_error(
        resourceId,
        messageOf(reason, LOAD_FAILED)
      );
      return;
    }
    // A waveform that does not decode leaves a flat track, and the element still plays.
    const waveform = audioBuffer
      ? computeWaveform(audioBuffer.getChannelData(0))
      : new Float32Array(WAVEFORM_SAMPLES);
    wasm.deliver_audio_probe(resourceId, duration, waveform);
  }

  /**
   * Answers each probe once, also when reading it throws.
   * @param {number} resourceId
   * @param {ResourceEntry} entry
   * @param {ArrayBuffer} buffer
   */
  async function runProbe(resourceId, entry, buffer) {
    try {
      await readProbe(resourceId, entry, buffer);
    } catch (error) {
      if (disposed || resources.get(resourceId) !== entry) return;
      wasm.deliver_audio_probe_error(resourceId, messageOf(error, LOAD_FAILED));
    }
  }

  return {
    /**
     * @param {number} scopeId @param {number} resourceId @param {string} mimeType
     * @param {Uint8Array} bytes A view of Wasm memory, valid only during this call.
     */
    probe(scopeId, resourceId, mimeType, bytes) {
      assertLive();
      const open = resources.get(resourceId);
      const owned = bytes.slice();
      const entry = open ?? openResource(scopeId, resourceId, mimeType, owned);
      // `decodeAudioData` detaches its buffer. When a playback opened the Blob already, the
      // decode takes this copy. Otherwise the Blob keeps it and the decode gets a second one.
      void runProbe(resourceId, entry, (open ? owned : owned.slice()).buffer);
    },

    /**
     * Pauses the playing element of any scope, then plays `resourceId` from `startSecs`.
     * @param {number} scopeId @param {number} playId @param {number} resourceId
     * @param {string} mimeType @param {Uint8Array} bytes @param {number} startSecs
     * @param {number} rate
     */
    play(scopeId, playId, resourceId, mimeType, bytes, startSecs, rate) {
      assertLive();
      pauseActive();
      const entry =
        resources.get(resourceId) ??
        openResource(scopeId, resourceId, mimeType, bytes.slice());
      const el = createAudio();
      /** @type {ActivePlayback} */
      const playback = {
        playId,
        scopeId,
        resourceId,
        el,
        detach: () => undefined,
        pendingStartSecs: null,
      };
      const handlers = {
        loadedmetadata: () => {
          const duration = el.duration;
          if (playback.pendingStartSecs !== null) {
            const end = Number.isFinite(duration) ? duration : Infinity;
            el.currentTime = Math.min(playback.pendingStartSecs, end);
            playback.pendingStartSecs = null;
          }
          if (Number.isFinite(duration) && duration > 0) {
            report(playId, 'duration', NaN, duration, '');
          }
        },
        playing: () =>
          report(playId, 'playing', currentPosition(playback), NaN, ''),
        // A pause that the browser makes (a media key, a lost audio device) ends this
        // playback as a pause from the editor does.
        pause: () => {
          if (!el.ended && active === playback) pauseActive();
        },
        ended: () => {
          const position = currentPosition(playback);
          const duration = el.duration;
          if (active === playback) unloadActive();
          report(playId, 'ended', position, duration, '');
        },
        error: () => {
          const message = messageOf(el.error, PLAY_FAILED);
          if (active === playback) unloadActive();
          report(playId, 'failed', NaN, NaN, message);
        },
      };
      const names = /** @type {(keyof typeof handlers)[]} */ (
        Object.keys(handlers)
      );
      for (const name of names) el.addEventListener(name, handlers[name]);
      playback.detach = () => {
        for (const name of names) el.removeEventListener(name, handlers[name]);
      };
      active = playback;
      keepPitch(el);
      el.preload = 'auto';
      el.src = entry.url;
      // A load resets `playbackRate` to the default rate.
      el.defaultPlaybackRate = rate;
      el.playbackRate = rate;
      const start = Math.max(0, startSecs);
      if (start > 0 && el.readyState < 1) {
        playback.pendingStartSecs = start;
      } else if (start > 0) {
        el.currentTime = start;
      }
      // `play()` runs in the same turn as the press, so the browser counts the gesture.
      el.play()?.catch(() => {
        if (active === playback) pauseActive();
      });
    },

    /**
     * Pauses `playId` and returns its position. The caller records it, so no report follows.
     * @param {number} playId
     * @returns {number} `NaN` unless `playId` plays.
     */
    pause(playId) {
      return active?.playId === playId ? unloadActive() : NaN;
    },

    /** @param {number} playId */
    stop(playId) {
      if (active?.playId === playId) unloadActive();
    },

    /** @param {number} playId @param {number} positionSecs */
    seek(playId, positionSecs) {
      if (active?.playId !== playId) return;
      const target = Math.max(0, positionSecs);
      if (active.pendingStartSecs !== null || active.el.readyState < 1) {
        active.pendingStartSecs = target;
        return;
      }
      const { el } = active;
      const end = Number.isFinite(el.duration) ? el.duration : Infinity;
      el.currentTime = Math.min(target, end);
    },

    /** @param {number} playId @param {number} rate */
    setRate(playId, rate) {
      if (active?.playId !== playId) return;
      active.el.defaultPlaybackRate = rate;
      active.el.playbackRate = rate;
    },

    /** @param {number} playId @returns {number} `NaN` unless `playId` plays. */
    position(playId) {
      return active?.playId === playId ? currentPosition(active) : NaN;
    },

    /** @param {number} resourceId */
    invalidate(resourceId) {
      if (active?.resourceId === resourceId) pauseActive();
      closeResource(resourceId);
    },

    /** @param {number} scopeId */
    releaseScope(scopeId) {
      if (active?.scopeId === scopeId) unloadActive();
      for (const [resourceId, entry] of resources) {
        if (entry.scopeId === scopeId) closeResource(resourceId);
      }
    },

    dispose() {
      if (disposed) return;
      disposed = true;
      unloadActive();
      for (const resourceId of resources.keys()) closeResource(resourceId);
      const context = /** @type {AudioContext | null} */ (decodeContext);
      decodeContext = null;
      context?.close?.().catch(() => undefined);
    },

    /** Open Blob URLs, for tests. */
    get openUrls() {
      return [...resources.values()].map(entry => entry.url);
    },
  };
}

/** @type {WeakMap<object, () => void>} */
const installedBridges = new WeakMap();

/**
 * Installs the audio client for the Rust host as `globalThis.__affineAudioHost` before the
 * Wasm view mounts. It first disposes a client of an earlier mount, also when the new Wasm
 * build has no audio exports. A page that leaves for good disposes it.
 *
 * @param {any} env The window.
 * @param {Partial<AudioWasmExports>} wasm
 * @returns {() => void} Disposes the client.
 */
export function installAudioHostBridge(env, wasm) {
  installedBridges.get(env)?.();
  if (
    typeof wasm?.deliver_audio_probe !== 'function' ||
    typeof wasm.deliver_audio_probe_error !== 'function' ||
    typeof wasm.deliver_audio_playback_state !== 'function' ||
    typeof env?.Audio !== 'function'
  ) {
    return () => undefined;
  }
  const client = createAudioClient({
    wasm: /** @type {AudioWasmExports} */ (wasm),
    createAudio: () => new env.Audio(),
    AudioContextCtor: env.AudioContext ?? env.webkitAudioContext ?? null,
    urls: env.URL,
    BlobCtor: env.Blob,
  });
  /** @param {PageTransitionEvent} event */
  const onPageHide = event => {
    if (!event.persisted) dispose();
  };
  function dispose() {
    if (installedBridges.get(env) === dispose) installedBridges.delete(env);
    env.removeEventListener?.('pagehide', onPageHide);
    client.dispose();
    if (env.__affineAudioHost === client) delete env.__affineAudioHost;
  }
  installedBridges.set(env, dispose);
  env.__affineAudioHost = client;
  env.addEventListener?.('pagehide', onPageHide);
  return dispose;
}
