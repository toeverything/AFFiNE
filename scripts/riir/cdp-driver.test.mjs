import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import vm from 'node:vm';

import {
  buildVirtualClockInitScript,
  createCdpConnection,
  createCdpPage,
  keyDescriptor,
  launchChromiumProcess,
  openCdpBrowser,
  resolveCdpWebSocketUrl,
  resolveChromiumExecutable,
} from './cdp-driver.mjs';
import { createVirtualClockDriver, resolveJsSnapshot } from './js-driver.mjs';
import { loadScenario } from './parity-schema.mjs';
import {
  createLiveDriverForUrl,
  inferWaitReadySelector,
  parseCliArgs,
  resolveWaitReadySelector,
} from './run-parity.mjs';

function createMockWebSocketClass({ onSend, failConnect = false } = {}) {
  const sent = [];
  const sockets = [];

  class MockWebSocket extends EventTarget {
    constructor(url) {
      super();
      this.url = url;
      this.closed = false;
      sockets.push(this);
      queueMicrotask(() => {
        if (failConnect) {
          this.dispatchEvent(
            Object.assign(new Event('error'), {
              message: 'ECONNREFUSED mock CDP',
            })
          );
          return;
        }
        this.dispatchEvent(new Event('open'));
      });
    }

    send(raw) {
      const msg = JSON.parse(raw);
      sent.push(msg);
      if (onSend) {
        onSend(msg, this);
      }
    }

    emitJson(obj) {
      const ev = new MessageEvent('message', { data: JSON.stringify(obj) });
      this.dispatchEvent(ev);
    }

    close() {
      if (this.closed) return;
      this.closed = true;
      this.dispatchEvent(new Event('close'));
    }
  }

  return { MockWebSocket, sent, sockets };
}

void test('resolveChromiumExecutable follows explicit -> env -> platform priority', () => {
  const cases = [
    {
      name: 'explicit path wins over env and system paths',
      args: {
        explicitPath: '/custom/chrome',
        env: {
          RIIR_CHROMIUM_EXECUTABLE: '/env/chromium',
          PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH: '/pw/chromium',
        },
        platform: 'linux',
        present: ['/custom/chrome', '/env/chromium', '/usr/bin/chromium'],
      },
      expected: '/custom/chrome',
    },
    {
      name: 'RIIR_CHROMIUM_EXECUTABLE wins over PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH',
      args: {
        env: {
          RIIR_CHROMIUM_EXECUTABLE: '/env/chromium',
          PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH: '/pw/chromium',
        },
        platform: 'linux',
        present: ['/env/chromium', '/pw/chromium', '/usr/bin/chromium'],
      },
      expected: '/env/chromium',
    },
    {
      name: 'PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH wins over system paths',
      args: {
        env: { PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH: '/pw/chromium' },
        platform: 'linux',
        present: ['/pw/chromium', '/usr/bin/chromium'],
      },
      expected: '/pw/chromium',
    },
    {
      name: 'linux falls back to /usr/bin/chromium before /usr/bin/google-chrome',
      args: {
        env: {},
        platform: 'linux',
        present: ['/usr/bin/chromium', '/usr/bin/google-chrome'],
      },
      expected: '/usr/bin/chromium',
    },
    {
      name: 'linux falls back to /usr/bin/chromium-browser when /usr/bin/chromium absent',
      args: {
        env: {},
        platform: 'linux',
        present: ['/usr/bin/chromium-browser'],
      },
      expected: '/usr/bin/chromium-browser',
    },
    {
      name: 'darwin prefers macOS Google Chrome',
      args: {
        env: {},
        platform: 'darwin',
        present: [
          '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
          '/usr/bin/chromium',
        ],
      },
      expected: '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    },
    {
      name: 'returns null when nothing exists',
      args: { env: {}, platform: 'linux', present: [] },
      expected: null,
    },
  ];

  for (const tc of cases) {
    const present = new Set(tc.args.present);
    const actual = resolveChromiumExecutable({
      explicitPath: tc.args.explicitPath ?? null,
      env: tc.args.env,
      platform: tc.args.platform,
      existsFn: p => present.has(p),
    });
    assert.equal(actual, tc.expected, tc.name);
  }

  assert.throws(
    () =>
      resolveChromiumExecutable({
        explicitPath: '/missing/chromium',
        existsFn: () => false,
      }),
    /Chromium executable not found/
  );
});

void test('resolveCdpWebSocketUrl handles ws://, http://, and invalid schemes', async () => {
  assert.equal(
    await resolveCdpWebSocketUrl('ws://127.0.0.1:9222/devtools/browser/abc'),
    'ws://127.0.0.1:9222/devtools/browser/abc'
  );

  const fetched = [];
  const resolved = await resolveCdpWebSocketUrl('http://127.0.0.1:9222/', {
    fetchImpl: async url => {
      fetched.push(url);
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            webSocketDebuggerUrl: 'ws://127.0.0.1:9222/devtools/browser/xyz',
          };
        },
      };
    },
  });
  assert.deepEqual(fetched, ['http://127.0.0.1:9222/json/version']);
  assert.equal(resolved, 'ws://127.0.0.1:9222/devtools/browser/xyz');

  await assert.rejects(
    () => resolveCdpWebSocketUrl('ftp://127.0.0.1:9222'),
    /Unsupported CDP URL/
  );
});

void test('virtual clock in Node VM is monotonic across timer -> rAF and preserves phase', async () => {
  const win = { performance: { now: () => 0 }, console };
  win.window = win;
  const ctx = vm.createContext(win);
  vm.runInContext(buildVirtualClockInitScript(1000), ctx);

  const recorded = [];
  ctx.recorded = recorded;
  vm.runInContext(
    `
    setTimeout(() => {
      recorded.push(Date.now());
      requestAnimationFrame(() => {
        recorded.push(Date.now());
      });
    }, 100);
    `,
    ctx
  );

  await ctx.__riirClock.runFor(200);
  assert.deepEqual(recorded, [1100, 1116]);

  // Phase preservation across split runFor calls (8ms + 8ms fires rAF at +16ms).
  const rafTimes = [];
  ctx.rafTimes = rafTimes;
  vm.runInContext(
    `requestAnimationFrame(() => rafTimes.push(Date.now()));`,
    ctx
  );
  await ctx.__riirClock.runFor(8);
  assert.deepEqual(rafTimes, []);
  await ctx.__riirClock.runFor(8);
  assert.deepEqual(rafTimes, [1216]);

  // Infinite 0ms timer loop must throw instead of silently returning.
  vm.runInContext(
    `function spin() { setTimeout(spin, 0); } setTimeout(spin, 0);`,
    ctx
  );
  await assert.rejects(
    () => ctx.__riirClock.runFor(10),
    /exceeded maxIterations/
  );
});

void test('CDP page adapter enforces virtual clock order, polling, key codes, macOS Meta+a, and screenshot', async () => {
  const pngBytes = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  let boxQueryCount = 0;
  const { MockWebSocket, sent } = createMockWebSocketClass({
    onSend(msg, ws) {
      queueMicrotask(() => {
        if (msg.method === 'Target.createTarget') {
          ws.emitJson({ id: msg.id, result: { targetId: 'tgt-1' } });
          return;
        }
        if (msg.method === 'Target.attachToTarget') {
          ws.emitJson({ id: msg.id, result: { sessionId: 'sess-1' } });
          return;
        }
        if (msg.method === 'Page.navigate') {
          ws.emitJson({ id: msg.id, result: { frameId: 'f-1' } });
          ws.emitJson({
            method: 'Page.domContentEventFired',
            sessionId: 'sess-1',
            params: { timestamp: 1 },
          });
          return;
        }
        if (msg.method === 'Page.captureScreenshot') {
          ws.emitJson({
            id: msg.id,
            result: { data: pngBytes.toString('base64') },
          });
          return;
        }
        if (msg.method === 'Runtime.evaluate') {
          const expr = msg.params?.expression ?? '';
          if (
            expr.includes('getBoundingClientRect') &&
            expr.includes('scrollIntoView')
          ) {
            boxQueryCount += 1;
            // First poll returns null (SPA still hydrating), second returns element.
            const val =
              boxQueryCount === 1
                ? null
                : { x: 100, y: 200, width: 80, height: 30 };
            ws.emitJson({ id: msg.id, result: { result: { value: val } } });
            return;
          }
          if (expr.includes('targetSpecs')) {
            ws.emitJson({
              id: msg.id,
              result: {
                result: {
                  value: {
                    viewport: { x: 0, y: 0, width: 1280, height: 800 },
                    scale_factor: 2,
                    elements: {},
                    hit_probes: [],
                  },
                },
              },
            });
            return;
          }
          ws.emitJson({ id: msg.id, result: { result: { value: null } } });
          return;
        }
        ws.emitJson({ id: msg.id, result: {} });
      });
    },
  });

  const conn = await createCdpConnection(
    'ws://127.0.0.1:9222/devtools/browser/1',
    { WebSocketImpl: MockWebSocket }
  );
  const page = await createCdpPage(conn, {
    viewport: { width: 1280, height: 800 },
    scaleFactor: 2,
    theme: 'dark',
    attachNewTarget: true,
    platform: 'darwin',
    actionTimeoutMs: 500,
    pollIntervalMs: 10,
  });

  const dir = mkdtempSync(join(tmpdir(), 'riir-cdp-shot-'));
  try {
    const shotPath = join(dir, 'out.png');
    const driver = createVirtualClockDriver(page, {
      epochMs: 1_700_000_000_000,
      platform: 'darwin',
    });
    const scenario = {
      schema_version: 1,
      id: 'cdp-mock-test',
      host: 'bs',
      viewport: { width: 1280, height: 800 },
      scale_factor: 2,
      theme: 'dark',
      steps: [
        { op: 'click_id', id: 'btn', modifiers: { cmd: true } },
        { op: 'key', key: 'a', meta: true },
        { op: 'key', key: 'A', shift: true },
        { op: 'type_text', text: '5a' },
        { op: 'key', key: 'enter' },
        { op: 'advance_ms', ms: 100 },
      ],
      checks: [{ id: 'c1', target: 'btn', metrics: ['exists'] }],
    };

    const snap = await driver.run(scenario, {
      url: 'http://127.0.0.1:8080/',
      imageOut: shotPath,
    });
    assert.equal(snap.scale_factor, 2);
    assert.deepEqual(readFileSync(shotPath), pngBytes);
    assert.equal(boxQueryCount, 2);

    const methods = sent.map(m => m.method);
    const initIdx = methods.indexOf('Page.addScriptToEvaluateOnNewDocument');
    const navIdx = methods.indexOf('Page.navigate');
    assert.ok(initIdx >= 0 && navIdx > initIdx);

    // Click dispatched at center (140, 215) with Meta modifier (bit 4 on darwin).
    const pressCall = sent.find(
      m =>
        m.method === 'Input.dispatchMouseEvent' &&
        m.params.type === 'mousePressed'
    );
    assert.equal(pressCall.params.x, 140);
    assert.equal(pressCall.params.y, 215);
    assert.equal(pressCall.params.modifiers, 4);

    // macOS Meta+a sends commands: ['selectAll'].
    const metaACall = sent.find(
      m =>
        m.method === 'Input.dispatchKeyEvent' &&
        m.params.key === 'a' &&
        m.params.modifiers === 4
    );
    assert.deepEqual(metaACall.params.commands, ['selectAll']);

    // Shift+A keeps printable text 'A'.
    const shiftACall = sent.find(
      m =>
        m.method === 'Input.dispatchKeyEvent' &&
        m.params.key === 'A' &&
        m.params.modifiers === 8
    );
    assert.equal(shiftACall.params.text, 'A');

    // Punctuation key codes do not collide with Delete (46).
    assert.equal(keyDescriptor('.').windowsVirtualKeyCode, 190);
    assert.equal(keyDescriptor('/').windowsVirtualKeyCode, 191);

    await page.close();
    await conn.close();
    assert.ok(sent.some(m => m.method === 'Target.closeTarget'));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

void test('createCdpPage rolls back created target when setup fails', async () => {
  const { MockWebSocket, sent } = createMockWebSocketClass({
    onSend(msg, ws) {
      queueMicrotask(() => {
        if (msg.method === 'Target.createTarget') {
          ws.emitJson({ id: msg.id, result: { targetId: 'leaked-tgt' } });
          return;
        }
        if (msg.method === 'Target.attachToTarget') {
          ws.emitJson({ id: msg.id, result: { sessionId: 'sess-1' } });
          return;
        }
        if (msg.method === 'Emulation.setDeviceMetricsOverride') {
          ws.emitJson({
            id: msg.id,
            error: { code: -32000, message: 'emulation boom' },
          });
          return;
        }
        ws.emitJson({ id: msg.id, result: {} });
      });
    },
  });

  const conn = await createCdpConnection(
    'ws://127.0.0.1:9222/devtools/browser/1',
    { WebSocketImpl: MockWebSocket }
  );
  try {
    await assert.rejects(
      () => createCdpPage(conn, { attachNewTarget: true }),
      /emulation boom/
    );
    assert.ok(
      sent.some(
        m =>
          m.method === 'Target.closeTarget' &&
          m.params.targetId === 'leaked-tgt'
      )
    );
  } finally {
    await conn.close();
  }
});

void test('launchChromiumProcess escalates to SIGKILL when child ignores SIGTERM and removes profile after exit', async () => {
  let profileDir = null;
  let profileExistedAtKill = null;
  const signals = [];

  const spawnImpl = (_bin, args) => {
    const profileArg = args.find(a => a.startsWith('--user-data-dir='));
    profileDir = profileArg.slice('--user-data-dir='.length);
    const child = new EventEmitter();
    child.pid = 51515;
    child.exitCode = null;
    child.signalCode = null;
    child.killed = false;
    child.stderr = new EventEmitter();
    child.kill = sig => {
      signals.push(sig);
      // Node sets child.killed = true immediately on first kill('SIGTERM').
      child.killed = true;
      if (sig === 'SIGKILL') {
        profileExistedAtKill = existsSync(profileDir);
        child.signalCode = 'SIGKILL';
        child.emit('exit', null, 'SIGKILL');
      }
    };
    queueMicrotask(() => {
      // Split DevTools line across two chunks to verify line buffering.
      child.stderr.emit('data', 'DevTools listening on ws://127.0.0.1:45678');
      child.stderr.emit('data', '/devtools/browser/chunked\n');
    });
    return child;
  };

  const launched = await launchChromiumProcess({
    executablePath: '/usr/bin/chromium',
    spawnImpl,
    killGraceMs: 25,
  });
  assert.equal(launched.wsUrl, 'ws://127.0.0.1:45678/devtools/browser/chunked');
  await launched.close();
  assert.deepEqual(signals, ['SIGTERM', 'SIGKILL']);
  assert.equal(profileExistedAtKill, true);
  assert.equal(existsSync(profileDir), false);
});

void test('openCdpBrowser kills spawned Chromium child and cleans profile on connection failure', async () => {
  const { MockWebSocket } = createMockWebSocketClass({ failConnect: true });
  let spawnedProfileDir = null;
  const killedSignals = [];

  const spawnImpl = (_bin, args) => {
    const profileArg = args.find(a => a.startsWith('--user-data-dir='));
    spawnedProfileDir = profileArg.slice('--user-data-dir='.length);
    const child = new EventEmitter();
    child.pid = 42424;
    child.exitCode = null;
    child.signalCode = null;
    child.killed = false;
    child.stderr = new EventEmitter();
    child.kill = sig => {
      killedSignals.push(sig);
      child.killed = true;
      child.exitCode = 0;
      child.emit('exit', 0, sig);
    };
    queueMicrotask(() => {
      child.stderr.emit(
        'data',
        'DevTools listening on ws://127.0.0.1:45678/devtools/browser/mock\n'
      );
    });
    return child;
  };

  await assert.rejects(
    () =>
      openCdpBrowser({
        chromiumPath: '/usr/bin/chromium',
        existsFn: p => p === '/usr/bin/chromium',
        spawnImpl,
        WebSocketImpl: MockWebSocket,
      }),
    /ECONNREFUSED mock CDP/
  );

  assert.deepEqual(killedSignals, ['SIGTERM']);
  assert.ok(spawnedProfileDir);
  assert.equal(existsSync(spawnedProfileDir), false);
});

void test('createLiveDriverForUrl is lazy and does not launch browser on oracle cache hit', async () => {
  let openCalls = 0;
  const scenario = {
    schema_version: 1,
    id: 'lazy-driver-test',
    host: 'bs',
    viewport: { width: 1280, height: 800 },
    scale_factor: 1,
    theme: 'light',
    steps: [{ op: 'wait_frames', n: 1 }],
    checks: [{ id: 'c1', target: 'box', metrics: ['exists'] }],
  };
  const driver = createLiveDriverForUrl(scenario, {
    driverMode: 'cdp',
    cdpUrl: 'ws://127.0.0.1:9222/devtools/browser/unused',
    openCdpBrowserImpl: async () => {
      openCalls += 1;
      throw new Error('should not be called on cache hit');
    },
  });
  assert.equal(openCalls, 0);

  const dir = mkdtempSync(join(tmpdir(), 'riir-lazy-cache-'));
  try {
    const fakeSnap = {
      viewport: { x: 0, y: 0, width: 1280, height: 800 },
      scale_factor: 1,
      elements: {},
      hit_probes: [],
    };
    // Seed cache first with a dummy driver, then resolve with lazy CDP driver.
    await resolveJsSnapshot({
      scenario,
      cacheDir: dir,
      driver: {
        async run() {
          return fakeSnap;
        },
      },
    });
    const cached = await resolveJsSnapshot({
      scenario,
      cacheDir: dir,
      driver,
      jsUrl: 'http://127.0.0.1:8080/',
    });
    assert.equal(cached.source, 'oracle-cache');
    assert.equal(openCalls, 0);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

void test('parseCliArgs parses --cdp-url, --chromium, and --driver and rejects invalid driver', () => {
  const parsed = parseCliArgs([
    '--scenario',
    'scripts/riir/scenarios/db-481-multiselect.json',
    '--js-url',
    'http://127.0.0.1:8080/',
    '--cdp-url',
    'http://127.0.0.1:9222',
    '--chromium',
    '/usr/bin/chromium',
    '--driver',
    'cdp',
  ]);
  assert.equal(parsed.cdpUrl, 'http://127.0.0.1:9222');
  assert.equal(parsed.chromium, '/usr/bin/chromium');
  assert.equal(parsed.driverMode, 'cdp');

  assert.throws(
    () =>
      parseCliArgs([
        '--scenario',
        'scripts/riir/scenarios/db-481-multiselect.json',
        '--driver',
        'selenium',
      ]),
    /--driver "selenium" must be one of/
  );
});

void test('createCdpConnection rejects immediately when WebSocket closes before open', async () => {
  class ClosingBeforeOpenWebSocket extends EventTarget {
    constructor() {
      super();
      queueMicrotask(() => {
        this.dispatchEvent(new Event('close'));
      });
    }
    close() {}
  }

  await assert.rejects(
    () =>
      createCdpConnection('ws://127.0.0.1:9222/devtools/browser/closed', {
        WebSocketImpl: ClosingBeforeOpenWebSocket,
        connectTimeoutMs: 5000,
      }),
    /closed before open/
  );
});

void test('goto produces zero unhandledRejection when event waiter times out before Page.navigate resolves', async () => {
  const unhandled = [];
  const onUnhandled = reason => unhandled.push(reason);
  process.on('unhandledRejection', onUnhandled);

  const { MockWebSocket } = createMockWebSocketClass({
    onSend(msg, ws) {
      if (msg.method === 'Page.navigate') {
        setTimeout(() => {
          ws.emitJson({ id: msg.id, result: { frameId: 'f-slow' } });
        }, 60);
        return;
      }
      queueMicrotask(() => {
        if (msg.method === 'Target.createTarget') {
          ws.emitJson({ id: msg.id, result: { targetId: 'tgt-slow' } });
        } else if (msg.method === 'Target.attachToTarget') {
          ws.emitJson({ id: msg.id, result: { sessionId: 'sess-slow' } });
        } else {
          ws.emitJson({ id: msg.id, result: {} });
        }
      });
    },
  });

  const conn = await createCdpConnection(
    'ws://127.0.0.1:9222/devtools/browser/slow',
    { WebSocketImpl: MockWebSocket }
  );
  const page = await createCdpPage(conn, { attachNewTarget: true });
  try {
    await assert.rejects(
      () => page.goto('http://127.0.0.1:8080/', { timeoutMs: 15 }),
      /Timed out waiting for CDP event Page\.domContentEventFired/
    );
    await new Promise(r => setTimeout(r, 100));
    assert.deepEqual(unhandled, []);
  } finally {
    process.off('unhandledRejection', onUnhandled);
    await page.close();
    await conn.close();
  }
});

void test('waitReady installs virtual clock before goto, pumps hydration, freezes intervals at epochMs, and preserves legacy default', async () => {
  const scenario = {
    schema_version: 1,
    id: 'spa-hydration-order',
    host: 'bs',
    viewport: { width: 1280, height: 800 },
    scale_factor: 1,
    theme: 'light',
    steps: [
      { op: 'hover_id', id: 'db', js_selector: 'affine-database' },
      { op: 'advance_ms', ms: 100 },
    ],
    checks: [
      {
        id: 'c1',
        target: 'db',
        js_selector: 'affine-database',
        metrics: ['exists'],
      },
    ],
  };

  // Use Node VM running the real virtual clock script to prove hydration setInterval is frozen.
  const makeVmPage = () => {
    const events = [];
    let now = 0;
    let clockCtx = null;
    let hydrated = false;
    let intervalTicks = 0;
    let ticksAtFreeze = null;

    const page = {
      clock: {
        async install({ time }) {
          events.push(`clock.install:${time}`);
          const win = { performance: { now: () => 0 }, console };
          win.window = win;
          clockCtx = vm.createContext(win);
          vm.runInContext(buildVirtualClockInitScript(time), clockCtx);
        },
        async pauseAt(time) {
          events.push(`clock.pauseAt:${time}`);
          clockCtx.__riirClock.pauseAt(time);
        },
        async setSystemTime(time) {
          events.push(`clock.setSystemTime:${time}`);
          clockCtx.__riirClock.setSystemTime(time);
          if (hydrated && ticksAtFreeze === null) {
            ticksAtFreeze = intervalTicks;
          }
        },
        async runFor(ms) {
          events.push(`clock.runFor:${ms}`);
          await clockCtx.__riirClock.runFor(ms);
        },
      },
      async setViewportSize() {
        events.push('setViewportSize');
      },
      async goto(url) {
        events.push(`goto:${url}`);
        clockCtx.markHydrated = () => {
          hydrated = true;
        };
        clockCtx.onIntervalTick = () => {
          intervalTicks += 1;
        };
        vm.runInContext(
          `
          setInterval(() => onIntervalTick(), 40);
          setTimeout(() => markHydrated(), 80);
          `,
          clockCtx
        );
      },
      locator(selector) {
        return {
          first() {
            return {
              async hover() {
                events.push(`hover:${selector}:ticks=${intervalTicks}`);
              },
            };
          },
        };
      },
      async evaluate(_fn, arg) {
        if (typeof arg === 'string') {
          events.push(`readyCheck:${arg}:${hydrated}`);
          return hydrated;
        }
        events.push(`snapshot:now=${clockCtx.Date.now()}`);
        return {
          viewport: { x: 0, y: 0, width: 1280, height: 800 },
          scale_factor: 1,
          elements: {},
          hit_probes: [],
        };
      },
    };
    return {
      page,
      events,
      nowImpl: () => now,
      sleepImpl: async ms => {
        now += ms;
      },
      getTicks: () => ({ intervalTicks, ticksAtFreeze }),
      getClockNow: () => clockCtx.Date.now(),
    };
  };

  const epochMs = 1_700_000_000_000;
  const withReady = makeVmPage();
  const driver = createVirtualClockDriver(withReady.page, {
    epochMs,
    waitReady: 'affine-database',
    waitReadyTimeoutMs: 5000,
    pollIntervalMs: 50,
    nowImpl: withReady.nowImpl,
    sleepImpl: withReady.sleepImpl,
  });
  await driver.run(scenario, { url: 'https://affine.fail/' });

  const installIdx = withReady.events.indexOf(`clock.install:${epochMs}`);
  const initialPauseIdx = withReady.events.indexOf(`clock.pauseAt:${epochMs}`);
  const gotoIdx = withReady.events.indexOf('goto:https://affine.fail/');
  const readyFalseIdx = withReady.events.indexOf(
    'readyCheck:affine-database:false'
  );
  const readyTrueIdx = withReady.events.indexOf(
    'readyCheck:affine-database:true'
  );
  const setTimeIdx = withReady.events.indexOf(`clock.setSystemTime:${epochMs}`);
  const hoverIdx = withReady.events.findIndex(e =>
    e.startsWith('hover:affine-database:')
  );
  assert.ok(installIdx >= 0);
  assert.equal(initialPauseIdx, installIdx + 1);
  assert.ok(gotoIdx > initialPauseIdx);
  assert.ok(readyFalseIdx > gotoIdx);
  assert.ok(readyTrueIdx > readyFalseIdx);
  assert.ok(setTimeIdx > readyTrueIdx);
  assert.ok(hoverIdx > setTimeIdx);
  // Hydration interval fired during hydration, stayed frozen across hover, then advanced only via advance_ms.
  const { intervalTicks, ticksAtFreeze } = withReady.getTicks();
  assert.ok(ticksAtFreeze >= 1);
  assert.equal(
    withReady.events[hoverIdx],
    `hover:affine-database:ticks=${ticksAtFreeze}`
  );
  assert.ok(intervalTicks > ticksAtFreeze);
  assert.equal(withReady.getClockNow(), epochMs + 117);

  // Without waitReady: legacy order install(epochMs) -> pauseAt(epochMs) -> goto.
  const withoutReady = makeVmPage();
  const legacyDriver = createVirtualClockDriver(withoutReady.page, {
    epochMs,
    nowImpl: withoutReady.nowImpl,
    sleepImpl: withoutReady.sleepImpl,
  });
  await legacyDriver.run(scenario, { url: 'https://affine.fail/' });
  assert.equal(withoutReady.events.indexOf(`clock.install:${epochMs}`), 1);
  assert.equal(withoutReady.events.indexOf(`clock.pauseAt:${epochMs}`), 2);
  assert.equal(withoutReady.events.indexOf('goto:https://affine.fail/'), 3);
  assert.equal(
    withoutReady.events.some(e => e.startsWith('readyCheck:')),
    false
  );
});

void test('waitReady retries transient navigation errors, fails fast on invalid selector, and enforces deadline budget', async () => {
  const scenario = {
    schema_version: 1,
    id: 'spa-hydration-errors',
    host: 'bs',
    viewport: { width: 1280, height: 800 },
    scale_factor: 1,
    theme: 'light',
    steps: [{ op: 'wait_frames', n: 1 }],
    checks: [{ id: 'c1', target: 'db', metrics: ['exists'] }],
  };

  // (1) Transient "Execution context was destroyed" retries and succeeds.
  let transientCalls = 0;
  let now1 = 0;
  const transientPage = {
    clock: { async install() {}, async pauseAt() {}, async runFor() {} },
    async setViewportSize() {},
    async goto() {},
    async evaluate(_fn, arg) {
      if (typeof arg === 'string') {
        transientCalls += 1;
        if (transientCalls === 1) {
          throw new Error(
            'Execution context was destroyed, most likely because of a navigation.'
          );
        }
        if (transientCalls === 2) {
          throw new Error('Promise was collected');
        }
        return true;
      }
      return {
        viewport: { x: 0, y: 0, width: 1280, height: 800 },
        scale_factor: 1,
        elements: {},
        hit_probes: [],
      };
    },
  };
  await createVirtualClockDriver(transientPage, {
    waitReady: 'affine-database',
    waitReadyTimeoutMs: 500,
    pollIntervalMs: 50,
    nowImpl: () => now1,
    sleepImpl: async ms => {
      now1 += ms;
    },
  }).run(scenario, { url: 'https://affine.fail/' });
  assert.equal(transientCalls, 3);

  // (2) Invalid CSS selector throws immediately on first attempt (no polling).
  let syntaxCalls = 0;
  let sleepCalls = 0;
  const syntaxPage = {
    clock: { async install() {}, async pauseAt() {}, async runFor() {} },
    async setViewportSize() {},
    async goto() {},
    async evaluate() {
      syntaxCalls += 1;
      throw new SyntaxError(
        "Failed to execute 'querySelector': '[[[' is not a valid selector."
      );
    },
  };
  await assert.rejects(
    () =>
      createVirtualClockDriver(syntaxPage, {
        waitReady: '[[[',
        waitReadyTimeoutMs: 5000,
        pollIntervalMs: 50,
        nowImpl: () => 0,
        sleepImpl: async () => {
          sleepCalls += 1;
        },
      }).run(scenario, { url: 'https://affine.fail/' }),
    /not a valid selector/
  );
  assert.equal(syntaxCalls, 1);
  assert.equal(sleepCalls, 0);

  // (3) Timeout rejects with selector, URL, and last transient error; late true after deadline is rejected.
  let now3 = 0;
  const slowPage = {
    clock: { async install() {}, async pauseAt() {}, async runFor() {} },
    async setViewportSize() {},
    async goto() {},
    async evaluate() {
      now3 += 120;
      return true;
    },
  };
  await assert.rejects(
    () =>
      createVirtualClockDriver(slowPage, {
        waitReady: 'affine-database',
        waitReadyTimeoutMs: 100,
        pollIntervalMs: 50,
        nowImpl: () => now3,
        sleepImpl: async ms => {
          now3 += ms;
        },
      }).run(scenario, { url: 'https://affine.fail/' }),
    /Timed out after 100ms waiting for ready selector "affine-database" on https:\/\/affine\.fail\//
  );
});

void test('waitReady waits for late row_title and column_name bindings without pre-waiting for tag_option, and rejects ambiguous matches', async () => {
  const scenario = {
    schema_version: 1,
    id: 'spa-late-bindings',
    host: 'bs',
    viewport: { width: 1280, height: 800 },
    scale_factor: 1,
    theme: 'light',
    js_bindings: {
      row: { row_title: 'Native Database Views' },
      tags: { column_name: 'Tags' },
      tag_mobile: { tag_option: 'Mobile' },
    },
    steps: [{ op: 'wait_frames', n: 1 }],
    checks: [{ id: 'c1', target: 'db', metrics: ['exists'] }],
  };

  let now = 0;
  let pumpCount = 0;
  const queriedKinds = [];
  let setSystemTimeCalled = false;
  const epochMs = 1_700_000_000_000;

  const page = {
    clock: {
      async install() {},
      async pauseAt() {},
      async setSystemTime(t) {
        if (t === epochMs) setSystemTimeCalled = true;
      },
      async runFor() {
        pumpCount += 1;
      },
    },
    async setViewportSize() {},
    async goto() {},
    async evaluate(_fn, arg) {
      if (typeof arg === 'string') {
        // Root element mounts immediately on first pump.
        return pumpCount >= 1;
      }
      if (arg && typeof arg === 'object' && 'kind' in arg) {
        queriedKinds.push(arg.kind);
        // Row and column hydrate on pump 3 (after root mounted on pump 1).
        if (pumpCount < 3) return [];
        return [arg.kind === 'row_title' ? 'row-1' : 'col-tags'];
      }
      return {
        viewport: { x: 0, y: 0, width: 1280, height: 800 },
        scale_factor: 1,
        elements: {},
        hit_probes: [],
      };
    },
  };

  await createVirtualClockDriver(page, {
    epochMs,
    waitReady: 'affine-database',
    waitReadyTimeoutMs: 5000,
    pollIntervalMs: 50,
    nowImpl: () => now,
    sleepImpl: async ms => {
      now += ms;
    },
  }).run(scenario, { url: 'https://affine.fail/' });

  assert.equal(setSystemTimeCalled, true);
  assert.ok(queriedKinds.includes('row_title'));
  assert.ok(queriedKinds.includes('column_name'));
  assert.equal(queriedKinds.includes('tag_option'), false);

  // Ambiguous (>1 match) page binding fails immediately without waiting out timeout.
  let ambiguousSleeps = 0;
  const ambiguousPage = {
    clock: { async install() {}, async pauseAt() {}, async runFor() {} },
    async setViewportSize() {},
    async goto() {},
    async evaluate(_fn, arg) {
      if (typeof arg === 'string') return true;
      if (arg && typeof arg === 'object' && 'kind' in arg) {
        return ['dup-1', 'dup-2'];
      }
      return {
        viewport: { x: 0, y: 0, width: 1280, height: 800 },
        scale_factor: 1,
        elements: {},
        hit_probes: [],
      };
    },
  };
  await assert.rejects(
    () =>
      createVirtualClockDriver(ambiguousPage, {
        epochMs,
        waitReady: 'affine-database',
        waitReadyTimeoutMs: 5000,
        pollIntervalMs: 50,
        nowImpl: () => 0,
        sleepImpl: async () => {
          ambiguousSleeps += 1;
        },
      }).run(scenario, { url: 'https://affine.fail/' }),
    /matched 2 elements/
  );
  assert.equal(ambiguousSleeps, 0);
});

void test('setSystemTime calibrates Date.now() without shifting pending timer due times', async () => {
  const win = { performance: { now: () => 0 }, console };
  win.window = win;
  const ctx = vm.createContext(win);
  vm.runInContext(buildVirtualClockInitScript(10000), ctx);
  ctx.__riirClock.pauseAt(10000);

  let fired = 0;
  ctx.onFire = () => {
    fired += 1;
  };
  vm.runInContext(`setTimeout(() => onFire(), 5000);`, ctx);

  await ctx.__riirClock.runFor(100);
  assert.equal(ctx.Date.now(), 10100);
  assert.equal(fired, 0);

  ctx.__riirClock.setSystemTime(10000);
  assert.equal(ctx.Date.now(), 10000);
  assert.equal(ctx.performance.now(), 100);
  assert.equal(fired, 0);

  await ctx.__riirClock.runFor(4899);
  assert.equal(fired, 0);
  await ctx.__riirClock.runFor(1);
  assert.equal(fired, 1);
  assert.equal(ctx.Date.now(), 14900);
});

void test('waitReady enforces hard deadline when page.evaluate never resolves', async () => {
  const scenario = {
    schema_version: 1,
    id: 'spa-hydration-hang',
    host: 'bs',
    viewport: { width: 1280, height: 800 },
    scale_factor: 1,
    theme: 'light',
    steps: [{ op: 'wait_frames', n: 1 }],
    checks: [{ id: 'c1', target: 'db', metrics: ['exists'] }],
  };
  const hangingPage = {
    clock: { async install() {}, async pauseAt() {}, async runFor() {} },
    async setViewportSize() {},
    async goto() {},
    evaluate() {
      return new Promise(() => {});
    },
  };
  const startedAt = Date.now();
  await assert.rejects(
    () =>
      createVirtualClockDriver(hangingPage, {
        waitReady: 'affine-database',
        waitReadyTimeoutMs: 25,
        pollIntervalMs: 10,
      }).run(scenario, { url: 'https://affine.fail/' }),
    /Timed out after 25ms waiting for ready selector "affine-database" on https:\/\/affine\.fail\//
  );
  assert.ok(Date.now() - startedAt < 2000);
});

void test('waitReady does not start a new call at exact deadline and emits zero unhandledRejection', async () => {
  const unhandled = [];
  const onUnhandled = reason => unhandled.push(reason);
  process.on('unhandledRejection', onUnhandled);
  try {
    const scenario = {
      schema_version: 1,
      id: 'spa-hydration-exact-deadline',
      host: 'bs',
      viewport: { width: 1280, height: 800 },
      scale_factor: 1,
      theme: 'light',
      steps: [{ op: 'wait_frames', n: 1 }],
      checks: [{ id: 'c1', target: 'db', metrics: ['exists'] }],
    };

    // Case 1: first probe returns false, sleep advances to exact deadline (50); second pump must not run.
    let now1 = 0;
    let pumpCalls1 = 0;
    const page1 = {
      clock: {
        async install() {},
        async pauseAt() {},
        async runFor() {
          pumpCalls1 += 1;
        },
      },
      async setViewportSize() {},
      async goto() {},
      async evaluate() {
        return false;
      },
    };
    await assert.rejects(
      () =>
        createVirtualClockDriver(page1, {
          waitReady: 'affine-database',
          waitReadyTimeoutMs: 50,
          pollIntervalMs: 50,
          nowImpl: () => now1,
          sleepImpl: async ms => {
            now1 += ms;
          },
        }).run(scenario, { url: 'https://affine.fail/' }),
      /Timed out after 50ms waiting for ready selector "affine-database"/
    );
    assert.equal(pumpCalls1, 1);

    // Case 2: pump finishes at exact deadline (50); evaluate thunk must never be invoked.
    let now2 = 0;
    let pumpCalls2 = 0;
    let evalCalls2 = 0;
    const page2 = {
      clock: {
        async install() {},
        async pauseAt() {},
        async runFor() {
          pumpCalls2 += 1;
          now2 = 50;
        },
      },
      async setViewportSize() {},
      async goto() {},
      evaluate() {
        evalCalls2 += 1;
        return Promise.reject(new Error('should never be started'));
      },
    };
    await assert.rejects(
      () =>
        createVirtualClockDriver(page2, {
          waitReady: 'affine-database',
          waitReadyTimeoutMs: 50,
          pollIntervalMs: 50,
          nowImpl: () => now2,
          sleepImpl: async ms => {
            now2 += ms;
          },
        }).run(scenario, { url: 'https://affine.fail/' }),
      /Timed out after 50ms waiting for ready selector "affine-database"/
    );
    assert.equal(pumpCalls2, 1);
    assert.equal(evalCalls2, 0);
    await new Promise(r => setTimeout(r, 10));
    assert.deepEqual(unhandled, []);
  } finally {
    process.off('unhandledRejection', onUnhandled);
  }
});

void test('parseCliArgs parses --wait-ready and --wait-ready-timeout, rejects flag swallowing, and infers from first DOM step only', () => {
  const cases = [
    {
      name: 'default leaves waitReady undefined and timeout 30000',
      argv: ['--scenario', 'scripts/riir/scenarios/db-481-multiselect.json'],
      waitReady: undefined,
      waitReadyTimeoutMs: 30000,
    },
    {
      name: 'explicit selector and custom timeout',
      argv: [
        '--scenario',
        'scripts/riir/scenarios/db-481-multiselect.json',
        '--wait-ready',
        'affine-database',
        '--wait-ready-timeout',
        '45000',
      ],
      waitReady: 'affine-database',
      waitReadyTimeoutMs: 45000,
    },
    {
      name: '--wait-ready none disables hydration wait',
      argv: [
        '--scenario',
        'scripts/riir/scenarios/db-481-multiselect.json',
        '--wait-ready',
        'none',
      ],
      waitReady: null,
      waitReadyTimeoutMs: 30000,
    },
  ];
  for (const tc of cases) {
    const parsed = parseCliArgs(tc.argv);
    assert.equal(parsed.waitReady, tc.waitReady, tc.name);
    assert.equal(parsed.waitReadyTimeoutMs, tc.waitReadyTimeoutMs, tc.name);
  }

  // Rejects missing value or flag-swallowing like `--wait-ready --gate`.
  for (const badArgv of [
    [
      '--scenario',
      'scripts/riir/scenarios/db-481-multiselect.json',
      '--wait-ready',
      '--gate',
    ],
    [
      '--scenario',
      'scripts/riir/scenarios/db-481-multiselect.json',
      '--wait-ready',
    ],
  ]) {
    assert.throws(
      () => parseCliArgs(badArgv),
      /--wait-ready requires a CSS selector or "none"/
    );
  }

  for (const badTimeout of ['0', '-5', 'abc', '12.5']) {
    assert.throws(
      () =>
        parseCliArgs([
          '--scenario',
          'scripts/riir/scenarios/db-481-multiselect.json',
          '--wait-ready-timeout',
          badTimeout,
        ]),
      /--wait-ready-timeout must be a positive integer/
    );
  }

  const dbScenario = loadScenario(
    new URL('./scenarios/db-481-multiselect.json', import.meta.url)
  );
  assert.equal(inferWaitReadySelector(dbScenario), 'affine-database');
  assert.equal(resolveWaitReadySelector(dbScenario), 'affine-database');
  assert.equal(resolveWaitReadySelector(dbScenario, null), null);
  assert.equal(
    resolveWaitReadySelector(dbScenario, '.custom-root'),
    '.custom-root'
  );
  // Must NOT skip past a first DOM step with placeholders to wait for a later menu selector.
  assert.equal(
    inferWaitReadySelector({
      steps: [
        { op: 'dump_ids', prefix: 'x', out: 'a.json' },
        { op: 'click_id', id: 'a', js_selector: '[data-row-id="{{row}}"]' },
        { op: 'click_id', id: 'b', js_selector: '.opened-menu-item' },
      ],
    }),
    null
  );
  // Must NOT skip past a first DOM step without js_selector.
  assert.equal(
    inferWaitReadySelector({
      steps: [
        { op: 'click_id', id: 'a' },
        { op: 'click_id', id: 'b', js_selector: '.opened-menu-item' },
      ],
    }),
    null
  );
});
