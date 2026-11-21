#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { openCdpBrowser, resolveChromiumExecutable } from './cdp-driver.mjs';
import {
  compareParity,
  formatParitySummary,
  loadDeviations,
} from './compare-parity.mjs';
import {
  createVirtualClockDriver,
  DEFAULT_WAIT_READY_TIMEOUT_MS,
  resolveJsSnapshot,
} from './js-driver.mjs';
import {
  hostToBinaryName,
  loadScenario,
  toNativeShotBatch,
} from './parity-schema.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const DEFAULT_DEVIATIONS_PATH = join(HERE, 'intentional-deviations.json');
const DEFAULT_FETCH_HARNESS = join(HERE, 'fetch-harness.sh');
const DEFAULT_CACHE_DIR = '/var/tmp/affine-riir-oracle-cache';

const ALLOWED_DRIVERS = new Set(['auto', 'cdp', 'playwright']);

const NON_DOM_STEP_OPS = new Set([
  'dump_ids',
  'wait_frames',
  'advance_ms',
  'shot',
]);

export function inferWaitReadySelector(scenario) {
  for (const step of scenario?.steps ?? []) {
    if (!step || NON_DOM_STEP_OPS.has(step.op)) continue;
    const sel =
      typeof step.js_selector === 'string' ? step.js_selector.trim() : '';
    if (sel.length > 0 && !sel.includes('{{')) {
      return sel;
    }
    return null;
  }
  return null;
}

export function resolveWaitReadySelector(scenario, explicitWaitReady) {
  if (explicitWaitReady === null) return null;
  if (typeof explicitWaitReady === 'string') {
    const trimmed = explicitWaitReady.trim();
    return trimmed.length > 0 ? trimmed : null;
  }
  return inferWaitReadySelector(scenario);
}

export function parseCliArgs(argv) {
  const opts = {
    scenario: null,
    nativeBin: null,
    nativeSnapshot: null,
    nativeImage: null,
    oracle: null,
    recordOracle: null,
    jsUrl: null,
    cdpUrl: null,
    chromium: null,
    driverMode: 'auto',
    waitReady: undefined,
    waitReadyTimeoutMs: DEFAULT_WAIT_READY_TIMEOUT_MS,
    cacheDir: DEFAULT_CACHE_DIR,
    v0275Sha: 'v0.27.5',
    deviations: DEFAULT_DEVIATIONS_PATH,
    outDir: null,
    jsImage: null,
    leftLabel: 'JS 0.27.5',
    rightLabel: 'Native',
    gate: false,
    reportAll: false,
    allowNativeFixture: false,
    jsBindings: {},
  };
  const valueFlags = new Map([
    ['--scenario', 'scenario'],
    ['--native-bin', 'nativeBin'],
    ['--native-snapshot', 'nativeSnapshot'],
    ['--native-image', 'nativeImage'],
    ['--oracle', 'oracle'],
    ['--record-oracle', 'recordOracle'],
    ['--js-url', 'jsUrl'],
    ['--cdp-url', 'cdpUrl'],
    ['--chromium', 'chromium'],
    ['--driver', 'driverMode'],
    ['--cache-dir', 'cacheDir'],
    ['--v0275-sha', 'v0275Sha'],
    ['--deviations', 'deviations'],
    ['--out-dir', 'outDir'],
    ['--js-image', 'jsImage'],
    ['--left-label', 'leftLabel'],
    ['--right-label', 'rightLabel'],
  ]);

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--gate') {
      opts.gate = true;
    } else if (arg === '--report-all') {
      opts.reportAll = true;
    } else if (arg === '--allow-native-fixture') {
      opts.allowNativeFixture = true;
    } else if (arg === '--wait-ready') {
      const value = argv[++i];
      if (!value || value.trim().length === 0 || value.startsWith('-')) {
        throw new Error('--wait-ready requires a CSS selector or "none"');
      }
      const trimmed = value.trim();
      opts.waitReady = trimmed.toLowerCase() === 'none' ? null : trimmed;
    } else if (arg === '--wait-ready-timeout') {
      const raw = argv[++i];
      if (!raw || !/^\d+$/.test(raw)) {
        throw new Error(
          '--wait-ready-timeout must be a positive integer (milliseconds)'
        );
      }
      const parsed = Number.parseInt(raw, 10);
      if (!Number.isSafeInteger(parsed) || parsed <= 0) {
        throw new Error(
          '--wait-ready-timeout must be a positive integer (milliseconds)'
        );
      }
      opts.waitReadyTimeoutMs = parsed;
    } else if (arg === '--js-bind') {
      const value = argv[++i] ?? '';
      const eq = value.indexOf('=');
      if (eq <= 0) throw new Error('--js-bind requires <name>=<value>');
      opts.jsBindings[value.slice(0, eq)] = value.slice(eq + 1);
    } else if (valueFlags.has(arg)) {
      const value = argv[++i];
      if (!value) throw new Error(`${arg} requires a value`);
      opts[valueFlags.get(arg)] = value;
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  if (!ALLOWED_DRIVERS.has(opts.driverMode)) {
    throw new Error(
      `--driver "${opts.driverMode}" must be one of ${[...ALLOWED_DRIVERS].join(', ')}`
    );
  }
  if (!opts.gate && !opts.reportAll) {
    opts.gate = true;
  }
  if (!opts.scenario) {
    throw new Error(
      'usage: run-parity.mjs --scenario <file> [--native-bin <path>] [--oracle <file>] [--js-url <url>] [--cdp-url <url>] [--chromium <path>] [--driver auto|cdp|playwright] [--wait-ready <css-selector|none>] [--wait-ready-timeout <ms>] [--record-oracle <file>] [--allow-native-fixture] [--out-dir <dir>] [--gate] [--report-all] [--left-label <text>] [--right-label <text>] [--js-image <png>] [--js-bind <name>=<value>]...'
    );
  }
  return opts;
}

function resolveNativeBinary(scenario, nativeBin) {
  if (nativeBin) {
    return resolve(nativeBin);
  }
  const binName = hostToBinaryName(scenario.host);
  const resolved = execFileSync(DEFAULT_FETCH_HARNESS, ['--bin', binName], {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'inherit'],
  }).trim();
  if (!resolved) {
    throw new Error(`fetch-harness.sh returned no path for ${binName}`);
  }
  return resolved;
}

function runNativeBatch({ binaryPath, scenario, outDir }) {
  const nativeOutDir = join(outDir, 'native');
  mkdirSync(nativeOutDir, { recursive: true });
  const batch = toNativeShotBatch(scenario);
  const batchPath = join(outDir, 'native-batch.json');
  writeFileSync(batchPath, JSON.stringify(batch, null, 2) + '\n');

  execFileSync(
    binaryPath,
    ['shot', '--script', batchPath, '--out-dir', nativeOutDir],
    { stdio: 'inherit' }
  );

  const shotStep = [...batch.steps]
    .reverse()
    .find(s => s.op === 'shot' && s.snapshot_out);
  const snapshotPath = join(nativeOutDir, shotStep.snapshot_out);
  const imagePath = join(nativeOutDir, shotStep.out);
  const snapshot = JSON.parse(readFileSync(snapshotPath, 'utf8'));
  return { batchPath, snapshotPath, imagePath, snapshot };
}

async function importPlaywright() {
  try {
    return await import('playwright');
  } catch {
    return import('playwright-core');
  }
}

function createPlaywrightDriverForUrl(
  scenario,
  {
    bindingOverrides = {},
    chromiumPath = null,
    env = process.env,
    waitReady = null,
    waitReadyTimeoutMs = DEFAULT_WAIT_READY_TIMEOUT_MS,
  } = {}
) {
  return {
    async run(targetScenario, runOpts) {
      const pw = await importPlaywright();
      const executablePath = resolveChromiumExecutable({
        explicitPath: chromiumPath,
        env,
      });
      const launchOpts = { headless: true };
      if (executablePath) {
        launchOpts.executablePath = executablePath;
      }
      const browser = await pw.chromium.launch(launchOpts);
      try {
        const context = await browser.newContext({
          viewport: scenario.viewport,
          deviceScaleFactor: scenario.scale_factor,
          colorScheme: scenario.theme,
        });
        const page = await context.newPage();
        const baseDriver = createVirtualClockDriver(page, {
          bindingOverrides,
          waitReady,
          waitReadyTimeoutMs,
        });
        return await baseDriver.run(targetScenario, runOpts);
      } finally {
        await browser.close();
      }
    },
  };
}

export function createLiveDriverForUrl(
  scenario,
  {
    bindingOverrides = {},
    cdpUrl = null,
    chromiumPath = null,
    driverMode = 'auto',
    env = process.env,
    openCdpBrowserImpl = openCdpBrowser,
    waitReady,
    waitReadyTimeoutMs = DEFAULT_WAIT_READY_TIMEOUT_MS,
  } = {}
) {
  const effectiveCdpUrl = cdpUrl ?? env?.RIIR_CDP_URL ?? null;
  const effectiveWaitReady = resolveWaitReadySelector(scenario, waitReady);
  if (driverMode === 'playwright') {
    return createPlaywrightDriverForUrl(scenario, {
      bindingOverrides,
      chromiumPath,
      env,
      waitReady: effectiveWaitReady,
      waitReadyTimeoutMs,
    });
  }

  return {
    async run(targetScenario, runOpts) {
      const hasSystemChromium =
        Boolean(effectiveCdpUrl) ||
        Boolean(
          resolveChromiumExecutable({
            explicitPath: chromiumPath,
            env,
          })
        );

      if (driverMode === 'cdp' || hasSystemChromium) {
        const { page, close } = await openCdpBrowserImpl({
          cdpUrl: effectiveCdpUrl,
          chromiumPath,
          viewport: scenario.viewport,
          scaleFactor: scenario.scale_factor,
          theme: scenario.theme,
          env,
        });
        try {
          const baseDriver = createVirtualClockDriver(page, {
            bindingOverrides,
            waitReady: effectiveWaitReady,
            waitReadyTimeoutMs,
          });
          return await baseDriver.run(targetScenario, runOpts);
        } finally {
          await close();
        }
      }

      let pw;
      try {
        pw = await importPlaywright();
      } catch (err) {
        throw new Error(
          `No system Chromium executable found and Playwright fallback failed (${err.message}); pass --chromium <path>, --cdp-url <url>, or set RIIR_CHROMIUM_EXECUTABLE`,
          { cause: err }
        );
      }
      let browser;
      try {
        const executablePath = resolveChromiumExecutable({
          explicitPath: chromiumPath,
          env,
        });
        const launchOpts = { headless: true };
        if (executablePath) {
          launchOpts.executablePath = executablePath;
        }
        browser = await pw.chromium.launch(launchOpts);
      } catch (err) {
        throw new Error(
          `No system Chromium executable found and Playwright launch failed (${err.message}); pass --chromium <path>, --cdp-url <url>, or set RIIR_CHROMIUM_EXECUTABLE`,
          { cause: err }
        );
      }
      try {
        const context = await browser.newContext({
          viewport: scenario.viewport,
          deviceScaleFactor: scenario.scale_factor,
          colorScheme: scenario.theme,
        });
        const page = await context.newPage();
        const baseDriver = createVirtualClockDriver(page, {
          bindingOverrides,
          waitReady: effectiveWaitReady,
          waitReadyTimeoutMs,
        });
        return await baseDriver.run(targetScenario, runOpts);
      } finally {
        await browser.close();
      }
    },
  };
}

export async function runParityOrchestration(opts) {
  const scenario = loadScenario(opts.scenario);
  const outDir = opts.outDir
    ? resolve(opts.outDir)
    : mkdtempSync(join(tmpdir(), `affine-riir-${scenario.id}-`));
  mkdirSync(outDir, { recursive: true });

  let nativeSnapshot;
  let nativeImagePath = opts.nativeImage ? resolve(opts.nativeImage) : null;
  let nativeBinPath = opts.nativeBin ? resolve(opts.nativeBin) : null;

  if (opts.nativeSnapshot) {
    nativeSnapshot = JSON.parse(readFileSync(opts.nativeSnapshot, 'utf8'));
  } else {
    nativeBinPath = resolveNativeBinary(scenario, opts.nativeBin);
    const nativeRun = runNativeBatch({
      binaryPath: nativeBinPath,
      scenario,
      outDir,
    });
    nativeSnapshot = nativeRun.snapshot;
    nativeImagePath = nativeRun.imagePath;
  }

  let jsImagePath = opts.jsImage ? resolve(opts.jsImage) : null;
  let liveDriver = typeof opts.driver === 'object' ? opts.driver : null;
  const driverMode =
    typeof opts.driver === 'string' ? opts.driver : (opts.driverMode ?? 'auto');
  if (!liveDriver && opts.jsUrl) {
    liveDriver = createLiveDriverForUrl(scenario, {
      bindingOverrides: opts.jsBindings ?? {},
      cdpUrl: opts.cdpUrl ?? null,
      chromiumPath: opts.chromium ?? null,
      driverMode,
      waitReady: opts.waitReady,
      waitReadyTimeoutMs: opts.waitReadyTimeoutMs,
    });
    if (!jsImagePath) {
      jsImagePath = join(outDir, 'js.png');
    }
  }

  const jsResolved = await resolveJsSnapshot({
    scenario,
    oraclePath: opts.oracle,
    recordOraclePath: opts.recordOracle,
    cacheDir: opts.cacheDir,
    v0275Sha: opts.v0275Sha,
    envInfo: opts.envInfo ?? {},
    driver: liveDriver,
    jsUrl: opts.jsUrl,
    imageOut: jsImagePath,
  });

  const deviations =
    opts.deviations && existsSync(opts.deviations)
      ? loadDeviations(opts.deviations)
      : [];

  const report = compareParity({
    scenario,
    jsSnapshot: jsResolved.snapshot,
    nativeSnapshot,
    deviations,
    gate: opts.gate,
    reportAll: opts.reportAll,
    oracleKind: jsResolved.oracleKind,
    allowNativeFixture: opts.allowNativeFixture ?? false,
  });

  let compareImagePath = null;
  if (
    !report.passed &&
    jsImagePath &&
    nativeImagePath &&
    nativeBinPath &&
    existsSync(jsImagePath) &&
    existsSync(nativeImagePath)
  ) {
    compareImagePath = join(outDir, `${scenario.id}-diff.png`);
    execFileSync(
      nativeBinPath,
      [
        'compare',
        jsImagePath,
        nativeImagePath,
        '--out',
        compareImagePath,
        '--title',
        scenario.id,
        '--left-label',
        opts.leftLabel,
        '--right-label',
        opts.rightLabel,
        '--diff',
      ],
      { stdio: 'inherit' }
    );
  }

  const fullReport = {
    ...report,
    oracle_source: jsResolved.source,
    oracle_kind: jsResolved.oracleKind,
    oracle_cache_key: jsResolved.cacheKey,
    native_image: nativeImagePath,
    js_image: jsImagePath,
    compare_image: compareImagePath,
  };
  const reportPath = join(outDir, 'parity-report.json');
  writeFileSync(reportPath, JSON.stringify(fullReport, null, 2) + '\n');
  return { report: fullReport, reportPath, outDir };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  const opts = parseCliArgs(process.argv.slice(2));
  const { report, reportPath } = await runParityOrchestration(opts);
  process.stdout.write(formatParitySummary(report) + '\n');
  process.stdout.write(`[parity] report: ${reportPath}\n`);
  if (opts.gate && !report.passed) {
    process.exitCode = 1;
  }
}
