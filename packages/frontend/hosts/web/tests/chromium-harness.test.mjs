// @ts-check

/**
 * Tests for Chromium launch, DevTools timeouts, and process cleanup.
 *
 * The process cleanup scenarios start a `runner` that owns a harness.
 * The harness starts this file as a fake `server`, and the server starts a
 * `grandchild` in its process group. The server and the grandchild each hold a
 * TCP socket of the test open. The kernel closes that socket when its process
 * dies, so the test waits for events and never for a fixed time.
 */

import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
  writeSync,
} from 'node:fs';
import { createServer as createHttpServer } from 'node:http';
import { connect, createServer as createTcpServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  CHROMIUM_LAUNCH_TIMEOUT_MS,
  connectBrowserTarget,
  createChromiumHarness,
  SWIFTSHADER_OPTIONS,
} from '../scripts/chromium-harness.mjs';

const SELF = fileURLToPath(import.meta.url);

/** For the scenarios where the harness waits until a time limit ends. */
const SHORT_LIMITS = { termGraceMs: 50, groupGoneTimeoutMs: 100 };

/**
 * The runner scenarios. `server` is the mode of the fake server, `signals`
 * patches the answers for process-group signals, and `limits` goes to the
 * harness.
 *
 * @type {Record<string, { server?: string, signals?: string, limits?: object }>}
 */
const RUNNER_SCENARIOS = {
  close: {},
  throw: {},
  wait: {},
  exit: {},
  'denied-close': { signals: 'denied', limits: SHORT_LIMITS },
  'denied-exit': { signals: 'denied' },
  'alive-close': { signals: 'alive', limits: SHORT_LIMITS },
  'kill-denied-close': {
    server: 'ignore-term',
    signals: 'denied-after-term',
    limits: SHORT_LIMITS,
  },
  'reaped-late-close': { signals: 'denied-until-reaped' },
  'signal-during-health': {},
  'health-hangs': { limits: { serverHealthTimeoutMs: 100 } },
  'launch-fails': {},
};

/** Listens on a free TCP port and keeps each accepted socket open. */
async function listenLiveness() {
  /** @type {import('node:net').Socket[]} */
  const held = [];
  const server = createTcpServer(socket => {
    socket.on('error', () => {});
    socket.resume();
    held.push(socket);
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return /** @type {import('node:net').AddressInfo} */ (server.address()).port;
}

/** Ignores `SIGTERM`: only the `SIGKILL` of its process group stops it. */
async function runGrandchild() {
  process.on('SIGTERM', () => {});
  process.stdout.write(`${await listenLiveness()}\n`);
}

/**
 * `plain` answers the health check. `ignore-term` also ignores `SIGTERM`.
 * `signal-on-health` ignores `SIGTERM` and never answers the health check. It
 * sends `SIGTERM` to the runner when the health request arrives.
 *
 * @param {string[]} args Info file path and mode.
 */
async function runFakeServer([infoPath, mode]) {
  const grandchild = spawn(process.execPath, [SELF, 'grandchild'], {
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  const [grandchildPort] = await once(grandchild.stdout, 'data');
  const livenessPorts = [
    await listenLiveness(),
    Number(String(grandchildPort)),
  ];
  if (mode !== 'plain') {
    process.on('SIGTERM', () => {});
  }
  const server = createHttpServer((req, res) => {
    if (req.url === '/exit') {
      res.end(() => process.exit(0));
    } else if (mode === 'signal-on-health') {
      process.kill(process.ppid, 'SIGTERM');
    } else {
      res.end('ok');
    }
  }).listen(0, '127.0.0.1');
  await once(server, 'listening');
  const { port } = /** @type {import('node:net').AddressInfo} */ (
    server.address()
  );
  const info = {
    pgid: process.pid,
    livenessPorts,
    baseUrl: `http://127.0.0.1:${port}`,
  };
  writeFileSync(infoPath + '.tmp', JSON.stringify(info));
  renameSync(infoPath + '.tmp', infoPath);
}

/**
 * Replaces the answer of the kernel for process-group signals.
 *
 * - `denied`: each signal gets `EPERM`.
 * - `alive`: each probe finds the group.
 * - `denied-after-term`: `SIGTERM` arrives. Each other signal gets `EPERM`.
 * - `denied-until-reaped`: the answers of macOS for a group that holds only
 *   zombies. After Node reaps the leader, the next three signals arrive but
 *   get `EPERM`. Then the kernel answers again.
 *
 * @param {string} mode
 * @returns {() => number} How many `EPERM` answers of `denied-until-reaped` are still to come.
 */
function patchGroupSignals(mode) {
  const realKill = process.kill.bind(process);
  const deny = () => {
    throw Object.assign(new Error('kill EPERM'), { code: 'EPERM' });
  };
  /** @param {number} pid */
  const isReaped = pid => {
    try {
      realKill(pid, 0);
      return false;
    } catch {
      return true;
    }
  };
  let transientDenials = mode === 'denied-until-reaped' ? 3 : 0;
  process.kill = (pid, signal) => {
    if (pid >= 0) {
      return realKill(pid, signal);
    }
    if (
      mode === 'denied' ||
      (mode === 'denied-after-term' && signal !== 'SIGTERM')
    ) {
      deny();
    }
    if (mode === 'alive' && signal === 0) {
      return true;
    }
    if (transientDenials > 0 && isReaped(-pid)) {
      transientDenials -= 1;
      try {
        realKill(pid, signal);
      } catch {
        // The group is gone.
      }
      deny();
    }
    return realKill(pid, signal);
  };
  return () => transientDenials;
}

/**
 * @param {string[]} args Scenario and info file path.
 */
async function runRunner([scenario, infoPath]) {
  const { server = 'plain', signals, limits } = RUNNER_SCENARIOS[scenario];
  const harness = createChromiumHarness({
    tmpPrefix: 'affine-harness-test-',
    limits,
  });
  const getBaseUrl = () =>
    existsSync(infoPath)
      ? JSON.parse(readFileSync(infoPath, 'utf8')).baseUrl
      : undefined;
  /**
   * @param {string} mode
   * @param {string | (() => string | undefined)} [healthUrl]
   */
  const startServer = (mode, healthUrl = getBaseUrl) =>
    harness.startServer({
      bin: process.execPath,
      args: [SELF, 'server', infoPath, mode],
      baseUrl: healthUrl,
    });
  /** @param {object} fields */
  const report = fields => {
    writeSync(
      1,
      `${JSON.stringify({ workTmp: harness.workTmp, ...fields })}\n`
    );
  };

  /**
   * Runs a start that fails, closes the harness, and reports the error.
   *
   * @param {() => Promise<unknown>} start
   */
  const reportFailedStart = async start => {
    let message = '';
    try {
      await start();
    } catch (err) {
      message = String(err);
    } finally {
      await harness.close();
    }
    report({ message });
  };

  if (scenario === 'launch-fails') {
    await reportFailedStart(() => harness.launchChromium());
    return;
  }

  if (scenario === 'health-hangs') {
    // The health URL is a listener in this process that never answers. Thus
    // the health request is in flight when the time limit ends.
    const silent = createHttpServer(() => {}).listen(0, '127.0.0.1');
    await once(silent, 'listening');
    const { port } = /** @type {import('node:net').AddressInfo} */ (
      silent.address()
    );
    await reportFailedStart(() =>
      startServer('plain', `http://127.0.0.1:${port}`)
    );
    silent.close();
    silent.closeAllConnections();
    return;
  }

  if (scenario === 'signal-during-health') {
    const refusals = [];
    for (const mode of ['signal-on-health', 'plain']) {
      try {
        await startServer(mode);
        refusals.push(null);
      } catch (err) {
        refusals.push(String(err));
      }
    }
    report({ refusals });
    await once(process.stdin, 'data');
    process.stdin.pause();
    // The escalation to `SIGKILL` can stop the server before this request.
    await fetch(`${getBaseUrl()}/exit`).catch(() => {});
    return;
  }

  await startServer(server);
  const pendingDenials = signals ? patchGroupSignals(signals) : () => 0;
  report({});
  // The test says when to go on. The `wait` scenario never gets this line.
  await once(process.stdin, 'data');
  process.stdin.pause();
  if (scenario === 'exit' || scenario === 'denied-exit') {
    process.exit(7);
  }
  try {
    assert.notEqual(scenario, 'throw');
  } finally {
    await harness.close();
  }
  // The scenario is void if the harness did not get each `EPERM` answer.
  assert.equal(pendingDenials(), 0);
}

/**
 * Connects to a liveness port. The result resolves when the peer process is
 * dead: the kernel then ends, resets, or refuses the connection.
 *
 * @param {number} port
 * @returns {Promise<void>}
 */
function watchLiveness(port) {
  const socket = connect(port, '127.0.0.1');
  socket.on('error', () => {});
  socket.resume();
  return new Promise(resolve => {
    socket.once('close', () => resolve());
  });
}

/**
 * Starts a runner and resolves after its first report line.
 *
 * @param {import('node:test').TestContext} t
 * @param {string} scenario
 * @param {NodeJS.ProcessEnv} [env]
 */
async function startScenario(t, scenario, env = {}) {
  const scratch = mkdtempSync(join(tmpdir(), 'affine-harness-scratch-'));
  const infoPath = join(scratch, 'info.json');
  /** @returns {{ pgid: number, livenessPorts: number[] } | null} */
  const readInfo = () =>
    existsSync(infoPath) ? JSON.parse(readFileSync(infoPath, 'utf8')) : null;
  const runner = spawn(process.execPath, [SELF, 'runner', scenario, infoPath], {
    stdio: 'pipe',
    env: { ...process.env, ...env },
  });
  /** @type {string | null} */
  let workTmp = null;
  let dead = false;
  // A harness defect must not leave processes or directories behind the test.
  t.after(() => {
    runner.kill('SIGKILL');
    const info = readInfo();
    if (info && !dead) {
      try {
        process.kill(-info.pgid, 'SIGKILL');
      } catch {
        // Already gone.
      }
    }
    if (workTmp) {
      rmSync(workTmp, { recursive: true, force: true });
    }
    rmSync(scratch, { recursive: true, force: true });
  });
  let stdout = '';
  let stderr = '';
  runner.stderr.on('data', chunk => {
    stderr += String(chunk);
  });
  /** @type {Promise<{ code: number | null, signal: string | null }>} */
  const exit = once(runner, 'close').then(([code, signal]) => ({
    code,
    signal,
  }));
  /** @type {Promise<Record<string, any>>} */
  const firstReport = new Promise((resolve, reject) => {
    runner.stdout.on('data', chunk => {
      stdout += String(chunk);
      const end = stdout.indexOf('\n');
      if (end >= 0) {
        resolve(JSON.parse(stdout.slice(0, end)));
      }
    });
    void exit.then(() =>
      reject(new Error(`The runner ended before its report: ${stderr}`))
    );
  });
  const report = await firstReport;
  workTmp = report.workTmp;
  const info = readInfo();
  const allDead = Promise.all(
    (info?.livenessPorts ?? []).map(watchLiveness)
  ).then(() => {
    dead = true;
  });
  return {
    report,
    info,
    exit,
    allDead,
    stderr: () => stderr,
    /** Tells the runner to go on. */
    go: () => runner.stdin.end('go\n'),
    /** @param {NodeJS.Signals} signal */
    signal: signal => runner.kill(signal),
  };
}

/** @param {number} pgid */
function assertGroupGone(pgid) {
  assert.throws(() => process.kill(-pgid, 0), { code: 'ESRCH' });
}

const END_PATHS = [
  { name: 'normal end', scenario: 'close', code: 0, reaped: true },
  { name: 'failed assertion', scenario: 'throw', code: 1, reaped: true },
  { name: 'SIGINT', scenario: 'wait', code: 130, reaped: true },
  { name: 'SIGTERM', scenario: 'wait', code: 143, reaped: true },
  {
    name: 'close() while the group answers EPERM until the system reaps it',
    scenario: 'reaped-late-close',
    code: 0,
    reaped: true,
  },
  // `process.exit()` cannot wait for the reap: only the deaths are checked.
  { name: 'process.exit()', scenario: 'exit', code: 7, reaped: false },
];

const SURVIVOR_PATHS = [
  {
    name: 'close() cannot signal the group',
    scenario: 'denied-close',
    code: 0,
    reason: 'cannot be signalled (EPERM)',
  },
  {
    name: 'process.exit() cannot signal the group',
    scenario: 'denied-exit',
    code: 7,
    reason: 'cannot be signalled (EPERM)',
  },
  {
    name: 'close() sends SIGTERM to a group that ignores it, and cannot send SIGKILL',
    scenario: 'kill-denied-close',
    code: 0,
    reason: 'cannot be signalled (EPERM)',
  },
  {
    name: 'close() finds the group still alive',
    scenario: 'alive-close',
    code: 0,
    reason: 'is still alive',
  },
];

function registerTests() {
  void test('Chromium launch arguments and cold start timeout', async t => {
    const scratch = mkdtempSync(join(tmpdir(), 'affine-harness-chrome-'));
    t.after(() => rmSync(scratch, { recursive: true, force: true }));
    const wrapper = join(scratch, 'chrome-wrapper');
    const argvPath = `${wrapper}.args`;
    writeFileSync(
      wrapper,
      '#!/bin/sh\nprintf "%s\\n" "$@" > "$0.args"\n' +
        'echo "DevTools listening on ws://127.0.0.1:9001/test" >&2\n' +
        'exec tail -f /dev/null\n',
      { mode: 0o755 }
    );
    const previous = process.env.CHROME_PATH;
    process.env.CHROME_PATH = wrapper;
    t.after(() => {
      if (previous === undefined) delete process.env.CHROME_PATH;
      else process.env.CHROME_PATH = previous;
    });
    assert.equal(CHROMIUM_LAUNCH_TIMEOUT_MS, 45000);
    assert.equal(SWIFTSHADER_OPTIONS.timeoutMs, 45000);

    const swiftShaderFlag = '--enable-unsafe-swiftshader';
    const cases = [
      { name: 'default arguments', count: 1 },
      {
        name: 'custom launch timeout',
        options: { timeoutMs: 1234 },
        expectedTimeout: 1234,
        count: 1,
      },
      {
        name: 'GPU disabled',
        options: { args: ['--disable-gpu'] },
        count: 0,
        expectedArgs: ['--disable-gpu'],
      },
      {
        name: 'GPU disabled with a switch value',
        options: { args: ['--disable-gpu=1'] },
        count: 0,
        expectedArgs: ['--disable-gpu=1'],
      },
      {
        name: 'SwiftShader flag supplied by the caller',
        options: { args: [swiftShaderFlag] },
        count: 1,
      },
      {
        name: 'SwiftShader options',
        options: SWIFTSHADER_OPTIONS,
        count: 1,
        expectedArgs: [
          '--use-gl=angle',
          '--use-angle=swiftshader',
          '--enable-webgl',
          '--ignore-gpu-blocklist',
          '--disable-gpu-sandbox',
          '--window-size=1280,800',
        ],
      },
    ];
    for (const {
      name,
      options,
      count,
      expectedTimeout = 45000,
      expectedArgs = [],
    } of cases) {
      await t.test(name, async st => {
        const harness = createChromiumHarness({
          tmpPrefix: 'affine-harness-test-',
        });
        try {
          const schedule = st.mock.method(globalThis, 'setTimeout');
          const launch = options
            ? harness.launchChromium(options)
            : harness.launchChromium();
          assert.equal(await launch, '9001');
          assert.deepEqual(
            schedule.mock.calls.map(call => call.arguments[1]),
            [expectedTimeout]
          );
          const args = readFileSync(argvPath, 'utf8').trimEnd().split('\n');
          assert.equal(
            args.filter(arg => arg === swiftShaderFlag).length,
            count
          );
          for (const arg of expectedArgs) assert.ok(args.includes(arg), arg);
        } finally {
          await harness.close();
        }
      });
    }
  });

  void test('the browser debugger connection and RPC each use 15 seconds', async t => {
    const connectionTimeout = t.mock.method(AbortSignal, 'timeout', () => {
      return new AbortController().signal;
    });
    t.mock.method(globalThis, 'fetch', async () =>
      Response.json({ webSocketDebuggerUrl: 'ws://127.0.0.1:9001/test' })
    );
    void globalThis.WebSocket;
    const originalWebSocket = Object.getOwnPropertyDescriptor(
      globalThis,
      'WebSocket'
    );
    assert.ok(originalWebSocket);
    class FakeWebSocket extends EventTarget {
      static OPEN = 1;
      readyState = 1;
      constructor() {
        super();
        queueMicrotask(() => this.dispatchEvent(new Event('open')));
      }
      send() {}
      close() {}
    }
    Object.defineProperty(globalThis, 'WebSocket', { value: FakeWebSocket });
    t.after(() => {
      Object.defineProperty(globalThis, 'WebSocket', originalWebSocket);
    });
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const schedule = t.mock.method(globalThis, 'setTimeout');
    const browser = await connectBrowserTarget('9001');
    t.after(() => browser.close());
    assert.deepEqual(
      connectionTimeout.mock.calls.map(call => call.arguments),
      [[15000]]
    );
    const reply = browser.send('Browser.getVersion');
    const timedOut = assert.rejects(reply, {
      message: 'Chromium browser debugger timed out on Browser.getVersion',
    });
    t.mock.timers.runAll();
    await timedOut;
    assert.deepEqual(
      schedule.mock.calls.map(call => call.arguments[1]),
      [15000]
    );
  });

  void test('long temporary path falls back to a short socket directory', async t => {
    const warn = t.mock.method(console, 'warn', () => {});
    const original = process.env.TMPDIR;
    try {
      process.env.TMPDIR = '/tmp/' + '長'.repeat(35);
      const harness = createChromiumHarness({ tmpPrefix: 'socket-check-' });
      try {
        assert.ok(harness.workTmp.startsWith('/tmp/socket-check-'));
        assert.equal(warn.mock.callCount(), 1);
        const [message] = warn.mock.calls[0].arguments;
        assert.match(message, /socket path needs \d+ bytes \(limit \d+\)/);
        assert.ok(message.endsWith('Using ' + harness.workTmp));
      } finally {
        await harness.close();
      }
      assert.throws(
        () => createChromiumHarness({ tmpPrefix: '長'.repeat(48) }),
        /socket path needs \d+ bytes \(limit \d+\).*SingletonSocket/
      );
    } finally {
      if (original === undefined) delete process.env.TMPDIR;
      else process.env.TMPDIR = original;
    }
  });

  void test('Chromium refuses arguments that override harness settings', async () => {
    const harness = createChromiumHarness({
      tmpPrefix: 'affine-harness-test-',
    });
    try {
      for (const arg of [
        'about:blank',
        '--remote-debugging-port=9010',
        '--remote-debugging-pipe',
        '--user-data-dir=/tmp',
      ]) {
        await assert.rejects(harness.launchChromium({ args: [arg] }), {
          message: 'Invalid extra Chromium argument: ' + arg,
        });
      }
    } finally {
      await harness.close();
    }
  });

  void test('the Chromium handshake owns the profile and reaps failed launches', async t => {
    const scratch = mkdtempSync(join(tmpdir(), 'affine-harness-chrome-'));
    const wrapper = join(scratch, 'chrome-wrapper');
    const previous = process.env.CHROME_PATH;
    try {
      process.env.CHROME_PATH = wrapper;
      for (const [
        name,
        script,
        error,
      ] of /** @type {Array<[string, string, RegExp | null]>} */ ([
        [
          'early exit with an open stderr pipe',
          'tail -f /dev/null >&2 &\necho startup-failed >&2\nexit 22',
          /exited early \(22\): startup-failed/,
        ],
        ['handshake timeout', 'exec tail -f /dev/null', /DevTools timeout/],
        [
          'handshake timeout ignoring SIGTERM',
          'trap "" TERM\necho ignoring-term >&2\nexec tail -f /dev/null',
          /DevTools timeout \(running\): ignoring-term \[\d+ms\]/,
        ],
        [
          'profile in use',
          'echo "DevTools listening on ws://127.0.0.1:9001/test" >&2\nexec tail -f /dev/null',
          null,
        ],
      ])) {
        await t.test(name, async () => {
          writeFileSync(
            wrapper,
            '#!/bin/sh\necho $$ > "$0.pid"\n' + script + '\n',
            { mode: 0o755 }
          );
          const harness = createChromiumHarness({
            tmpPrefix: 'affine-harness-test-',
          });
          try {
            const launch = harness.launchChromium({
              timeoutMs: name.startsWith('handshake timeout') ? 200 : 3000,
            });
            if (error) {
              await assert.rejects(launch, error);
              assert.equal(existsSync(harness.workTmp), false);
              assertGroupGone(Number(readFileSync(wrapper + '.pid', 'utf8')));
            } else {
              assert.equal(await launch, '9001');
              await assert.rejects(harness.launchChromium(), /already in use/);
            }
          } finally {
            await harness.close();
          }
        });
      }
    } finally {
      if (previous === undefined) delete process.env.CHROME_PATH;
      else process.env.CHROME_PATH = previous;
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  void test('each way to end stops the owned process group and removes the work directory', async t => {
    for (const path of END_PATHS) {
      await t.test(path.name, { timeout: 60000 }, async st => {
        const run = await startScenario(st, path.scenario);
        assert.ok(run.info);
        assert.equal(existsSync(run.report.workTmp), true);
        if (path.scenario === 'wait') {
          run.signal(/** @type {NodeJS.Signals} */ (path.name));
        } else {
          run.go();
        }
        assert.deepEqual(await run.exit, { code: path.code, signal: null });
        await run.allDead;
        if (path.reaped) {
          assertGroupGone(run.info.pgid);
        }
        assert.equal(existsSync(run.report.workTmp), false);
        assert.doesNotMatch(run.stderr(), /\[chromium-harness\]/);
      });
    }
  });

  void test('a process group that cannot be signalled or stays alive keeps the work directory and prints its path', async t => {
    for (const path of SURVIVOR_PATHS) {
      await t.test(path.name, { timeout: 60000 }, async st => {
        const run = await startScenario(st, path.scenario);
        assert.ok(run.info);
        run.go();
        assert.deepEqual(await run.exit, { code: path.code, signal: null });
        assert.equal(existsSync(run.report.workTmp), true);
        assert.ok(
          run
            .stderr()
            .includes(
              `[chromium-harness] kept ${run.report.workTmp}: server process group ${run.info.pgid} ${path.reason}`
            ),
          run.stderr()
        );
      });
    }
  });

  void test(
    'a signal during the server health check refuses that server and each later start',
    { timeout: 60000 },
    async t => {
      const run = await startScenario(t, 'signal-during-health');
      assert.ok(run.info);
      run.go();
      assert.match(
        run.report.refusals[0],
        /Refused use of the server at http:\/\/127\.0\.0\.1:\d+: teardown is in progress/
      );
      assert.match(
        run.report.refusals[1],
        /Refused start of server: teardown is in progress/
      );
      assert.deepEqual(await run.exit, { code: 143, signal: null });
      await run.allDead;
      assertGroupGone(run.info.pgid);
      assert.equal(existsSync(run.report.workTmp), false);
    }
  );

  void test(
    'a health request without an answer stops at the time limit, the server start fails, and close() removes the work directory',
    { timeout: 60000 },
    async t => {
      const run = await startScenario(t, 'health-hangs');
      assert.match(run.report.message, /did not become healthy/);
      assert.deepEqual(await run.exit, { code: 0, signal: null });
      await run.allDead;
      assert.equal(existsSync(run.report.workTmp), false);
      assert.doesNotMatch(run.stderr(), /\[chromium-harness\]/);
    }
  );

  void test('the harness uses the browser path from CHROME_PATH as given, and close() removes the work directory after a failed launch', async t => {
    const scratch = mkdtempSync(join(tmpdir(), 'affine-harness-chrome-'));
    t.after(() => rmSync(scratch, { recursive: true, force: true }));
    // The wrapper records its start in a marker file and exits before
    // DevTools is ready.
    const wrapper = join(scratch, 'chrome-wrapper');
    const marker = `${wrapper}.started`;
    writeFileSync(wrapper, '#!/bin/sh\n: > "$0.started"\nexit 22\n', {
      mode: 0o755,
    });
    const paths = [
      {
        name: 'a shell wrapper starts, and CHROME_BIN does not replace it',
        env: { CHROME_PATH: wrapper, CHROME_BIN: process.execPath },
        message: /Chromium exited early \(22\)/,
        started: true,
      },
      {
        name: 'CHROME_BIN selects the browser when CHROME_PATH is empty',
        env: { CHROME_PATH: '', CHROME_BIN: wrapper },
        message: /Chromium exited early \(22\)/,
        started: true,
      },
      {
        name: 'a path that does not exist is an error, and CHROME_BIN does not replace it',
        env: { CHROME_PATH: join(scratch, 'missing'), CHROME_BIN: wrapper },
        message: /CHROME_PATH or CHROME_BIN does not exist/,
        started: false,
      },
    ];
    for (const path of paths) {
      await t.test(path.name, { timeout: 60000 }, async st => {
        rmSync(marker, { force: true });
        const run = await startScenario(st, 'launch-fails', path.env);
        assert.match(run.report.message, path.message);
        assert.equal(existsSync(marker), path.started);
        assert.deepEqual(await run.exit, { code: 0, signal: null });
        assert.equal(existsSync(run.report.workTmp), false);
      });
    }
  });
}

const [role, ...roleArgs] = process.argv.slice(2);
if (role === 'runner') {
  await runRunner(roleArgs);
} else if (role === 'server') {
  await runFakeServer(roleArgs);
} else if (role === 'grandchild') {
  await runGrandchild();
} else {
  registerTests();
}
