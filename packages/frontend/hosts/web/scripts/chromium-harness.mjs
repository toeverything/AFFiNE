// @ts-check

/**
 * Lifecycle owner for the real-browser verification scripts.
 *
 * One harness owns one temporary work directory and each process group that
 * the script starts. The Chromium profile is in the work directory. Chromium
 * also uses the work directory as its temporary directory, so the harness
 * removes the files that Chromium leaves there.
 *
 * Each process starts detached, as the leader of its own process group, so
 * one signal reaches the process and all its descendants. The harness does
 * not own a server behind a URL that the caller passes in, and never signals
 * that server.
 *
 * A normal end, a failed assertion, `SIGINT`, and `SIGTERM` all go through
 * `close()`. `close()` waits a limited time for each process group, and
 * removes the work directory only after each process group is gone. A forced
 * `process.exit()` cannot wait, so the `exit` handler kills each process group
 * and then removes the work directory.
 *
 * When the harness cannot signal a process group, or the group stays alive,
 * the work directory stays and its path goes to stderr.
 *
 * Uses a preinstalled Chromium and never runs `playwright install`.
 */

import { execFileSync, spawn } from 'node:child_process';
import {
  closeSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readSync,
  rmSync,
} from 'node:fs';
import { constants, tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const DEFAULT_LIMITS = {
  /** How long a process group has to end after `SIGTERM`. */
  termGraceMs: 2000,
  /** How long a process group has to be gone after `SIGKILL`. */
  groupGoneTimeoutMs: 2000,
  /** How long a server has to answer its health check. */
  serverHealthTimeoutMs: 20000,
};
const GROUP_PROBE_INTERVAL_MS = 20;
const SERVER_HEALTH_INTERVAL_MS = 100;
const DEVTOOLS_TIMEOUT_MS = 15000;
// Allow 45 seconds for a cold Chromium process to start, including SwiftShader.
// DevTools requests keep their 15 second timeout.
// Skip the SwiftShader opt-in when --disable-gpu is present.
export const CHROMIUM_LAUNCH_TIMEOUT_MS = 45000;

const CHROMIUM_ARGS = [
  '--headless=new',
  '--no-sandbox',
  '--disable-dev-shm-usage',
  '--disable-background-networking',
  '--no-first-run',
  '--no-default-browser-check',
  '--password-store=basic',
  '--use-mock-keychain',
  '--disable-sync',
  '--disable-extensions',
  '--disable-component-update',
  '--disable-dbus',
  '--metrics-recording-only',
  '--remote-debugging-port=0',
];

export const SWIFTSHADER_OPTIONS = {
  timeoutMs: CHROMIUM_LAUNCH_TIMEOUT_MS,
  args: [
    '--use-gl=angle',
    '--use-angle=swiftshader',
    '--enable-webgl',
    '--ignore-gpu-blocklist',
    '--disable-gpu-sandbox',
    '--window-size=1280,800',
  ],
};

/** @param {string} debugPort */
export async function openPageTarget(debugPort, url = 'about:blank') {
  const response = await fetch(
    `http://127.0.0.1:${debugPort}/json/new?${encodeURIComponent(url)}`,
    { method: 'PUT' }
  );
  if (!response.ok) {
    throw new Error(`Cannot open a Chromium page (HTTP ${response.status})`);
  }
  const target = await response.json();
  if (
    typeof target?.webSocketDebuggerUrl !== 'string' ||
    !target.webSocketDebuggerUrl
  ) {
    throw new Error('Chromium returned a page without a debugger URL');
  }
  return target;
}

/** @param {string} debugPort */
export async function connectBrowserTarget(debugPort) {
  const signal = AbortSignal.timeout(DEVTOOLS_TIMEOUT_MS);
  const response = await fetch(`http://127.0.0.1:${debugPort}/json/version`, {
    signal,
  });
  if (!response.ok) {
    throw new Error(
      `Cannot find the Chromium debugger (HTTP ${response.status})`
    );
  }
  const { webSocketDebuggerUrl } = await response.json();
  signal.throwIfAborted();
  const ws = new WebSocket(webSocketDebuggerUrl);
  try {
    await new Promise((resolve, reject) => {
      ws.addEventListener('open', resolve, { once: true, signal });
      ws.addEventListener('error', reject, { once: true, signal });
      signal.addEventListener('abort', () => reject(signal.reason), {
        once: true,
      });
    });
  } catch (error) {
    ws.close();
    throw error;
  }

  let nextId = 0;
  /**
   * @param {string} method
   * @returns {Promise<any>}
   */
  function send(method, params = {}) {
    const id = ++nextId;
    const listeners = new AbortController();
    return new Promise((resolve, reject) => {
      const options = { signal: listeners.signal };
      const closed = () =>
        reject(new Error('Chromium browser debugger closed'));
      ws.addEventListener('close', closed, options);
      ws.addEventListener('error', closed, options);
      ws.addEventListener(
        'message',
        event => {
          const reply = JSON.parse(event.data);
          if (reply.id !== id) return;
          if (reply.error) reject(new Error(reply.error.message));
          else resolve(reply.result);
        },
        options
      );
      const timer = setTimeout(
        () =>
          reject(new Error(`Chromium browser debugger timed out on ${method}`)),
        DEVTOOLS_TIMEOUT_MS
      );
      listeners.signal.addEventListener('abort', () => clearTimeout(timer));
      if (ws.readyState !== WebSocket.OPEN) closed();
      else ws.send(JSON.stringify({ id, method, params }));
    }).finally(() => listeners.abort());
  }

  return {
    send,
    /** @param {string} targetId */
    pageDebuggerUrl: targetId =>
      new URL(`/devtools/page/${targetId}`, webSocketDebuggerUrl).href,
    close: () => ws.close(),
  };
}

/**
 * Runs one callback in a new browser context. Close the page before the context.
 * @template {{ close: () => void }} Page
 * @param {Awaited<ReturnType<typeof connectBrowserTarget>>} browser
 * @param {(url: string) => Promise<Page>} connectPage
 * @param {(page: Page) => Promise<void>} run
 */
export async function withIsolatedPage(browser, connectPage, run) {
  const { browserContextId } = await browser.send(
    'Target.createBrowserContext',
    {
      disposeOnDetach: true,
    }
  );
  try {
    const { targetId } = await browser.send('Target.createTarget', {
      url: 'about:blank',
      browserContextId,
    });
    try {
      const page = await connectPage(browser.pageDebuggerUrl(targetId));
      try {
        await run(page);
      } finally {
        page.close();
      }
    } finally {
      await browser.send('Target.closeTarget', { targetId });
    }
  } finally {
    await browser.send('Target.disposeBrowserContext', { browserContextId });
  }
}

/** @param {string} prefix */
function createWorkDirectory(prefix) {
  // sockaddr_un.sun_path includes the terminating NUL (sys/un.h).
  const limit = process.platform === 'darwin' ? 104 : 108;
  let rejectedPath = '';
  for (const root of new Set([tmpdir(), '/tmp'])) {
    const dir = join(root, prefix + 'XXXXXX');
    // The macOS socket directory name is longer than the Linux name.
    const socket = join(
      dir,
      '.org.chromium.Chromium.scoped_dir.XXXXXX',
      'SingletonSocket'
    );
    const bytes = Buffer.byteLength(socket) + 1;
    if (bytes <= limit) {
      const workDir = mkdtempSync(join(root, prefix));
      if (rejectedPath) console.warn(`${rejectedPath}. Using ${workDir}`);
      return workDir;
    }
    rejectedPath = `Chromium socket path needs ${bytes} bytes (limit ${limit}): ${socket}`;
    if (root === '/tmp') throw new Error(rejectedPath);
  }
  throw new Error('Cannot select a Chromium socket directory');
}

/**
 * Close all resources even if one close fails.
 * @param {{ close: () => Promise<void> } | undefined} harness
 * @param {{ close: () => void } | null | undefined} connection
 * @param {import('node:http').Server | undefined} [server]
 */
export async function closeBrowserResources(harness, connection, server) {
  const results = await Promise.allSettled([
    Promise.resolve().then(() => connection?.close()),
    Promise.resolve().then(() => harness?.close()),
    server?.listening
      ? /** @type {Promise<void>} */ (
          new Promise((resolve, reject) => {
            server.close(err => (err ? reject(err) : resolve()));
          })
        )
      : undefined,
  ]);
  const failures = results.filter(result => result.status === 'rejected');
  if (failures.length) {
    throw new AggregateError(
      failures.map(f => f.reason),
      'Browser cleanup failed'
    );
  }
}

/**
 * @typedef {object} OwnedGroup
 * @property {string} label
 * @property {number} pgid
 * @property {import('node:child_process').ChildProcess} child
 * @property {Promise<void>} exited Resolves when Node has reaped the direct child.
 * @property {boolean} gone
 */

/**
 * Sends `signal` to a process group and reports the answer of the kernel.
 *
 * @param {number} pgid
 * @param {NodeJS.Signals | 0} signal
 * @returns {'alive' | 'gone' | 'denied'}
 */
function signalGroup(pgid, signal) {
  try {
    process.kill(-pgid, signal);
    return 'alive';
  } catch (err) {
    const code = /** @type {NodeJS.ErrnoException} */ (err).code;
    if (code === 'ESRCH') {
      return 'gone';
    }
    if (code === 'EPERM') {
      return 'denied';
    }
    throw err;
  }
}

/** @param {string} bin */
function isShellScriptWrapper(bin) {
  try {
    const fd = openSync(bin, 'r');
    try {
      const buf = Buffer.alloc(2);
      return readSync(fd, buf, 0, 2, 0) === 2 && buf.toString() === '#!';
    } finally {
      closeSync(fd);
    }
  } catch {
    return false;
  }
}

/**
 * Uses the path from `CHROME_PATH` or `CHROME_BIN` as given. Without one, it
 * prefers a real browser binary. A launcher script (a snap or a distribution
 * wrapper) is used only when no binary is found.
 */
function findChromiumBinary() {
  const explicit = process.env.CHROME_PATH || process.env.CHROME_BIN;
  if (explicit) {
    if (!existsSync(explicit)) {
      throw new Error(
        `The browser path from CHROME_PATH or CHROME_BIN does not exist: ${explicit}`
      );
    }
    return explicit;
  }
  const candidates = [
    ...(process.platform === 'darwin'
      ? [
          '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
          '/Applications/Chromium.app/Contents/MacOS/Chromium',
        ]
      : []),
    '/usr/bin/google-chrome-stable',
    '/usr/bin/google-chrome',
    '/usr/bin/chromium',
    '/usr/bin/chromium-browser',
  ];
  let wrapperFallback = null;
  for (const bin of candidates) {
    if (!existsSync(bin)) {
      continue;
    }
    if (isShellScriptWrapper(bin)) {
      wrapperFallback ??= bin;
      continue;
    }
    return bin;
  }
  const pwDir = join(process.env.HOME || '', '.cache/ms-playwright');
  if (existsSync(pwDir)) {
    const found = execFileSync(
      'find',
      [pwDir, '-name', 'chrome', '-type', 'f'],
      { encoding: 'utf8' }
    )
      .split('\n')
      .map(line => line.trim())
      .find(Boolean);
    if (found) {
      return found;
    }
  }
  if (wrapperFallback) {
    return wrapperFallback;
  }
  throw new Error('No preinstalled Chromium binary found on this machine');
}

/**
 * @param {{ tmpPrefix: string, limits?: Partial<typeof DEFAULT_LIMITS> }} options
 *   `tmpPrefix` names the work directory under the system temporary directory.
 *   `limits` replaces time limits. Only the lifecycle tests pass it.
 */
export function createChromiumHarness({ tmpPrefix, limits: limitOverrides }) {
  const limits = { ...DEFAULT_LIMITS, ...limitOverrides };
  const workTmp = createWorkDirectory(tmpPrefix);
  const profileDir = join(workTmp, 'chrome-profile');
  try {
    mkdirSync(profileDir);
  } catch (err) {
    rmSync(workTmp, { recursive: true, force: true });
    throw err;
  }

  /** @type {OwnedGroup[]} */
  const groups = [];
  /** `close()` aborts this controller. Then the teardown is in progress. */
  const teardown = new AbortController();
  /** @type {Promise<void> | null} */
  let closing = null;

  /**
   * Removes the work directory, or keeps it and prints why.
   *
   * @param {string[]} problems
   */
  const releaseWorkTmp = problems => {
    if (problems.length === 0) {
      try {
        rmSync(workTmp, {
          recursive: true,
          force: true,
          maxRetries: 5,
          retryDelay: 100,
        });
        return;
      } catch (err) {
        problems = [`removal failed: ${String(err)}`];
      }
    }
    console.error(`[chromium-harness] kept ${workTmp}: ${problems.join('; ')}`);
  };

  /**
   * @param {OwnedGroup} group
   * @param {boolean} denied
   */
  const describeSurvivor = (group, denied) =>
    `${group.label} process group ${group.pgid} ${
      denied ? 'cannot be signalled (EPERM)' : 'is still alive'
    }`;

  /**
   * Stops one process group and waits until it is gone.
   *
   * @param {OwnedGroup} group
   * @returns {Promise<string | null>} The reason the group survives, or `null`.
   */
  const reapGroup = async group => {
    if (group.gone) {
      return null;
    }
    let answer = signalGroup(group.pgid, 'SIGTERM');
    if (answer === 'alive') {
      /** @type {NodeJS.Timeout | undefined} */
      let grace;
      await Promise.race([
        group.exited,
        new Promise(resolve => {
          grace = setTimeout(resolve, limits.termGraceMs);
        }),
      ]);
      clearTimeout(grace);
    }
    if (!group.gone && answer !== 'gone') {
      // Kill the members that ignore `SIGTERM` or outlive the direct child.
      // Then probe. A zombie still answers signal 0. On macOS, a group that
      // holds only zombies answers `EPERM` until the system reaps them. Thus
      // only `ESRCH` means that every member is reaped.
      answer = signalGroup(group.pgid, 'SIGKILL');
      const deadline = Date.now() + limits.groupGoneTimeoutMs;
      while (answer !== 'gone' && Date.now() < deadline) {
        await delay(GROUP_PROBE_INTERVAL_MS);
        answer = signalGroup(group.pgid, 0);
      }
    }
    if (answer === 'gone') {
      group.gone = true;
    }
    if (group.gone) {
      return null;
    }
    // Let the script end although this child cannot be reaped.
    group.child.unref();
    group.child.stdout?.destroy();
    group.child.stderr?.destroy();
    return describeSurvivor(group, answer === 'denied');
  };

  const close = () => {
    teardown.abort();
    closing ??= (async () => {
      const survivors = await Promise.all(groups.map(reapGroup));
      process.off('exit', onExit);
      process.off('SIGINT', onSignal);
      process.off('SIGTERM', onSignal);
      releaseWorkTmp(survivors.filter(reason => reason !== null));
    })();
    return closing;
  };

  // The event loop has stopped: no child can be awaited, and a zombie still
  // answers signal 0. Kill each group without a probe.
  const onExit = () => {
    const problems = [];
    for (const group of groups) {
      if (!group.gone && signalGroup(group.pgid, 'SIGKILL') === 'denied') {
        problems.push(describeSurvivor(group, true));
      }
    }
    releaseWorkTmp(problems);
  };

  /** @param {NodeJS.Signals} signal */
  const onSignal = signal => {
    void close().then(() => process.exit(128 + constants.signals[signal]));
  };

  process.on('exit', onExit);
  process.on('SIGINT', onSignal);
  process.on('SIGTERM', onSignal);

  /** @param {string} label */
  const refuseDuringTeardown = label => {
    if (teardown.signal.aborted) {
      throw new Error(`Refused ${label}: teardown is in progress`);
    }
  };

  /**
   * Starts a detached process and registers its process group.
   *
   * @param {string} label
   * @param {string} bin
   * @param {string[]} args
   * @param {import('node:child_process').SpawnOptions} options
   */
  const spawnOwned = (label, bin, args, options) => {
    refuseDuringTeardown(`start of ${label}`);
    const child = spawn(bin, args, { ...options, detached: true });
    const pgid = child.pid;
    /** @type {Promise<void>} */
    const exited = new Promise(resolve => {
      child.once('exit', () => resolve());
      child.once('error', () => resolve());
    });
    if (pgid === undefined) {
      throw new Error(`Failed to start ${label}: ${bin}`);
    }
    const group = { label, pgid, child, exited, gone: false };
    // The group can be empty when its leader exits. Record that now. Later,
    // the system can give the same ID to a process group of a different owner.
    child.once('exit', () => {
      group.gone = signalGroup(pgid, 0) === 'gone';
    });
    groups.push(group);
    return child;
  };

  /**
   * Starts a server and waits until `<baseUrl>/healthz` answers.
   *
   * A server that binds to an assigned port can publish its URL after start.
   *
   * @param {{ bin: string, args: string[], baseUrl: string | (() => string | undefined) }} options
   */
  const startServer = async ({ bin, args, baseUrl }) => {
    const server = spawnOwned('server', bin, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let logs = '';
    for (const stream of [server.stdout, server.stderr]) {
      stream?.on('data', chunk => {
        logs += String(chunk);
      });
    }
    const deadline = Date.now() + limits.serverHealthTimeoutMs;
    let healthy = false;
    let url = typeof baseUrl === 'string' ? baseUrl : undefined;
    while (
      !healthy &&
      !teardown.signal.aborted &&
      server.exitCode === null &&
      server.signalCode === null &&
      Date.now() < deadline
    ) {
      if (typeof baseUrl === 'function') url ??= baseUrl();
      if (!url) {
        await delay(SERVER_HEALTH_INTERVAL_MS);
        continue;
      }
      try {
        // The time limit and the teardown each stop a request in flight.
        const res = await fetch(`${url}/healthz`, {
          signal: AbortSignal.any([
            teardown.signal,
            AbortSignal.timeout(Math.max(1, deadline - Date.now())),
          ]),
        });
        healthy = res.ok && Date.now() <= deadline;
      } catch {
        // Server still booting, or the request stopped.
      }
      if (!healthy) {
        await delay(SERVER_HEALTH_INTERVAL_MS);
      }
    }
    // A signal can start the teardown while the health request is in flight.
    const address = url ?? 'an unpublished URL';
    refuseDuringTeardown(`use of the server at ${address}`);
    if (!healthy) {
      throw new Error(
        `Server at ${address} did not become healthy\nServer logs:\n${logs}`
      );
    }
  };

  /**
   * Starts headless Chromium on the harness profile.
   *
   * @param {{args?: string[], timeoutMs?: number}} [options]
   * @returns {Promise<string>} The DevTools HTTP port.
   */
  const launchChromium = async ({
    args = [],
    timeoutMs = CHROMIUM_LAUNCH_TIMEOUT_MS,
  } = {}) => {
    for (const arg of args) {
      if (
        !arg.startsWith('--') ||
        /^--(?:remote-debugging[^=]*|user-data-dir)(?:=|$)/.test(arg)
      ) {
        throw new Error(`Invalid extra Chromium argument: ${arg}`);
      }
    }
    if (groups.some(group => group.label === 'Chromium' && !group.gone)) {
      throw new Error('The Chromium profile is already in use');
    }
    const startedAt = Date.now();
    const addSwiftShaderFlag = !args.some(arg =>
      /^--(?:disable-gpu|enable-unsafe-swiftshader)(?:=|$)/.test(arg)
    );
    const chrome = spawnOwned(
      'Chromium',
      findChromiumBinary(),
      [
        ...CHROMIUM_ARGS,
        ...(addSwiftShaderFlag ? ['--enable-unsafe-swiftshader'] : []),
        ...args,
        `--user-data-dir=${profileDir}`,
        'about:blank',
      ],
      {
        stdio: ['ignore', 'ignore', 'pipe'],
        env: {
          ...process.env,
          TMPDIR: workTmp,
          // Chromium on macOS reads this name and not `TMPDIR`.
          MAC_CHROMIUM_TMPDIR: workTmp,
          DBUS_SESSION_BUS_ADDRESS: 'disabled:',
          DBUS_SYSTEM_BUS_ADDRESS: 'disabled:',
        },
      }
    );
    const stderr = /** @type {import('node:stream').Readable} */ (
      chrome.stderr
    );
    /** @type {string} */
    const browserWsUrl = await new Promise((resolveWs, rejectWs) => {
      let stderrBuf = '';
      let waiting = true;
      /** @param {string} reason */
      const fail = reason => {
        if (!waiting) return;
        waiting = false;
        clearTimeout(timer);
        // Drain buffered stderr. A descendant can keep the pipe open after exit.
        setImmediate(() => {
          const status = chrome.signalCode ?? chrome.exitCode ?? 'running';
          const elapsedMs = Date.now() - startedAt;
          const stderrTail = stderrBuf.slice(-2000).replace(/\n+$/, '');
          void close().then(() => {
            const detail = stderrTail ? `${stderrTail} ` : '';
            rejectWs(
              new Error(
                `Chromium ${reason} (${status}): ${detail}[${elapsedMs}ms]`
              )
            );
          }, rejectWs);
        });
      };
      const timer = setTimeout(() => fail('DevTools timeout'), timeoutMs);
      /** @param {unknown} chunk */
      const onData = chunk => {
        stderrBuf += String(chunk);
        const m = stderrBuf.match(/DevTools listening on (ws:\/\/\S+)\s/);
        if (m && waiting) {
          waiting = false;
          clearTimeout(timer);
          stderr.off('data', onData);
          stderr.resume();
          resolveWs(m[1]);
        }
      };
      stderr.on('data', onData);
      chrome.once('exit', () => fail('exited early'));
      chrome.once('close', () => fail('exited early'));
    });
    refuseDuringTeardown('use of Chromium');
    return new URL(browserWsUrl).port;
  };

  return { workTmp, profileDir, startServer, launchChromium, close };
}
