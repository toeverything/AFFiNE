// Zero-dependency Chromium CDP driver for `scripts/riir/`.
// Uses Node 22+ built-in WebSocket, fetch, and child_process to drive a local
// system Chromium or an existing `--cdp-url` endpoint without Playwright.

import { spawn } from 'node:child_process';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';

const LINUX_CHROMIUM_PATHS = [
  '/usr/bin/chromium',
  '/usr/bin/chromium-browser',
  '/usr/bin/google-chrome',
  '/usr/bin/google-chrome-stable',
];

const DARWIN_CHROMIUM_PATHS = [
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/Applications/Chromium.app/Contents/MacOS/Chromium',
  '/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary',
];

const MODIFIER_BITS = new Map([
  ['Alt', 1],
  ['Control', 2],
  ['Meta', 4],
  ['Shift', 8],
]);

const SPECIAL_KEYS = new Map([
  [
    'Enter',
    { key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' },
  ],
  ['Escape', { key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 }],
  [
    'Backspace',
    { key: 'Backspace', code: 'Backspace', windowsVirtualKeyCode: 8 },
  ],
  ['Tab', { key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 }],
  [' ', { key: ' ', code: 'Space', windowsVirtualKeyCode: 32, text: ' ' }],
  ['ArrowUp', { key: 'ArrowUp', code: 'ArrowUp', windowsVirtualKeyCode: 38 }],
  [
    'ArrowDown',
    { key: 'ArrowDown', code: 'ArrowDown', windowsVirtualKeyCode: 40 },
  ],
  [
    'ArrowLeft',
    { key: 'ArrowLeft', code: 'ArrowLeft', windowsVirtualKeyCode: 37 },
  ],
  [
    'ArrowRight',
    { key: 'ArrowRight', code: 'ArrowRight', windowsVirtualKeyCode: 39 },
  ],
  ['Delete', { key: 'Delete', code: 'Delete', windowsVirtualKeyCode: 46 }],
  ['Home', { key: 'Home', code: 'Home', windowsVirtualKeyCode: 36 }],
  ['End', { key: 'End', code: 'End', windowsVirtualKeyCode: 35 }],
  ['PageUp', { key: 'PageUp', code: 'PageUp', windowsVirtualKeyCode: 33 }],
  [
    'PageDown',
    { key: 'PageDown', code: 'PageDown', windowsVirtualKeyCode: 34 },
  ],
  [
    'Control',
    { key: 'Control', code: 'ControlLeft', windowsVirtualKeyCode: 17 },
  ],
  ['Alt', { key: 'Alt', code: 'AltLeft', windowsVirtualKeyCode: 18 }],
  ['Shift', { key: 'Shift', code: 'ShiftLeft', windowsVirtualKeyCode: 16 }],
  ['Meta', { key: 'Meta', code: 'MetaLeft', windowsVirtualKeyCode: 91 }],
]);

const PUNCTUATION_KEYS = new Map([
  ['/', { code: 'Slash', windowsVirtualKeyCode: 191 }],
  ['?', { code: 'Slash', windowsVirtualKeyCode: 191 }],
  ['.', { code: 'Period', windowsVirtualKeyCode: 190 }],
  ['>', { code: 'Period', windowsVirtualKeyCode: 190 }],
  [',', { code: 'Comma', windowsVirtualKeyCode: 188 }],
  ['<', { code: 'Comma', windowsVirtualKeyCode: 188 }],
  ['-', { code: 'Minus', windowsVirtualKeyCode: 189 }],
  ['_', { code: 'Minus', windowsVirtualKeyCode: 189 }],
  ['=', { code: 'Equal', windowsVirtualKeyCode: 187 }],
  ['+', { code: 'Equal', windowsVirtualKeyCode: 187 }],
  [';', { code: 'Semicolon', windowsVirtualKeyCode: 186 }],
  [':', { code: 'Semicolon', windowsVirtualKeyCode: 186 }],
  ["'", { code: 'Quote', windowsVirtualKeyCode: 222 }],
  ['"', { code: 'Quote', windowsVirtualKeyCode: 222 }],
  ['[', { code: 'BracketLeft', windowsVirtualKeyCode: 219 }],
  ['{', { code: 'BracketLeft', windowsVirtualKeyCode: 219 }],
  [']', { code: 'BracketRight', windowsVirtualKeyCode: 221 }],
  ['}', { code: 'BracketRight', windowsVirtualKeyCode: 221 }],
  ['\\', { code: 'Backslash', windowsVirtualKeyCode: 220 }],
  ['|', { code: 'Backslash', windowsVirtualKeyCode: 220 }],
  ['`', { code: 'Backquote', windowsVirtualKeyCode: 192 }],
  ['~', { code: 'Backquote', windowsVirtualKeyCode: 192 }],
]);

const MAX_STDERR_BYTES = 4096;

/**
 * Resolves a Chromium executable path in priority order:
 * explicit `--chromium` -> `RIIR_CHROMIUM_EXECUTABLE` ->
 * `PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH` -> platform system paths.
 */
export function resolveChromiumExecutable({
  explicitPath = null,
  env = process.env,
  platform = process.platform,
  existsFn = existsSync,
} = {}) {
  const envCandidates = [
    explicitPath,
    env?.RIIR_CHROMIUM_EXECUTABLE,
    env?.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH,
  ].filter(v => typeof v === 'string' && v.trim().length > 0);

  for (const candidate of envCandidates) {
    if (existsFn(candidate)) return candidate;
    if (candidate === explicitPath) {
      throw new Error(`Chromium executable not found at "${candidate}"`);
    }
  }

  const systemCandidates =
    platform === 'darwin'
      ? [...DARWIN_CHROMIUM_PATHS, ...LINUX_CHROMIUM_PATHS]
      : [...LINUX_CHROMIUM_PATHS, ...DARWIN_CHROMIUM_PATHS];

  for (const candidate of systemCandidates) {
    if (existsFn(candidate)) return candidate;
  }
  return null;
}

/**
 * Builds the browser-side virtual clock script installed via
 * `Page.addScriptToEvaluateOnNewDocument`.
 */
export function buildVirtualClockInitScript(epochMs) {
  return `(() => {
  if (window.__riirClock) {
    window.__riirClock.pauseAt(${JSON.stringify(epochMs)});
    return;
  }
  const OrigDate = Date;
  const origPerf = window.performance;
  let currentMs = ${JSON.stringify(epochMs)};
  let dateOffsetMs = 0;
  const originMs = currentMs;
  let nextFrameAt = currentMs + 16;
  let nextTimerId = 1;
  let nextRafId = 1;
  const timers = new Map();
  const rafs = new Map();

  function FakeDate(...args) {
    if (!(this instanceof FakeDate)) {
      return new OrigDate(currentMs + dateOffsetMs).toString();
    }
    if (args.length === 0) return new OrigDate(currentMs + dateOffsetMs);
    return new OrigDate(...args);
  }
  FakeDate.prototype = OrigDate.prototype;
  Object.setPrototypeOf(FakeDate, OrigDate);
  FakeDate.now = () => currentMs + dateOffsetMs;
  FakeDate.parse = OrigDate.parse;
  FakeDate.UTC = OrigDate.UTC;
  window.Date = FakeDate;

  if (origPerf) {
    try {
      Object.defineProperty(origPerf, 'now', {
        configurable: true,
        writable: true,
        value: () => currentMs - originMs,
      });
    } catch {
      // ignore read-only performance.now in restricted realms
    }
  }

  window.setTimeout = (fn, delay = 0, ...args) => {
    const id = nextTimerId++;
    const ms = Math.max(0, Number(delay) || 0);
    timers.set(id, { id, fn, args, due: currentMs + ms, interval: null });
    return id;
  };
  window.clearTimeout = id => {
    timers.delete(Number(id));
  };
  window.setInterval = (fn, delay = 0, ...args) => {
    const id = nextTimerId++;
    const ms = Math.max(1, Number(delay) || 0);
    timers.set(id, { id, fn, args, due: currentMs + ms, interval: ms });
    return id;
  };
  window.clearInterval = id => {
    timers.delete(Number(id));
  };
  window.requestAnimationFrame = cb => {
    if (rafs.size === 0 && nextFrameAt <= currentMs) {
      nextFrameAt = currentMs + 16;
    }
    const id = nextRafId++;
    rafs.set(id, cb);
    return id;
  };
  window.cancelAnimationFrame = id => {
    rafs.delete(Number(id));
  };

  const invoke = (fn, args) => {
    try {
      if (typeof fn === 'function') {
        fn(...args);
      } else if (typeof fn === 'string') {
        (0, eval)(fn);
      }
    } catch (err) {
      console.error(err);
    }
  };

  window.__riirClock = {
    now: () => currentMs + dateOffsetMs,
    setSystemTime(ms) {
      dateOffsetMs = Number(ms) - currentMs;
    },
    pauseAt(ms) {
      currentMs = Number(ms);
      dateOffsetMs = 0;
      if (nextFrameAt <= currentMs) {
        nextFrameAt = currentMs + 16;
      }
    },
    async runFor(ms) {
      const targetMs = currentMs + Math.max(0, Number(ms) || 0);
      const maxIterations = 10000;
      for (let iter = 0; iter < maxIterations; iter++) {
        let earliestTimer = null;
        for (const t of timers.values()) {
          if (
            t.due <= targetMs &&
            (!earliestTimer || t.due < earliestTimer.due)
          ) {
            earliestTimer = t;
          }
        }
        if (rafs.size > 0 && nextFrameAt < currentMs) {
          nextFrameAt = currentMs + 16;
        }
        const hasRaf = rafs.size > 0 && nextFrameAt <= targetMs;
        if (!earliestTimer && !hasRaf) {
          currentMs = targetMs;
          if (rafs.size === 0 && nextFrameAt < currentMs) {
            nextFrameAt = currentMs + 16;
          }
          await Promise.resolve();
          return currentMs;
        }
        if (hasRaf && (!earliestTimer || nextFrameAt <= earliestTimer.due)) {
          currentMs = Math.max(currentMs, nextFrameAt);
          nextFrameAt = currentMs + 16;
          const batch = [...rafs.entries()];
          rafs.clear();
          const ts = currentMs - originMs;
          for (const [, cb] of batch) {
            invoke(cb, [ts]);
          }
        } else if (earliestTimer) {
          currentMs = Math.max(currentMs, earliestTimer.due);
          if (earliestTimer.interval !== null) {
            earliestTimer.due = currentMs + earliestTimer.interval;
          } else {
            timers.delete(earliestTimer.id);
          }
          invoke(earliestTimer.fn, earliestTimer.args);
        }
        await Promise.resolve();
      }
      throw new Error(
        'Virtual clock exceeded maxIterations (' +
          maxIterations +
          ') before reaching ' +
          targetMs
      );
    },
  };
})();`;
}

export function keyDescriptor(key) {
  const special = SPECIAL_KEYS.get(key);
  if (special) return special;
  if (key.length === 1) {
    const punct = PUNCTUATION_KEYS.get(key);
    if (punct) {
      return {
        key,
        code: punct.code,
        windowsVirtualKeyCode: punct.windowsVirtualKeyCode,
        text: key,
      };
    }
    const upper = key.toUpperCase();
    const charCode = upper.charCodeAt(0);
    if (charCode >= 65 && charCode <= 90) {
      return {
        key,
        code: `Key${upper}`,
        windowsVirtualKeyCode: charCode,
        text: key,
      };
    }
    if (charCode >= 48 && charCode <= 57) {
      return {
        key,
        code: `Digit${upper}`,
        windowsVirtualKeyCode: charCode,
        text: key,
      };
    }
    return {
      key,
      code: '',
      windowsVirtualKeyCode: 0,
      text: key,
    };
  }
  return { key, code: key, windowsVirtualKeyCode: 0 };
}

function modifierBitmask(modifiers = []) {
  let mask = 0;
  for (const mod of modifiers) {
    mask |= MODIFIER_BITS.get(mod) ?? 0;
  }
  return mask;
}

/**
 * Low-level CDP JSON-RPC client over WebSocket with handshake and command timeouts.
 */
export function createCdpConnection(
  wsUrl,
  {
    WebSocketImpl = globalThis.WebSocket,
    connectTimeoutMs = 15000,
    commandTimeoutMs = 30000,
  } = {}
) {
  if (typeof WebSocketImpl !== 'function') {
    throw new Error('Node 22+ built-in WebSocket is required for CDP driver');
  }
  return new Promise((resolveConn, rejectConn) => {
    const ws = new WebSocketImpl(wsUrl);
    let nextId = 1;
    let opened = false;
    let closed = false;
    const pending = new Map();
    const listeners = new Map();
    const activeWaiters = new Set();

    const connectTimer = setTimeout(() => {
      if (opened) return;
      closed = true;
      try {
        ws.close();
      } catch {
        // ignore
      }
      rejectConn(
        new Error(
          `Timed out connecting to CDP WebSocket (${wsUrl}) after ${connectTimeoutMs}ms`
        )
      );
    }, connectTimeoutMs);
    connectTimer.unref?.();

    const failAll = err => {
      for (const entry of pending.values()) {
        clearTimeout(entry.timer);
        entry.reject(err);
      }
      pending.clear();
      for (const failWaiter of activeWaiters) {
        failWaiter(err);
      }
      activeWaiters.clear();
    };

    const onOpen = () => {
      clearTimeout(connectTimer);
      opened = true;
      resolveConn(conn);
    };

    const onError = evt => {
      clearTimeout(connectTimer);
      const msg = evt?.message ?? evt?.error?.message ?? 'CDP WebSocket error';
      const err = new Error(msg);
      if (!opened) {
        rejectConn(err);
      } else {
        failAll(err);
      }
    };

    const onClose = () => {
      clearTimeout(connectTimer);
      closed = true;
      if (!opened) {
        rejectConn(new Error('CDP WebSocket closed before open'));
      }
      failAll(new Error('CDP WebSocket closed'));
    };

    const onMessage = evt => {
      const raw = typeof evt === 'string' ? evt : String(evt?.data ?? '');
      let msg;
      try {
        msg = JSON.parse(raw);
      } catch {
        return;
      }
      if (msg.id !== undefined) {
        const entry = pending.get(msg.id);
        if (!entry) return;
        pending.delete(msg.id);
        clearTimeout(entry.timer);
        if (msg.error) {
          entry.reject(
            new Error(
              `CDP ${entry.method} failed (${msg.error.code ?? 'err'}): ${msg.error.message}`
            )
          );
        } else {
          entry.resolve(msg.result ?? {});
        }
        return;
      }
      if (msg.method) {
        if (msg.method === 'Inspector.targetCrashed') {
          failAll(new Error('CDP target crashed'));
        }
        const handlers = listeners.get(msg.method);
        if (handlers) {
          for (const handler of handlers) {
            handler(msg.params ?? {}, msg.sessionId);
          }
        }
      }
    };

    if (typeof ws.addEventListener === 'function') {
      ws.addEventListener('open', onOpen);
      ws.addEventListener('error', onError);
      ws.addEventListener('close', onClose);
      ws.addEventListener('message', onMessage);
    } else if (typeof ws.on === 'function') {
      ws.on('open', onOpen);
      ws.on('error', onError);
      ws.on('close', onClose);
      ws.on('message', onMessage);
    } else {
      clearTimeout(connectTimer);
      rejectConn(new Error('Unsupported WebSocket implementation'));
      return;
    }

    const conn = {
      send(
        method,
        params = {},
        sessionId,
        { timeoutMs = commandTimeoutMs } = {}
      ) {
        if (closed) {
          return Promise.reject(
            new Error(`CDP connection closed before ${method}`)
          );
        }
        const id = nextId++;
        const payload = sessionId
          ? { id, method, params, sessionId }
          : { id, method, params };
        return new Promise((resolve, reject) => {
          const timer = setTimeout(() => {
            pending.delete(id);
            reject(new Error(`CDP ${method} timed out after ${timeoutMs}ms`));
          }, timeoutMs);
          timer.unref?.();
          pending.set(id, { resolve, reject, method, timer });
          try {
            ws.send(JSON.stringify(payload));
          } catch (err) {
            pending.delete(id);
            clearTimeout(timer);
            reject(err);
          }
        });
      },
      on(method, handler) {
        if (!listeners.has(method)) listeners.set(method, new Set());
        listeners.get(method).add(handler);
        return () => listeners.get(method)?.delete(handler);
      },
      createEventWaiter(method, { sessionId, timeoutMs = 15000 } = {}) {
        let settled = false;
        let off = () => {};
        let timer = null;
        let resolveFn;
        let rejectFn;
        const fail = err => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          off();
          activeWaiters.delete(fail);
          rejectFn(err);
        };
        const promise = new Promise((resolve, reject) => {
          resolveFn = resolve;
          rejectFn = reject;
          if (closed) {
            settled = true;
            reject(new Error(`CDP connection closed before ${method}`));
            return;
          }
          activeWaiters.add(fail);
          timer = setTimeout(() => {
            fail(new Error(`Timed out waiting for CDP event ${method}`));
          }, timeoutMs);
          timer.unref?.();
          off = conn.on(method, (params, evSession) => {
            if (sessionId && evSession && evSession !== sessionId) return;
            if (settled) return;
            settled = true;
            clearTimeout(timer);
            off();
            activeWaiters.delete(fail);
            resolve(params);
          });
        });
        const cancel = () => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          off();
          activeWaiters.delete(fail);
          resolveFn(null);
        };
        return { promise, cancel };
      },
      async close() {
        clearTimeout(connectTimer);
        if (closed) return;
        closed = true;
        failAll(new Error('CDP connection closed'));
        try {
          ws.close();
        } catch {
          // ignore close errors
        }
      },
    };
  });
}

/**
 * Resolves an `http(s)://` or `ws(s)://` CDP endpoint into a WebSocket URL.
 */
export async function resolveCdpWebSocketUrl(
  cdpUrl,
  { fetchImpl = globalThis.fetch, timeoutMs = 10000 } = {}
) {
  if (/^wss?:\/\//i.test(cdpUrl)) {
    return cdpUrl;
  }
  if (/^https?:\/\//i.test(cdpUrl)) {
    if (typeof fetchImpl !== 'function') {
      throw new Error('fetch is required to resolve HTTP CDP endpoint');
    }
    const base = cdpUrl.replace(/\/+$/, '');
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    timer.unref?.();
    try {
      const res = await fetchImpl(`${base}/json/version`, {
        signal: controller.signal,
      });
      if (!res.ok) {
        throw new Error(
          `Failed to query CDP endpoint ${base}/json/version (HTTP ${res.status})`
        );
      }
      const data = await res.json();
      if (!data?.webSocketDebuggerUrl) {
        throw new Error(
          `CDP endpoint ${base}/json/version did not return webSocketDebuggerUrl`
        );
      }
      return data.webSocketDebuggerUrl;
    } finally {
      clearTimeout(timer);
    }
  }
  throw new Error(`Unsupported CDP URL "${cdpUrl}"; expected ws:// or http://`);
}

function isChildAlive(child) {
  return (
    Boolean(child) &&
    child.exitCode === null &&
    child.signalCode === null &&
    typeof child.pid === 'number' &&
    child.pid > 0
  );
}

/**
 * Spawns a headless system Chromium process and returns its DevTools WS URL
 * along with an exact-PID cleanup function.
 */
export async function launchChromiumProcess({
  executablePath,
  spawnImpl = spawn,
  timeoutMs = 15000,
  killGraceMs = 2000,
  noSandbox = process.getuid?.() === 0 ||
    process.env.RIIR_CHROMIUM_NO_SANDBOX === '1',
} = {}) {
  if (!executablePath) {
    throw new Error('executablePath is required to launch Chromium');
  }
  const userDataDir = mkdtempSync(join(tmpdir(), 'riir-cdp-profile-'));
  const args = [
    '--headless=new',
    '--remote-debugging-port=0',
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-gpu',
    '--disable-dev-shm-usage',
    '--disable-background-timer-throttling',
    '--disable-backgrounding-occluded-windows',
    '--disable-renderer-backgrounding',
    `--user-data-dir=${userDataDir}`,
  ];
  if (noSandbox) {
    args.push('--no-sandbox');
  }
  args.push('about:blank');

  let child;
  try {
    child = spawnImpl(executablePath, args, {
      stdio: ['ignore', 'ignore', 'pipe'],
    });
  } catch (err) {
    try {
      rmSync(userDataDir, { recursive: true, force: true });
    } catch {
      // ignore temp dir cleanup failure
    }
    throw new Error(
      `Failed to spawn Chromium (${executablePath}): ${err.message}`
    );
  }

  let profileRemoved = false;
  const removeProfile = () => {
    if (profileRemoved) return;
    profileRemoved = true;
    try {
      rmSync(userDataDir, { recursive: true, force: true });
    } catch {
      // ignore temp profile cleanup error
    }
  };

  let sigHandlersDetached = false;
  const signalHandlers = new Map();

  const detachProcessHooks = () => {
    if (sigHandlersDetached) return;
    sigHandlersDetached = true;
    process.off('exit', syncExitFallback);
    for (const [sig, fn] of signalHandlers) {
      process.off(sig, fn);
    }
    signalHandlers.clear();
  };

  const syncExitFallback = () => {
    detachProcessHooks();
    if (isChildAlive(child)) {
      try {
        child.kill('SIGKILL');
      } catch {
        // ignore
      }
    }
    removeProfile();
  };

  process.once('exit', syncExitFallback);
  for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
    const handler = () => {
      syncExitFallback();
      process.kill(process.pid, sig);
    };
    signalHandlers.set(sig, handler);
    process.once(sig, handler);
  }

  const stopChildAndClean = async () => {
    detachProcessHooks();
    if (isChildAlive(child)) {
      await new Promise((resolve, reject) => {
        let forceTimer = null;
        let hardTimer = null;
        const onExit = () => {
          clearTimeout(forceTimer);
          clearTimeout(hardTimer);
          resolve();
        };
        child.once('exit', onExit);
        try {
          child.kill('SIGTERM');
        } catch {
          child.off('exit', onExit);
          resolve();
          return;
        }
        forceTimer = setTimeout(() => {
          if (isChildAlive(child)) {
            try {
              child.kill('SIGKILL');
            } catch {
              // ignore
            }
          }
        }, killGraceMs);
        hardTimer = setTimeout(() => {
          child.off('exit', onExit);
          if (isChildAlive(child)) {
            reject(
              new Error(
                `Chromium child (pid=${child.pid}) did not exit after SIGTERM/SIGKILL`
              )
            );
          } else {
            resolve();
          }
        }, killGraceMs + 1500);
      });
    }
    removeProfile();
  };

  const wsUrl = await new Promise((resolve, reject) => {
    let stderrBuf = '';
    let lineTail = '';
    let settled = false;

    const cleanupStartup = () => {
      clearTimeout(timer);
      child.stderr?.off?.('data', onData);
      child.off?.('error', onError);
      child.off?.('exit', onExit);
    };

    const failStartup = err => {
      if (settled) return;
      settled = true;
      cleanupStartup();
      stopChildAndClean().then(
        () => reject(err),
        () => reject(err)
      );
    };

    const timer = setTimeout(() => {
      failStartup(
        new Error(
          `Timed out waiting for Chromium DevTools endpoint (${executablePath}). stderr: ${stderrBuf.slice(-400)}`
        )
      );
    }, timeoutMs);
    timer.unref?.();

    const onError = err => {
      failStartup(
        new Error(
          `Failed to spawn Chromium (${executablePath}): ${err.message}`
        )
      );
    };

    const onExit = (code, signal) => {
      failStartup(
        new Error(
          `Chromium exited before DevTools was ready (code=${code}, signal=${signal}). stderr: ${stderrBuf.slice(-400)}`
        )
      );
    };

    const onData = chunk => {
      const text = String(chunk);
      stderrBuf += text;
      if (stderrBuf.length > MAX_STDERR_BYTES) {
        stderrBuf = stderrBuf.slice(-MAX_STDERR_BYTES);
      }
      const combined = lineTail + text;
      const lines = combined.split(/\r?\n/);
      lineTail = lines.pop() ?? '';
      if (lineTail.length > MAX_STDERR_BYTES) {
        lineTail = lineTail.slice(-MAX_STDERR_BYTES);
      }
      for (const line of lines) {
        const match = line.match(/DevTools listening on (ws:\/\/\S+)/);
        if (match) {
          settled = true;
          cleanupStartup();
          resolve(match[1]);
          return;
        }
      }
    };

    child.once('error', onError);
    child.once('exit', onExit);
    child.stderr?.on('data', onData);
  });

  return { wsUrl, child, userDataDir, close: stopChildAndClean };
}

/**
 * Adapts a CDP connection to the `page` interface consumed by `createVirtualClockDriver`.
 */
export async function createCdpPage(
  conn,
  {
    viewport = { width: 1280, height: 800 },
    scaleFactor = 1.0,
    theme = 'light',
    attachNewTarget = true,
    platform = process.platform,
    actionTimeoutMs = 10000,
    pollIntervalMs = 50,
  } = {}
) {
  let sessionId;
  let createdTargetId = null;

  if (attachNewTarget) {
    const created = await conn.send('Target.createTarget', {
      url: 'about:blank',
    });
    createdTargetId = created.targetId;
  }

  const send = (method, params = {}, opts) =>
    conn.send(method, params, sessionId, opts);

  try {
    if (createdTargetId) {
      const attached = await conn.send('Target.attachToTarget', {
        targetId: createdTargetId,
        flatten: true,
      });
      sessionId = attached.sessionId;
    }

    await send('Page.enable');
    await send('Page.bringToFront');
    await send('Runtime.enable');
    await send('DOM.enable');
    await send('Emulation.setDeviceMetricsOverride', {
      width: viewport.width,
      height: viewport.height,
      deviceScaleFactor: scaleFactor,
      mobile: false,
    });
    await send('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-color-scheme', value: theme }],
    });
  } catch (err) {
    if (createdTargetId) {
      try {
        await conn.send(
          'Target.closeTarget',
          { targetId: createdTargetId },
          undefined,
          { timeoutMs: 5000 }
        );
      } catch {
        // ignore rollback error
      }
    }
    throw err;
  }

  let mouseX = 0;
  let mouseY = 0;
  let activeButtons = 0;
  const heldModifiers = new Set();
  let installedClockEpoch = null;

  const evalExpression = async (expression, { awaitPromise = true } = {}) => {
    const res = await send('Runtime.evaluate', {
      expression,
      awaitPromise,
      returnByValue: true,
    });
    if (res.exceptionDetails) {
      const desc =
        res.exceptionDetails.exception?.description ??
        res.exceptionDetails.text ??
        'Runtime.evaluate exception';
      throw new Error(desc);
    }
    return res.result?.value;
  };

  const evaluate = async (fn, arg) => {
    const serializedArg = arg === undefined ? '' : JSON.stringify(arg);
    return evalExpression(`(${fn.toString()})(${serializedArg})`, {
      awaitPromise: true,
    });
  };

  const addInitScript = async source => {
    await send('Page.addScriptToEvaluateOnNewDocument', { source });
  };

  const currentModifiers = extra => {
    const all = new Set(heldModifiers);
    if (extra) {
      for (const m of extra) all.add(m);
    }
    return modifierBitmask(all);
  };

  const buttonBit = button => {
    if (button === 'right') return 2;
    if (button === 'middle') return 4;
    return 1;
  };

  const resolveBoxOnce = async (selector, scrollIntoView = false) => {
    return evaluate(
      ({ sel, scroll }) => {
        const el = document.querySelector(sel);
        if (!el) return null;
        if (scroll && typeof el.scrollIntoView === 'function') {
          el.scrollIntoView({
            block: 'center',
            inline: 'center',
            behavior: 'instant',
          });
        }
        const rect = el.getBoundingClientRect();
        return {
          x: rect.x,
          y: rect.y,
          width: rect.width,
          height: rect.height,
        };
      },
      { sel: selector, scroll: scrollIntoView }
    );
  };

  const waitForBox = async (
    selector,
    { scrollIntoView = false, timeoutMs = actionTimeoutMs } = {}
  ) => {
    const deadline = Date.now() + timeoutMs;
    while (true) {
      const box = await resolveBoxOnce(selector, scrollIntoView);
      if (box) return box;
      const remaining = deadline - Date.now();
      if (remaining <= 0) return null;
      await new Promise(resolve => {
        setTimeout(resolve, Math.min(pollIntervalMs, remaining));
      });
    }
  };

  const mouse = {
    async move(x, y) {
      mouseX = x;
      mouseY = y;
      await send('Input.dispatchMouseEvent', {
        type: 'mouseMoved',
        x,
        y,
        buttons: activeButtons,
        modifiers: currentModifiers(),
      });
    },
    async down({ button = 'left' } = {}) {
      activeButtons |= buttonBit(button);
      await send('Input.dispatchMouseEvent', {
        type: 'mousePressed',
        x: mouseX,
        y: mouseY,
        button,
        buttons: activeButtons,
        clickCount: 1,
        modifiers: currentModifiers(),
      });
    },
    async up({ button = 'left' } = {}) {
      activeButtons &= ~buttonBit(button);
      await send('Input.dispatchMouseEvent', {
        type: 'mouseReleased',
        x: mouseX,
        y: mouseY,
        button,
        buttons: activeButtons,
        clickCount: 1,
        modifiers: currentModifiers(),
      });
    },
    async wheel(dx, dy) {
      await send('Input.dispatchMouseEvent', {
        type: 'mouseWheel',
        x: mouseX,
        y: mouseY,
        deltaX: dx,
        deltaY: dy,
        modifiers: currentModifiers(),
      });
    },
  };

  const keyboard = {
    async down(key) {
      if (MODIFIER_BITS.has(key)) heldModifiers.add(key);
      const desc = keyDescriptor(key);
      const mods = currentModifiers();
      const printableText = (mods & ~8) === 0 ? desc.text : undefined;
      const params = {
        type: printableText ? 'keyDown' : 'rawKeyDown',
        key: desc.key,
        code: desc.code,
        windowsVirtualKeyCode: desc.windowsVirtualKeyCode,
        modifiers: mods,
      };
      if (printableText !== undefined) {
        params.text = printableText;
      }
      if (platform === 'darwin' && mods === 4 && key.toLowerCase() === 'a') {
        params.commands = ['selectAll'];
      }
      await send('Input.dispatchKeyEvent', params);
    },
    async up(key) {
      if (MODIFIER_BITS.has(key)) heldModifiers.delete(key);
      const desc = keyDescriptor(key);
      await send('Input.dispatchKeyEvent', {
        type: 'keyUp',
        key: desc.key,
        code: desc.code,
        windowsVirtualKeyCode: desc.windowsVirtualKeyCode,
        modifiers: currentModifiers(),
      });
    },
    async press(combo) {
      const parts = combo.split('+');
      const key = parts.pop();
      for (const mod of parts) {
        await keyboard.down(mod);
      }
      try {
        await keyboard.down(key);
        await keyboard.up(key);
      } finally {
        for (const mod of [...parts].reverse()) {
          await keyboard.up(mod);
        }
      }
    },
    async insertText(text) {
      await send('Input.insertText', { text });
    },
  };

  const clock = {
    async install({ time }) {
      installedClockEpoch = time;
      const script = buildVirtualClockInitScript(time);
      await addInitScript(script);
      await evalExpression(script, { awaitPromise: false });
    },
    async pauseAt(time) {
      if (time !== installedClockEpoch) {
        await addInitScript(
          `if (!window.__riirClock) throw new Error('Virtual clock is not installed'); window.__riirClock.pauseAt(${JSON.stringify(time)});`
        );
      }
      await evalExpression(
        `(() => { if (!window.__riirClock) throw new Error('Virtual clock is not installed'); window.__riirClock.pauseAt(${JSON.stringify(time)}); })()`,
        { awaitPromise: false }
      );
    },
    async setSystemTime(time) {
      await evalExpression(
        `(() => { if (!window.__riirClock) throw new Error('Virtual clock is not installed'); window.__riirClock.setSystemTime(${JSON.stringify(time)}); })()`,
        { awaitPromise: false }
      );
    },
    async runFor(ms) {
      await evalExpression(
        `(() => { if (!window.__riirClock) throw new Error('Virtual clock is not installed'); return window.__riirClock.runFor(${JSON.stringify(ms)}); })()`,
        { awaitPromise: true }
      );
    },
  };

  const locator = selector => ({
    first() {
      return {
        async boundingBox() {
          return waitForBox(selector, { scrollIntoView: false });
        },
        async hover() {
          const box = await waitForBox(selector, { scrollIntoView: true });
          if (!box) {
            throw new Error(
              `target "${selector}" not found for hover within ${actionTimeoutMs}ms`
            );
          }
          await mouse.move(box.x + box.width / 2, box.y + box.height / 2);
        },
        async click({ button = 'left', clickCount = 1, modifiers = [] } = {}) {
          const box = await waitForBox(selector, { scrollIntoView: true });
          if (!box) {
            throw new Error(
              `target "${selector}" not found for click within ${actionTimeoutMs}ms`
            );
          }
          const x = box.x + box.width / 2;
          const y = box.y + box.height / 2;
          const modMask = currentModifiers(modifiers);
          mouseX = x;
          mouseY = y;
          await send('Input.dispatchMouseEvent', {
            type: 'mouseMoved',
            x,
            y,
            modifiers: modMask,
          });
          for (let i = 1; i <= clickCount; i++) {
            await send('Input.dispatchMouseEvent', {
              type: 'mousePressed',
              x,
              y,
              button,
              buttons: buttonBit(button),
              clickCount: i,
              modifiers: modMask,
            });
            await send('Input.dispatchMouseEvent', {
              type: 'mouseReleased',
              x,
              y,
              button,
              buttons: 0,
              clickCount: i,
              modifiers: modMask,
            });
          }
        },
      };
    },
  });

  const page = {
    clock,
    mouse,
    keyboard,
    locator,
    evaluate,
    addInitScript,
    async setViewportSize(size) {
      await send('Emulation.setDeviceMetricsOverride', {
        width: size.width,
        height: size.height,
        deviceScaleFactor: scaleFactor,
        mobile: false,
      });
    },
    async goto(
      url,
      { waitUntil = 'domcontentloaded', timeoutMs = 15000 } = {}
    ) {
      const eventName =
        waitUntil === 'load'
          ? 'Page.loadEventFired'
          : 'Page.domContentEventFired';
      const waiter = conn.createEventWaiter(eventName, {
        sessionId,
        timeoutMs,
      });
      // Prevent unhandledRejection if waiter rejects while Page.navigate is in flight.
      waiter.promise.catch(() => {});
      try {
        const nav = await send('Page.navigate', { url });
        if (nav.errorText) {
          throw new Error(`Navigation to "${url}" failed: ${nav.errorText}`);
        }
        await waiter.promise;
      } finally {
        waiter.cancel();
      }
    },
    async screenshot({ path } = {}) {
      const res = await send('Page.captureScreenshot', { format: 'png' });
      const buf = Buffer.from(res.data, 'base64');
      if (path) {
        mkdirSync(dirname(path), { recursive: true });
        writeFileSync(path, buf);
      }
      return buf;
    },
    async close() {
      if (createdTargetId) {
        const targetId = createdTargetId;
        createdTargetId = null;
        try {
          await conn.send('Target.closeTarget', { targetId }, undefined, {
            timeoutMs: 5000,
          });
        } catch {
          // target may already be closed
        }
      }
    },
  };

  return page;
}

/**
 * Opens a CDP browser session (either connecting to `cdpUrl` or spawning local Chromium)
 * and returns `{ page, close }`. Always cleans up the spawned process on error.
 */
export async function openCdpBrowser({
  cdpUrl = null,
  chromiumPath = null,
  viewport = { width: 1280, height: 800 },
  scaleFactor = 1.0,
  theme = 'light',
  env = process.env,
  platform = process.platform,
  existsFn = existsSync,
  spawnImpl = spawn,
  WebSocketImpl = globalThis.WebSocket,
  fetchImpl = globalThis.fetch,
  actionTimeoutMs = 10000,
  killGraceMs = 2000,
} = {}) {
  let launched = null;
  let conn = null;
  let page = null;

  try {
    let wsUrl;
    let attachNewTarget = true;
    const effectiveCdpUrl = cdpUrl ?? env?.RIIR_CDP_URL ?? null;

    if (effectiveCdpUrl) {
      wsUrl = await resolveCdpWebSocketUrl(effectiveCdpUrl, { fetchImpl });
      attachNewTarget = !/\/devtools\/page\//i.test(wsUrl);
    } else {
      const executablePath = resolveChromiumExecutable({
        explicitPath: chromiumPath,
        env,
        platform,
        existsFn,
      });
      if (!executablePath) {
        throw new Error(
          'No Chromium executable found; pass --chromium <path>, --cdp-url <url>, or set RIIR_CHROMIUM_EXECUTABLE'
        );
      }
      launched = await launchChromiumProcess({
        executablePath,
        spawnImpl,
        killGraceMs,
      });
      wsUrl = launched.wsUrl;
      attachNewTarget = !/\/devtools\/page\//i.test(wsUrl);
    }

    conn = await createCdpConnection(wsUrl, { WebSocketImpl });
    page = await createCdpPage(conn, {
      viewport,
      scaleFactor,
      theme,
      attachNewTarget,
      platform,
      actionTimeoutMs,
    });

    const close = async () => {
      try {
        await page?.close();
      } finally {
        try {
          await conn?.close();
        } finally {
          await launched?.close();
        }
      }
    };
    return { page, close };
  } catch (err) {
    try {
      await page?.close();
    } catch {
      // ignore
    }
    try {
      await conn?.close();
    } catch {
      // ignore
    }
    try {
      await launched?.close();
    } catch {
      // ignore
    }
    throw err;
  }
}
