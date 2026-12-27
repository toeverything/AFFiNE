import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  compareParity,
  formatParitySummary,
  validateDeviations,
} from './compare-parity.mjs';
import {
  buildJsBindingLookup,
  createJsBindings,
  fillJsSelector,
} from './js-bindings.mjs';
import {
  buildDomSnapshotEvaluator,
  collectJsTargetSpecs,
  computeEnvHash,
  computeOracleCacheKey,
  createVirtualClockDriver,
  loadOracleFile,
  normalizePlaywrightKey,
  readOracleCache,
  resolveJsSnapshot,
  resolvePlaywrightModifiers,
  writeOracleCache,
} from './js-driver.mjs';
import {
  computeScenarioHash,
  loadScenario,
  toNativeShotBatch,
  validateScenario,
} from './parity-schema.mjs';
import { runParityOrchestration } from './run-parity.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));

function makeScenario(overrides = {}) {
  return validateScenario({
    schema_version: 1,
    id: 'db-481-multiselect',
    host: 'bs',
    viewport: { width: 1280, height: 800 },
    scale_factor: 1.0,
    theme: 'light',
    host_config: { route: 'page' },
    steps: [
      { op: 'dump_ids', prefix: 'page.block.showcase-database' },
      { op: 'scroll', id: 'page.block.showcase-intro', dx: 0, dy: -2400 },
      {
        op: 'click_id',
        id: 'page.block.showcase-database.cell.showcase-db-row-1.col-tags',
      },
      { op: 'type_text', text: '5a' },
      { op: 'key', key: 'enter' },
      { op: 'advance_ms', ms: 16 },
    ],
    checks: [
      {
        id: 'popover-box',
        target: 'overlay.database_popover',
        anchor: 'page.block.showcase-database.cell.showcase-db-row-1.col-tags',
        text_axis: 'none',
        metrics: [
          'exists',
          'dx',
          'dy',
          'width',
          'height',
          'paint.padding',
          'paint.corner_radii',
          'paint.bg_rgba',
          'paint.opacity',
        ],
      },
      {
        id: 'cell-tags',
        target: 'page.block.showcase-database.cell.showcase-db-row-1.col-tags',
        text_axis: 'horizontal',
        metrics: ['text', 'line_count', 'width', 'height'],
      },
    ],
    ...overrides,
  });
}

function makeBaseSnapshot() {
  return {
    viewport: { x: 0, y: 0, width: 1280, height: 800 },
    scale_factor: 1.0,
    elements: {
      'page.block.showcase-database.cell.showcase-db-row-1.col-tags': {
        id: 'page.block.showcase-database.cell.showcase-db-row-1.col-tags',
        local_id:
          'page.block.showcase-database.cell.showcase-db-row-1.col-tags',
        surface: [],
        bounds: { x: 420, y: 300, width: 180, height: 34 },
        text: 'mobile ui 5a',
        role: 'generic',
        interactive: true,
        focused: false,
        text_metrics: {
          first_baseline: null,
          first_line: { x: 428, y: 307, width: 100, height: 20 },
          line_count: 1,
          overflowed: false,
          ellipsis_allowed: false,
        },
        paint: {
          bounds: { x: 420, y: 300, width: 180, height: 34 },
          opacity: 1.0,
          padding: [4, 8, 4, 8],
          corner_radii: [0, 0, 0, 0],
          bg_rgba: [255, 255, 255, 255],
        },
      },
      'overlay.database_popover': {
        id: 'overlay.database_popover',
        local_id: 'overlay.database_popover',
        surface: [],
        bounds: { x: 420, y: 300, width: 400, height: 180 },
        text: '5a',
        role: 'overlay',
        interactive: true,
        focused: true,
        text_metrics: {
          first_baseline: null,
          first_line: { x: 432, y: 310, width: 20, height: 18 },
          line_count: 1,
          overflowed: false,
          ellipsis_allowed: false,
        },
        paint: {
          bounds: { x: 420, y: 300, width: 400, height: 180 },
          opacity: 1.0,
          padding: [8, 8, 8, 8],
          corner_radii: [8, 8, 8, 8],
          bg_rgba: [255, 255, 255, 255],
        },
      },
    },
    hit_probes: [],
  };
}

void test('positive case: snapshots within three-tier tolerances pass --gate', () => {
  const scenario = makeScenario();
  const jsSnapshot = makeBaseSnapshot();
  const nativeSnapshot = structuredClone(jsSnapshot);

  nativeSnapshot.elements['overlay.database_popover'].paint.bounds.x += 0.75;
  nativeSnapshot.elements['overlay.database_popover'].paint.bounds.width -= 0.5;
  nativeSnapshot.elements['overlay.database_popover'].paint.bg_rgba = [
    254, 255, 255, 255,
  ];
  nativeSnapshot.elements[
    'page.block.showcase-database.cell.showcase-db-row-1.col-tags'
  ].paint.bounds.width += 2.8;

  const report = compareParity({
    scenario,
    jsSnapshot,
    nativeSnapshot,
    gate: true,
    reportAll: false,
  });

  assert.equal(report.passed, true, formatParitySummary(report));
  assert.equal(report.summary.failed, 0);
  assert.equal(report.summary.unmeasured, 0);
  assert.equal(report.summary.faults, 0);
});

void test('negative 1: geometry regression fails --gate and lists all mismatches in --report-all', () => {
  const scenario = makeScenario();
  const jsSnapshot = makeBaseSnapshot();
  const nativeSnapshot = structuredClone(jsSnapshot);

  nativeSnapshot.elements['overlay.database_popover'].paint.bounds.x += 12.0;
  nativeSnapshot.elements['overlay.database_popover'].paint.bounds.width +=
    18.0;
  nativeSnapshot.elements[
    'page.block.showcase-database.cell.showcase-db-row-1.col-tags'
  ].paint.bounds.height += 4.0;

  const gateReport = compareParity({
    scenario,
    jsSnapshot,
    nativeSnapshot,
    gate: true,
    reportAll: false,
  });
  assert.equal(gateReport.passed, false);
  assert.equal(gateReport.stopped_early, true);
  assert.equal(gateReport.summary.failed, 1);
  assert.equal(gateReport.results.find(r => r.status === 'FAIL').metric, 'dx');

  const fullReport = compareParity({
    scenario,
    jsSnapshot,
    nativeSnapshot,
    gate: true,
    reportAll: true,
  });
  assert.equal(fullReport.passed, false);
  assert.equal(fullReport.stopped_early, false);
  assert.deepEqual(
    fullReport.results
      .filter(r => r.status === 'FAIL')
      .map(r => `${r.check_id}.${r.metric}`),
    ['popover-box.dx', 'popover-box.width', 'cell-tags.height']
  );
});

void test('negative 2: missing fields stay UNMEASURED and DuplicateSnapshotId / AmbiguousTarget hard-fail', () => {
  const scenario = makeScenario();
  const jsSnapshot = makeBaseSnapshot();
  const nativeMissing = structuredClone(jsSnapshot);
  delete nativeMissing.elements['overlay.database_popover'].paint.bg_rgba;
  delete nativeMissing.elements[
    'page.block.showcase-database.cell.showcase-db-row-1.col-tags'
  ].text_metrics;

  const missingReport = compareParity({
    scenario,
    jsSnapshot,
    nativeSnapshot: nativeMissing,
    gate: true,
    reportAll: true,
  });
  assert.equal(missingReport.passed, false);
  assert.equal(missingReport.summary.unmeasured, 2);
  assert.deepEqual(
    missingReport.results
      .filter(r => r.status === 'UNMEASURED')
      .map(r => `${r.check_id}.${r.metric}`),
    ['popover-box.paint.bg_rgba', 'cell-tags.line_count']
  );

  const nativeDup = structuredClone(jsSnapshot);
  nativeDup.repeated_ids = { 'overlay.database_popover': 2 };
  const dupReport = compareParity({
    scenario,
    jsSnapshot,
    nativeSnapshot: nativeDup,
    gate: true,
    reportAll: true,
  });
  assert.equal(dupReport.passed, false);
  assert.equal(dupReport.snapshot_faults[0].code, 'DuplicateSnapshotId');

  const splitScenario = makeScenario({
    id: 'split-ambiguous',
    checks: [
      { id: 'title-check', target: 'page.title_block', metrics: ['width'] },
    ],
  });
  const splitSnapshot = {
    viewport: { x: 0, y: 0, width: 1280, height: 800 },
    scale_factor: 1.0,
    elements: {
      'pane.0/page.title_block': {
        id: 'pane.0/page.title_block',
        local_id: 'page.title_block',
        surface: ['pane.0'],
        bounds: { x: 40, y: 60, width: 400, height: 40 },
      },
      'pane.1/page.title_block': {
        id: 'pane.1/page.title_block',
        local_id: 'page.title_block',
        surface: ['pane.1'],
        bounds: { x: 680, y: 60, width: 400, height: 40 },
      },
    },
    hit_probes: [],
  };
  const ambigReport = compareParity({
    scenario: splitScenario,
    jsSnapshot: splitSnapshot,
    nativeSnapshot: splitSnapshot,
    gate: true,
    reportAll: true,
  });
  assert.equal(ambigReport.passed, false);
  assert.equal(ambigReport.results[0].native_fault.code, 'AmbiguousTarget');
  assert.deepEqual(ambigReport.results[0].native_fault.candidates, [
    'pane.0/page.title_block',
    'pane.1/page.title_block',
  ]);
});

void test('negative 3: intentional-deviations checks both JS and Native sides and rejects wildcards', () => {
  assert.throws(
    () =>
      validateDeviations({
        schema_version: 1,
        deviations: [
          {
            scenario_scope: 'db-481-*',
            selector: 'overlay.database_popover',
            field: 'width',
            js_expected: 400,
            native_expected: 416,
            decision_ref: 'ADR-001',
          },
        ],
      }),
    /wildcards/
  );

  const scenario = makeScenario();
  const deviations = validateDeviations({
    schema_version: 1,
    deviations: [
      {
        scenario_scope: 'db-481-multiselect',
        selector: 'overlay.database_popover',
        field: 'width',
        js_expected: 400,
        native_expected: 416,
        decision_ref: 'ADR-481-popover-width',
      },
    ],
  });

  const jsSnapshot = makeBaseSnapshot();
  const nativeMatch = structuredClone(jsSnapshot);
  nativeMatch.elements['overlay.database_popover'].paint.bounds.width = 416;

  const okReport = compareParity({
    scenario,
    jsSnapshot,
    nativeSnapshot: nativeMatch,
    deviations,
    gate: true,
    reportAll: true,
  });
  assert.equal(okReport.passed, true);
  assert.equal(okReport.summary.deviation_matched, 1);

  const jsDrift = structuredClone(jsSnapshot);
  jsDrift.elements['overlay.database_popover'].paint.bounds.width = 408;
  const jsDriftReport = compareParity({
    scenario,
    jsSnapshot: jsDrift,
    nativeSnapshot: nativeMatch,
    deviations,
    gate: true,
    reportAll: true,
  });
  assert.equal(jsDriftReport.passed, false);
  assert.equal(
    jsDriftReport.results.find(
      r => r.metric === 'width' && r.check_id === 'popover-box'
    ).status,
    'DEVIATION_JS_DRIFT'
  );

  const nativeDrift = structuredClone(jsSnapshot);
  nativeDrift.elements['overlay.database_popover'].paint.bounds.width = 424;
  const nativeDriftReport = compareParity({
    scenario,
    jsSnapshot,
    nativeSnapshot: nativeDrift,
    deviations,
    gate: true,
    reportAll: true,
  });
  assert.equal(nativeDriftReport.passed, false);
  assert.equal(
    nativeDriftReport.results.find(
      r => r.metric === 'width' && r.check_id === 'popover-box'
    ).status,
    'DEVIATION_NATIVE_DRIFT'
  );
});

void test('exists dual-absent and count/order dual-empty fail as UNMEASURED unless explicitly opted in', () => {
  const emptySnap = {
    viewport: { x: 0, y: 0, width: 1280, height: 800 },
    scale_factor: 1.0,
    elements: {},
    hit_probes: [],
  };
  const absentScenario = makeScenario({
    id: 'absent-check',
    checks: [
      { id: 'ghost', target: 'overlay.ghost', metrics: ['exists'] },
      {
        id: 'empty-list',
        prefix: 'overlay.item.',
        metrics: ['count', 'order'],
      },
    ],
  });
  const failReport = compareParity({
    scenario: absentScenario,
    jsSnapshot: emptySnap,
    nativeSnapshot: emptySnap,
    gate: true,
    reportAll: true,
  });
  assert.equal(failReport.passed, false);
  assert.equal(failReport.summary.unmeasured, 3);

  const optedInScenario = makeScenario({
    id: 'absent-optin',
    checks: [
      {
        id: 'ghost',
        target: 'overlay.ghost',
        metrics: ['exists'],
        expect_absent: true,
      },
      {
        id: 'empty-list',
        prefix: 'overlay.item.',
        metrics: ['count', 'order'],
        expect_empty: true,
      },
    ],
  });
  const passReport = compareParity({
    scenario: optedInScenario,
    jsSnapshot: emptySnap,
    nativeSnapshot: emptySnap,
    gate: true,
    reportAll: true,
  });
  assert.equal(passReport.passed, true);
});

void test('order compares visual screen coordinates, strips surface prefix, and rejects multi-surface prefix', () => {
  const jsSnap = {
    viewport: { x: 0, y: 0, width: 1280, height: 800 },
    scale_factor: 1.0,
    elements: {
      'item.a': {
        id: 'item.a',
        local_id: 'item.a',
        surface: [],
        bounds: { x: 10, y: 100, width: 80, height: 20 },
      },
      'item.b': {
        id: 'item.b',
        local_id: 'item.b',
        surface: [],
        bounds: { x: 10, y: 140, width: 80, height: 20 },
      },
    },
  };
  const nativeSameOrder = {
    viewport: { x: 0, y: 0, width: 1280, height: 800 },
    scale_factor: 1.0,
    elements: {
      'pane.0/item.a': {
        id: 'pane.0/item.a',
        local_id: 'item.a',
        surface: ['pane.0'],
        bounds: { x: 10, y: 100, width: 80, height: 20 },
      },
      'pane.0/item.b': {
        id: 'pane.0/item.b',
        local_id: 'item.b',
        surface: ['pane.0'],
        bounds: { x: 10, y: 140, width: 80, height: 20 },
      },
    },
  };
  const nativeSwapped = {
    viewport: { x: 0, y: 0, width: 1280, height: 800 },
    scale_factor: 1.0,
    elements: {
      'pane.0/item.a': {
        id: 'pane.0/item.a',
        local_id: 'item.a',
        surface: ['pane.0'],
        bounds: { x: 10, y: 160, width: 80, height: 20 },
      },
      'pane.0/item.b': {
        id: 'pane.0/item.b',
        local_id: 'item.b',
        surface: ['pane.0'],
        bounds: { x: 10, y: 100, width: 80, height: 20 },
      },
    },
  };
  const scenario = makeScenario({
    id: 'order-check',
    checks: [{ id: 'items', prefix: 'item.', metrics: ['count', 'order'] }],
  });

  assert.equal(
    compareParity({
      scenario,
      jsSnapshot: jsSnap,
      nativeSnapshot: nativeSameOrder,
    }).passed,
    true
  );
  const swappedReport = compareParity({
    scenario,
    jsSnapshot: jsSnap,
    nativeSnapshot: nativeSwapped,
    gate: true,
    reportAll: true,
  });
  assert.equal(swappedReport.passed, false);
  assert.equal(
    swappedReport.results.find(r => r.metric === 'order').status,
    'FAIL'
  );

  const multiSurfaceSnap = {
    viewport: { x: 0, y: 0, width: 1280, height: 800 },
    scale_factor: 1.0,
    elements: {
      'pane.0/item.a': {
        id: 'pane.0/item.a',
        local_id: 'item.a',
        surface: ['pane.0'],
        bounds: { x: 10, y: 100, width: 80, height: 20 },
      },
      'pane.1/item.b': {
        id: 'pane.1/item.b',
        local_id: 'item.b',
        surface: ['pane.1'],
        bounds: { x: 650, y: 100, width: 80, height: 20 },
      },
    },
  };
  const multiReport = compareParity({
    scenario,
    jsSnapshot: jsSnap,
    nativeSnapshot: multiSurfaceSnap,
    gate: true,
    reportAll: true,
  });
  assert.equal(multiReport.passed, false);
  assert.equal(multiReport.results[0].native_fault.code, 'AmbiguousTarget');
});

void test('vertical text_axis computes height tolerance from height value, not first_line.width', () => {
  const scenario = makeScenario({
    id: 'vertical-text',
    checks: [
      {
        id: 'v',
        target: 'v.col',
        text_axis: 'vertical',
        metrics: ['height', 'width'],
      },
    ],
  });
  const jsSnap = {
    viewport: { x: 0, y: 0, width: 1280, height: 800 },
    scale_factor: 1.0,
    elements: {
      'v.col': {
        id: 'v.col',
        local_id: 'v.col',
        surface: [],
        bounds: { x: 0, y: 0, width: 24, height: 300 },
        text_metrics: {
          first_baseline: null,
          first_line: { x: 0, y: 0, width: 20, height: 300 },
          line_count: 1,
        },
      },
    },
  };
  const nativeSnap = structuredClone(jsSnap);
  // 3% of 300 = 9.0 px (> 2.0 px); delta 7.5 px passes height, while width stays locked <= 1.0 px.
  nativeSnap.elements['v.col'].bounds.height = 307.5;
  assert.equal(
    compareParity({ scenario, jsSnapshot: jsSnap, nativeSnapshot: nativeSnap })
      .passed,
    true
  );

  nativeSnap.elements['v.col'].bounds.width = 25.5;
  const failWidth = compareParity({
    scenario,
    jsSnapshot: jsSnap,
    nativeSnapshot: nativeSnap,
    reportAll: true,
  });
  assert.equal(failWidth.passed, false);
  assert.equal(
    failWidth.results.find(r => r.metric === 'width').status,
    'FAIL'
  );
});

void test('oracle provenance: NonJsOracle rejected by --gate unless --allow-native-fixture, and hash mismatch throws', async () => {
  const scenario = makeScenario();
  const snapshot = makeBaseSnapshot();
  const dir = mkdtempSync(join(tmpdir(), 'riir-oracle-prov-'));
  try {
    const scenarioHash = computeScenarioHash(scenario);
    const envHash = computeEnvHash({
      viewport: scenario.viewport,
      scale_factor: 1.0,
      theme: 'light',
    });

    assert.throws(
      () =>
        writeOracleCache({
          cacheDir: dir,
          v0275Sha: 'v0.27.5',
          scenarioHash,
          envHash,
          snapshot,
          oracleKind: 'native-fixture',
        }),
      /must not use v0275Sha/
    );

    const fixturePath = join(dir, 'fixture.oracle.json');
    writeOracleCache({
      cacheDir: dir,
      v0275Sha: 'native-fixture',
      scenarioHash,
      envHash,
      snapshot,
      targetPath: fixturePath,
      oracleKind: 'native-fixture',
    });

    // Hash mismatch throws on loadOracleFile.
    assert.throws(
      () =>
        loadOracleFile(fixturePath, {
          expectedScenarioHash: 'deadbeef',
          expectedEnvHash: envHash,
        }),
      /scenario_hash mismatch/
    );
    assert.throws(
      () =>
        loadOracleFile(fixturePath, {
          expectedScenarioHash: scenarioHash,
          expectedEnvHash: 'deadbeef',
        }),
      /env_hash mismatch/
    );

    // compareParity rejects native-fixture by default and accepts with allowNativeFixture.
    const rejected = compareParity({
      scenario,
      jsSnapshot: snapshot,
      nativeSnapshot: snapshot,
      oracleKind: 'native-fixture',
      allowNativeFixture: false,
      gate: true,
      reportAll: true,
    });
    assert.equal(rejected.passed, false);
    assert.equal(rejected.snapshot_faults[0].code, 'NonJsOracle');

    const allowed = compareParity({
      scenario,
      jsSnapshot: snapshot,
      nativeSnapshot: snapshot,
      oracleKind: 'native-fixture',
      allowNativeFixture: true,
      gate: true,
      reportAll: true,
    });
    assert.equal(allowed.passed, true);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

void test('oracle cache key determinism across (v0275_sha, scenario_hash, env_hash)', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'riir-oracle-cache-'));
  try {
    const scenarioA = makeScenario();
    const scenarioB = makeScenario({ theme: 'dark' });
    const hashA = computeScenarioHash(scenarioA);
    const hashB = computeScenarioHash(scenarioB);
    assert.notEqual(hashA, hashB);

    const envA = computeEnvHash({
      viewport: scenarioA.viewport,
      scale_factor: 1.0,
      theme: 'light',
      os: 'linux',
    });
    const envB = computeEnvHash({
      viewport: scenarioA.viewport,
      scale_factor: 2.0,
      theme: 'light',
      os: 'linux',
    });
    assert.notEqual(envA, envB);

    const key1 = computeOracleCacheKey({
      v0275Sha: 'sha-a',
      scenarioHash: hashA,
      envHash: envA,
    });
    const key2 = computeOracleCacheKey({
      v0275Sha: 'sha-a',
      scenarioHash: hashA,
      envHash: envA,
    });
    const keyDiffSha = computeOracleCacheKey({
      v0275Sha: 'sha-b',
      scenarioHash: hashA,
      envHash: envA,
    });
    const keyDiffScenario = computeOracleCacheKey({
      v0275Sha: 'sha-a',
      scenarioHash: hashB,
      envHash: envA,
    });
    const keyDiffEnv = computeOracleCacheKey({
      v0275Sha: 'sha-a',
      scenarioHash: hashA,
      envHash: envB,
    });

    assert.equal(key1, key2);
    assert.notEqual(key1, keyDiffSha);
    assert.notEqual(key1, keyDiffScenario);
    assert.notEqual(key1, keyDiffEnv);

    const snapshot = makeBaseSnapshot();
    writeOracleCache({
      cacheDir: dir,
      v0275Sha: 'sha-a',
      scenarioHash: hashA,
      envHash: envA,
      snapshot,
    });

    const hit = readOracleCache({
      cacheDir: dir,
      v0275Sha: 'sha-a',
      scenarioHash: hashA,
      envHash: envA,
    });
    assert.equal(hit.hit, true);
    assert.equal(hit.oracleKind, 'js-0.27.5');
    assert.deepEqual(hit.snapshot, snapshot);

    assert.equal(
      readOracleCache({
        cacheDir: dir,
        v0275Sha: 'sha-b',
        scenarioHash: hashA,
        envHash: envA,
      }).hit,
      false
    );
    assert.equal(
      readOracleCache({
        cacheDir: dir,
        v0275Sha: 'sha-a',
        scenarioHash: hashB,
        envHash: envA,
      }).hit,
      false
    );
    assert.equal(
      readOracleCache({
        cacheDir: dir,
        v0275Sha: 'sha-a',
        scenarioHash: hashA,
        envHash: envB,
      }).hit,
      false
    );

    writeFileSync(
      hit.filePath,
      JSON.stringify({
        schema_version: 1,
        oracle_kind: 'js-0.27.5',
        cache_key: 'wrong',
        scenario_hash: hashA,
        env_hash: envA,
        snapshot,
      })
    );
    assert.equal(
      readOracleCache({
        cacheDir: dir,
        v0275Sha: 'sha-a',
        scenarioHash: hashA,
        envHash: envA,
      }).hit,
      false
    );

    let driverCalls = 0;
    const fakeDriver = {
      async run() {
        driverCalls += 1;
        return snapshot;
      },
    };
    const first = await resolveJsSnapshot({
      scenario: scenarioB,
      cacheDir: dir,
      v0275Sha: 'sha-a',
      envInfo: { os: 'linux' },
      driver: fakeDriver,
    });
    assert.equal(first.source, 'live-driver');
    assert.equal(first.oracleKind, 'js-0.27.5');
    assert.equal(driverCalls, 1);

    const second = await resolveJsSnapshot({
      scenario: scenarioB,
      cacheDir: dir,
      v0275Sha: 'sha-a',
      envInfo: { os: 'linux' },
      driver: fakeDriver,
    });
    assert.equal(second.source, 'oracle-cache');
    assert.equal(driverCalls, 1);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

void test('js-driver normalizes keys/modifiers, freezes clock, flips scroll sign, drags, fails closed on ime_preedit, and strips fake DOM values', async () => {
  assert.equal(normalizePlaywrightKey('enter'), 'Enter');
  assert.equal(normalizePlaywrightKey('esc'), 'Escape');
  assert.equal(normalizePlaywrightKey('up'), 'ArrowUp');
  assert.equal(normalizePlaywrightKey('space'), ' ');
  assert.deepEqual(
    resolvePlaywrightModifiers({ cmd: true, shift: true }, 'darwin'),
    ['Shift', 'Meta']
  );
  assert.deepEqual(
    resolvePlaywrightModifiers({ cmd: true, shift: true }, 'linux'),
    ['Control', 'Shift']
  );

  const events = [];
  const fakePage = {
    clock: {
      async install(opts) {
        events.push(['clock.install', opts.time]);
      },
      async pauseAt(t) {
        events.push(['clock.pauseAt', t]);
      },
      async runFor(ms) {
        events.push(['clock.runFor', ms]);
      },
    },
    async setViewportSize() {},
    locator(selector) {
      return {
        first() {
          return {
            async click(opts) {
              events.push(['click', selector, opts]);
            },
            async hover() {
              events.push(['hover', selector]);
            },
            async boundingBox() {
              return selector.includes('from')
                ? { x: 10, y: 20, width: 20, height: 20 }
                : { x: 110, y: 20, width: 20, height: 20 };
            },
          };
        },
      };
    },
    mouse: {
      async wheel(dx, dy) {
        events.push(['wheel', dx, dy]);
      },
      async move(x, y) {
        events.push(['move', x, y]);
      },
      async down(opts) {
        events.push(['down', opts]);
      },
      async up(opts) {
        events.push(['up', opts]);
      },
    },
    keyboard: {
      async press(combo) {
        events.push(['press', combo]);
      },
      async insertText(text) {
        events.push(['type', text]);
      },
      async down(k) {
        events.push(['keydown', k]);
      },
      async up(k) {
        events.push(['keyup', k]);
      },
    },
    async evaluate() {
      return makeBaseSnapshot();
    },
  };

  const scenario = makeScenario({
    steps: [
      { op: 'scroll', id: 'page.surface', dx: 0, dy: -240 },
      { op: 'click_id', id: 'btn', modifiers: { cmd: true } },
      { op: 'key', key: 'enter', cmd: true, shift: true },
      { op: 'drag_id', from_id: 'from', to_id: 'to', steps: 2 },
      { op: 'advance_ms', ms: 50 },
    ],
  });
  const driver = createVirtualClockDriver(fakePage, {
    epochMs: 1_700_000_000_000,
    platform: 'linux',
  });
  await driver.run(scenario, {});

  assert.deepEqual(events.slice(0, 2), [
    ['clock.install', 1_700_000_000_000],
    ['clock.pauseAt', 1_700_000_000_000],
  ]);
  assert.ok(events.some(e => e[0] === 'wheel' && e[1] === 0 && e[2] === 240));
  assert.ok(
    events.some(e => e[0] === 'click' && e[2].modifiers?.[0] === 'Control')
  );
  assert.ok(
    events.some(e => e[0] === 'press' && e[1] === 'Control+Shift+Enter')
  );
  assert.ok(events.some(e => e[0] === 'move' && e[1] === 70 && e[2] === 30));
  assert.ok(events.some(e => e[0] === 'move' && e[1] === 120 && e[2] === 30));
  assert.ok(events.some(e => e[0] === 'clock.runFor' && e[1] === 50));

  // ime_preedit must fail closed.
  const imeScenario = makeScenario({
    steps: [{ op: 'ime_preedit', text: 'ni' }],
  });
  await assert.rejects(
    () => driver.run(imeScenario, {}),
    /ime_preedit is not supported/
  );

  // collectJsTargetSpecs includes targets and js_item_selector.
  const specs = collectJsTargetSpecs(
    makeScenario({
      checks: [
        {
          id: 'c1',
          targets: ['a', 'b'],
          js_targets: { a: '#a', b: '#b' },
          metrics: ['order'],
        },
        {
          id: 'c2',
          prefix: 'opt.',
          js_item_selector: '.opt',
          metrics: ['count'],
        },
      ],
    })
  );
  assert.equal(specs.length, 3);
  assert.ok(
    specs.some(s => s.isList && s.prefix === 'opt.' && s.selector === '.opt')
  );

  // DOM evaluator: first_baseline is null, transparent bg & 0px border are null.
  const prevDoc = globalThis.document;
  const prevGcs = globalThis.getComputedStyle;
  try {
    const fakeNode = {
      tagName: 'DIV',
      tabIndex: -1,
      innerText: 'hi',
      scrollWidth: 20,
      clientWidth: 20,
      getAttribute: () => null,
      getBoundingClientRect: () => ({ x: 10, y: 20, width: 100, height: 30 }),
      contains: () => false,
    };
    globalThis.document = {
      activeElement: null,
      querySelectorAll: () => [fakeNode],
      createRange: () => ({
        selectNodeContents() {},
        getClientRects: () => [
          { left: 10, top: 20, right: 30, width: 20, height: 16 },
        ],
      }),
    };
    globalThis.getComputedStyle = () => ({
      opacity: '1',
      cursor: 'default',
      textOverflow: 'clip',
      paddingTop: '0px',
      paddingRight: '0px',
      paddingBottom: '0px',
      paddingLeft: '0px',
      borderTopLeftRadius: '0px',
      borderTopRightRadius: '0px',
      borderBottomRightRadius: '0px',
      borderBottomLeftRadius: '0px',
      borderTopWidth: '0px',
      borderRightWidth: '0px',
      borderBottomWidth: '0px',
      borderLeftWidth: '0px',
      borderTopColor: 'rgb(200, 200, 200)',
      backgroundColor: 'rgba(0, 0, 0, 0)',
      color: 'rgb(10, 20, 30)',
      fontSize: '14px',
      fontWeight: '400',
      lineHeight: '20px',
      boxShadow: 'none',
    });
    const evaluator = buildDomSnapshotEvaluator();
    const domSnap = evaluator({
      viewport: { width: 1280, height: 800 },
      scaleFactor: 1.0,
      targetSpecs: [{ id: 'box', selector: '.box', isList: false }],
    });
    assert.equal(domSnap.elements.box.text_metrics.first_baseline, null);
    assert.equal(domSnap.elements.box.paint.bg_rgba, null);
    assert.equal(domSnap.elements.box.paint.border_rgba, null);
    assert.deepEqual(domSnap.elements.box.paint.fg_rgba, [10, 20, 30, 255]);
  } finally {
    globalThis.document = prevDoc;
    globalThis.getComputedStyle = prevGcs;
  }
});

void test('schema rejects pixel coordinates and wall-clock sleeps and translates to ShotBatch', () => {
  assert.throws(
    () => makeScenario({ steps: [{ op: 'click_xy', x: 100, y: 200 }] }),
    /forbidden/
  );
  assert.throws(
    () =>
      makeScenario({ steps: [{ op: 'click_id', id: 'btn', offset: [4, 0] }] }),
    /forbidden/
  );
  assert.throws(
    () => makeScenario({ steps: [{ op: 'wait_ms', ms: 500 }] }),
    /forbidden/
  );

  const scenario = makeScenario();
  const batch = toNativeShotBatch(scenario);
  assert.equal(batch.config.width, 1280);
  assert.equal(batch.config.host.theme, 'light');
  assert.equal(batch.steps.at(-1).op, 'shot');
  assert.equal(
    batch.steps.at(-1).snapshot_out,
    'db-481-multiselect.snapshot.json'
  );
});

void test('checked-in db-481-multiselect scenario and oracle run end-to-end with unique default outDir', async () => {
  const scenarioPath = join(HERE, 'scenarios/db-481-multiselect.json');
  const oraclePath = join(HERE, 'scenarios/db-481-multiselect.oracle.json');
  const scenario = loadScenario(scenarioPath);
  assert.equal(scenario.id, 'db-481-multiselect');

  const scenarioHash = computeScenarioHash(scenario);
  const envHash = computeEnvHash({
    viewport: scenario.viewport,
    scale_factor: scenario.scale_factor,
    theme: scenario.theme,
  });
  const { snapshot, oracleKind } = loadOracleFile(oraclePath, {
    expectedScenarioHash: scenarioHash,
    expectedEnvHash: envHash,
  });
  assert.equal(oracleKind, 'native-fixture');

  const dir = mkdtempSync(join(tmpdir(), 'riir-e2e-'));
  let autoOutDir1 = null;
  let autoOutDir2 = null;
  try {
    const nativeSnapPath = join(dir, 'native.snapshot.json');
    writeFileSync(nativeSnapPath, JSON.stringify(snapshot, null, 2));

    // Without --allow-native-fixture, --gate must reject native-fixture.
    const rejected = await runParityOrchestration({
      scenario: scenarioPath,
      nativeSnapshot: nativeSnapPath,
      oracle: oraclePath,
      deviations: join(HERE, 'intentional-deviations.json'),
      gate: true,
      reportAll: true,
    });
    autoOutDir1 = rejected.outDir;
    assert.equal(rejected.report.passed, false);
    assert.equal(rejected.report.snapshot_faults[0].code, 'NonJsOracle');

    // With --allow-native-fixture, regression smoke test passes and uses a fresh unique outDir.
    const passed = await runParityOrchestration({
      scenario: scenarioPath,
      nativeSnapshot: nativeSnapPath,
      oracle: oraclePath,
      deviations: join(HERE, 'intentional-deviations.json'),
      gate: true,
      reportAll: true,
      allowNativeFixture: true,
    });
    autoOutDir2 = passed.outDir;
    assert.notEqual(autoOutDir1, autoOutDir2);
    assert.equal(
      passed.report.passed,
      true,
      formatParitySummary(passed.report)
    );
    assert.equal(passed.report.oracle_source, 'oracle-file');
    assert.equal(passed.report.oracle_kind, 'native-fixture');
  } finally {
    rmSync(dir, { recursive: true, force: true });
    if (autoOutDir1) rmSync(autoOutDir1, { recursive: true, force: true });
    if (autoOutDir2) rmSync(autoOutDir2, { recursive: true, force: true });
  }
});

void test('jsUrl --record-oracle round-trips cleanly into offline --oracle replay without env_hash drift', async () => {
  const scenarioPath = join(HERE, 'scenarios/db-481-multiselect.json');
  const oraclePath = join(HERE, 'scenarios/db-481-multiselect.oracle.json');
  const scenario = loadScenario(scenarioPath);
  const { snapshot } = loadOracleFile(oraclePath);

  const dir = mkdtempSync(join(tmpdir(), 'riir-roundtrip-'));
  try {
    const nativeSnapPath = join(dir, 'native.snapshot.json');
    const recordedPath = join(dir, 'recorded.oracle.json');
    writeFileSync(nativeSnapPath, JSON.stringify(snapshot, null, 2));

    const fakeDriver = {
      async run() {
        return snapshot;
      },
    };
    const recorded = await runParityOrchestration({
      scenario: scenarioPath,
      nativeSnapshot: nativeSnapPath,
      jsUrl: 'http://127.0.0.1:8080/',
      driver: fakeDriver,
      recordOracle: recordedPath,
      outDir: join(dir, 'record-out'),
      deviations: join(HERE, 'intentional-deviations.json'),
      gate: true,
      reportAll: true,
    });
    assert.equal(
      recorded.report.passed,
      true,
      formatParitySummary(recorded.report)
    );
    assert.equal(recorded.report.oracle_kind, 'js-0.27.5');

    const replayed = await runParityOrchestration({
      scenario: scenarioPath,
      nativeSnapshot: nativeSnapPath,
      oracle: recordedPath,
      outDir: join(dir, 'replay-out'),
      deviations: join(HERE, 'intentional-deviations.json'),
      gate: true,
      reportAll: true,
    });
    assert.equal(
      replayed.report.passed,
      true,
      formatParitySummary(replayed.report)
    );
    assert.equal(replayed.report.oracle_source, 'oracle-file');
    assert.equal(replayed.report.oracle_kind, 'js-0.27.5');
    assert.equal(replayed.report.scenario_id, scenario.id);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

function menuItem(id, y, text, state, surface = []) {
  return {
    id: surface.length > 0 ? `${surface.join('/')}/${id}` : id,
    local_id: id,
    surface,
    bounds: { x: 100, y, width: 160, height: 28 },
    text,
    state,
  };
}

function menuSnapshot(items) {
  return {
    viewport: { x: 0, y: 0, width: 1280, height: 800 },
    scale_factor: 1.0,
    elements: Object.fromEntries(items.map(item => [item.id, item])),
    hit_probes: [],
  };
}

void test('menu subtree metrics pair items by text across semantic and indexed keys', () => {
  const prefix = 'overlay.database_popover.column_menu.';
  const scenario = makeScenario({
    checks: [
      {
        id: 'column-menu',
        prefix,
        direct: true,
        metrics: [
          'menu.items',
          'menu.text',
          'menu.selected',
          'menu.disabled',
          'menu.submenu',
        ],
      },
    ],
  });
  const native = menuSnapshot([
    menuItem(`${prefix}type`, 40, 'Type', {
      disabled: false,
      selected: false,
      submenu: 'overlay.database_popover.column_menu.type_menu',
    }),
    menuItem(`${prefix}hide`, 68, 'Hide In View', {
      disabled: false,
      selected: false,
      submenu: false,
    }),
    // Deeper than the direct items: a row of the open submenu.
    menuItem(`${prefix}type_menu.number`, 40, 'Number', { disabled: false }),
  ]);
  const js = menuSnapshot([
    menuItem(`${prefix}0`, 40, ' Type ', {
      disabled: false,
      selected: false,
      submenu: true,
    }),
    menuItem(`${prefix}1`, 68, 'Hide  In View', {
      disabled: false,
      selected: false,
      submenu: false,
    }),
  ]);
  const report = compareParity({
    scenario,
    jsSnapshot: js,
    nativeSnapshot: native,
    reportAll: true,
  });
  assert.equal(report.passed, true, formatParitySummary(report));
  assert.deepEqual(
    report.results.find(r => r.metric === 'menu.submenu').native_value,
    [
      ['Type', true],
      ['Hide In View', false],
    ]
  );

  // A reordered native menu, a missing state, and a missing text: FAIL, then UNMEASURED.
  const cases = [
    [
      'order',
      menuSnapshot([
        {
          ...native.elements[`${prefix}type`],
          bounds: { x: 100, y: 96, width: 160, height: 28 },
        },
        native.elements[`${prefix}hide`],
      ]),
      { 'menu.items': 'PASS', 'menu.text': 'FAIL', 'menu.submenu': 'FAIL' },
    ],
    [
      'state',
      menuSnapshot([
        { ...native.elements[`${prefix}type`], state: { disabled: false } },
        native.elements[`${prefix}hide`],
      ]),
      {
        'menu.text': 'PASS',
        'menu.selected': 'UNMEASURED',
        'menu.submenu': 'UNMEASURED',
      },
    ],
    [
      'text',
      menuSnapshot([
        { ...native.elements[`${prefix}type`], text: null },
        native.elements[`${prefix}hide`],
      ]),
      { 'menu.items': 'UNMEASURED', 'menu.text': 'UNMEASURED' },
    ],
  ];
  for (const [name, nativeSnapshot, expected] of cases) {
    const r = compareParity({
      scenario,
      jsSnapshot: js,
      nativeSnapshot,
      reportAll: true,
    });
    for (const [metric, status] of Object.entries(expected)) {
      assert.equal(
        r.results.find(row => row.metric === metric).status,
        status,
        `${name} ${metric}`
      );
    }
  }

  assert.throws(
    () =>
      makeScenario({
        checks: [{ id: 'bad', targets: ['a'], metrics: ['menu.items'] }],
      }),
    /prefix/
  );
});

void test('state metrics, text_metrics.overflowed, and native text overflow gate', () => {
  const target = 'chrome.edgeless_element_toolbar.font_family';
  const scenario = makeScenario({
    checks: [
      {
        id: 'font-family',
        target,
        metrics: ['state.expanded', 'text_metrics.overflowed'],
      },
    ],
  });
  const element = (overflowed, ellipsis, state) => ({
    id: target,
    local_id: target,
    surface: [],
    bounds: { x: 0, y: 0, width: 40, height: 24 },
    text: 'Inter',
    state,
    text_metrics: {
      first_baseline: 16,
      first_line: { x: 4, y: 6, width: 32, height: 12 },
      line_count: 1,
      overflowed,
      ellipsis_allowed: ellipsis,
    },
  });
  const snap = el => menuSnapshot([el]);
  // (case, js element, native element, passed, native overflows, statuses)
  const cases = [
    [
      'fits',
      element(false, false, { expanded: false }),
      element(false, false, { expanded: false }),
      true,
      0,
      ['PASS', 'PASS'],
    ],
    [
      'native cut',
      element(false, false, { expanded: false }),
      element(true, false, { expanded: false }),
      false,
      1,
      ['PASS', 'FAIL'],
    ],
    [
      'both cut',
      element(true, false, { expanded: false }),
      element(true, false, { expanded: false }),
      false,
      1,
      ['PASS', 'PASS'],
    ],
    [
      'ellipsis intended',
      element(false, false, { expanded: false }),
      element(true, true, { expanded: false }),
      false,
      0,
      ['PASS', 'FAIL'],
    ],
    [
      'state missing',
      element(false, false, { expanded: true }),
      element(false, false, {}),
      false,
      0,
      ['UNMEASURED', 'PASS'],
    ],
  ];
  for (const [name, js, native, passed, overflows, statuses] of cases) {
    const report = compareParity({
      scenario,
      jsSnapshot: snap(js),
      nativeSnapshot: snap(native),
      reportAll: true,
    });
    assert.equal(report.passed, passed, name);
    assert.equal(report.summary.text_overflows, overflows, name);
    assert.deepEqual(
      report.results.map(r => r.status),
      statuses,
      name
    );
    if (overflows > 0) {
      assert.match(
        formatParitySummary(report),
        /\[TEXT_OVERFLOW\] chrome\.edgeless/
      );
    }
  }
  assert.throws(
    () =>
      makeScenario({
        checks: [{ id: 'bad', target, metrics: ['state.Expanded'] }],
      }),
    /unsupported metric/
  );
});

void test('js_bindings fill JS 0.27.5 selectors from the live page and refuse unknown or ambiguous ones', async () => {
  assert.throws(
    () =>
      makeScenario({
        checks: [
          {
            id: 'cell',
            target: 'page.block.db.cell.r.c',
            js_selector: "dv-table-view-cell-container[data-row-id='{{row}}']",
            metrics: ['exists'],
          },
        ],
      }),
    /undeclared js_bindings entry "row"/
  );
  assert.throws(
    () => makeScenario({ js_bindings: { row: { row_id: 'x' } } }),
    /not a supported binding/
  );
  assert.equal(
    fillJsSelector("[data-row-id='{{row}}'][data-column-id='{{col}}']", {
      row: 'r1',
      col: 'c1',
    }),
    "[data-row-id='r1'][data-column-id='c1']"
  );

  const node = (text, dataset, child) => ({
    innerText: text,
    dataset,
    querySelector: () => child,
  });
  const dom = {
    'dv-table-view-cell-container[data-row-id]': [
      node('Native Database Views', { rowId: 'row-a' }),
      node('Native Database Views', { rowId: 'row-a' }),
      node('Offline Sync Engine', { rowId: 'row-b' }),
    ],
    '[data-column-id]:not(dv-table-view-cell-container)': [
      node('Tags', { columnId: 'col-x' }),
      node('Tags', { columnId: 'col-y' }),
    ],
    'affine-multi-tag-select [data-wc-dnd-draggable-id]': [
      node('', { wcDndDraggableId: 'opt-1' }, { innerText: 'Mobile' }),
      node('', { wcDndDraggableId: 'opt-2' }, { innerText: 'Core' }),
    ],
  };
  const prevDoc = globalThis.document;
  globalThis.document = { querySelectorAll: selector => dom[selector] ?? [] };
  try {
    const lookup = buildJsBindingLookup();
    const page = { evaluate: async (fn, arg) => fn(arg) };
    const bindings = createJsBindings(
      page,
      {
        row: { row_title: 'Native Database Views' },
        col: { column_name: 'Tags' },
        tag: { tag_option: 'Core' },
        missing: { row_title: 'Nope' },
      },
      { col: 'col-forced' }
    );
    assert.deepEqual(
      lookup({ kind: 'row_title', value: 'Offline Sync Engine' }),
      ['row-b']
    );
    assert.equal(
      await bindings.fill(
        "[data-row-id='{{row}}'][data-column-id='{{col}}'] [x='{{tag}}']"
      ),
      "[data-row-id='row-a'][data-column-id='col-forced'] [x='opt-2']"
    );
    await assert.rejects(
      () => bindings.fill("[data-row-id='{{missing}}']"),
      /matched 0 elements/
    );
    assert.match(
      (await bindings.tryFill("[data-row-id='{{missing}}']")).unresolved,
      /matched 0 elements/
    );
    assert.deepEqual(await bindings.tryFill("[x='{{tag}}']"), {
      selector: "[x='opt-2']",
    });
    const broken = createJsBindings(
      {
        evaluate: async () => {
          throw new TypeError('page closed');
        },
      },
      { row: { row_title: 'Native Database Views' } }
    );
    await assert.rejects(() => broken.tryFill('{{row}}'), /page closed/);
    const ambiguous = createJsBindings(page, { col: { column_name: 'Tags' } });
    await assert.rejects(() => ambiguous.fill('{{col}}'), /matched 2 elements/);
  } finally {
    globalThis.document = prevDoc;
  }

  const shipped = loadScenario(join(HERE, 'scenarios/db-481-multiselect.json'));
  assert.equal(shipped.js_bindings.row.row_title, 'Native Database Views');
  const selectors = [
    ...shipped.steps.map(step => step.js_selector),
    ...shipped.checks.flatMap(check => [
      check.js_selector,
      check.js_anchor_selector,
      check.js_item_selector,
      ...Object.values(check.js_targets ?? {}),
    ]),
  ].filter(Boolean);
  for (const selector of selectors) {
    assert.doesNotMatch(
      selector,
      /showcase-|col-tags|data-col-id|database-select-popover/,
      selector
    );
  }
});

void test('evaluator reads field values, Lit and React menu rows, and keys list items under their prefix', () => {
  const prevDoc = globalThis.document;
  const prevGcs = globalThis.getComputedStyle;
  const node = ({
    tag = 'DIV',
    attrs = {},
    classes = [],
    text = '',
    value,
    dataset = {},
    selected = false,
    clip,
  }) => ({
    tagName: tag,
    tabIndex: 0,
    innerText: text,
    value,
    dataset,
    childNodes: text ? [{ nodeType: 3, textContent: text }] : [],
    scrollWidth: clip ? 120 : 40,
    clientWidth: 40,
    style: { overflowX: clip ?? 'visible' },
    classList: { contains: name => classes.includes(name) },
    getAttribute: name => attrs[name] ?? null,
    querySelector: () => (selected ? {} : null),
    getBoundingClientRect: () => ({ x: 0, y: 0, width: 40, height: 20 }),
    contains: () => false,
  });
  const dom = {
    input: [node({ tag: 'INPUT', value: '' })],
    typed: [node({ tag: 'INPUT', value: '5a' })],
    lit: [
      node({ tag: 'AFFINE-MENU-BUTTON', text: 'Hide', selected: true }),
      node({ tag: 'AFFINE-MENU-SUB-MENU', text: 'Type' }),
    ],
    react: [
      node({
        attrs: { role: 'menuitem', 'aria-haspopup': 'false' },
        text: 'Copy',
      }),
      node({
        attrs: { role: 'menuitemcheckbox', 'aria-haspopup': 'menu' },
        classes: ['checked', 'disabled'],
        text: 'Wrap',
      }),
    ],
    mixed: [
      node({ text: 'a', dataset: { testid: 'menu.item.a' } }),
      node({ text: 'b', dataset: { testid: 'option-more' } }),
    ],
    scroller: [node({ text: 'long text', clip: 'auto' })],
    cut: [node({ text: 'long text', clip: 'hidden' })],
  };
  globalThis.document = {
    activeElement: null,
    querySelectorAll: selector => dom[selector] ?? [],
    createRange: () => ({
      selectNodeContents() {},
      getClientRects: () => [
        { left: 0, top: 0, right: 30, width: 30, height: 16 },
      ],
    }),
  };
  globalThis.getComputedStyle = el => ({
    opacity: '1',
    cursor: 'default',
    textOverflow: 'clip',
    overflowX: el.style?.overflowX ?? 'visible',
    fontWeight: '400',
  });
  try {
    const snap = buildDomSnapshotEvaluator()({
      viewport: { width: 400, height: 300 },
      scaleFactor: 1,
      targetSpecs: [
        { id: 'empty', selector: 'input', isList: false },
        { id: 'typing', selector: 'typed', isList: false },
        { prefix: 'lit.', selector: 'lit', isList: true },
        { prefix: 'react.', selector: 'react', isList: true },
        { prefix: 'menu.item.', selector: 'mixed', isList: true },
        { id: 'scroller', selector: 'scroller', isList: false },
        { id: 'cut', selector: 'cut', isList: false },
      ],
    });
    const el = id => snap.elements[id];
    // (element, text, state)
    const cases = [
      ['empty', '', {}],
      ['typing', '5a', {}],
      ['lit.0', 'Hide', { submenu: false, disabled: false, selected: true }],
      ['lit.1', 'Type', { submenu: true, disabled: false, selected: false }],
      ['react.0', 'Copy', { submenu: false, disabled: false, selected: false }],
      [
        'react.1',
        'Wrap',
        { submenu: true, disabled: true, selected: false, checked: true },
      ],
    ];
    for (const [id, text, state] of cases) {
      assert.equal(el(id).text, text, id);
      assert.deepEqual(el(id).state, state, id);
    }
    assert.deepEqual(
      Object.keys(snap.elements).filter(key => key.startsWith('menu.')),
      ['menu.item.a', 'menu.item.1']
    );
    assert.equal(el('menu.item.1').source_id, 'option-more');
    assert.equal(el('scroller').text_metrics.overflowed, false);
    assert.equal(el('cut').text_metrics.overflowed, true);
  } finally {
    globalThis.document = prevDoc;
    globalThis.getComputedStyle = prevGcs;
  }
});

void test('unresolved JS targets stay UNMEASURED for every metric, opt-outs included', () => {
  const scenario = makeScenario({
    checks: [
      { id: 'gone', target: 'a', expect_absent: true, metrics: ['exists'] },
      { id: 'list', prefix: 'b.', expect_empty: true, metrics: ['count'] },
      { id: 'menu', prefix: 'c.', direct: true, metrics: ['menu.items'] },
    ],
  });
  const empty = menuSnapshot([]);
  const unresolved = {
    ...empty,
    unresolved_targets: {
      a: 'js binding "row" matched 0 elements',
      'b.': 'js binding "tags" matched 2 elements',
      'c.': 'js binding "menu" is not declared',
    },
  };
  // (JS snapshot, statuses of the three checks)
  const cases = [
    [unresolved, ['UNMEASURED', 'UNMEASURED', 'UNMEASURED']],
    [empty, ['PASS', 'PASS', 'UNMEASURED']],
  ];
  for (const [jsSnapshot, statuses] of cases) {
    const report = compareParity({
      scenario,
      jsSnapshot,
      nativeSnapshot: empty,
      reportAll: true,
    });
    assert.deepEqual(
      report.results.map(r => r.status),
      statuses
    );
  }
  const report = compareParity({
    scenario,
    jsSnapshot: unresolved,
    nativeSnapshot: empty,
    reportAll: true,
  });
  assert.match(report.results[0].js_reason, /matched 0 elements/);
});

void test('menu items skip cards and inputs marked menu_item false and keep repeated siblings at one level', () => {
  const prefix = 'overlay.database_popover.sort.';
  const control = (id, y, text) =>
    menuItem(`${prefix}${id}`, y, text, {
      disabled: false,
      submenu: false,
      selected: false,
    });
  const native = menuSnapshot([
    control('column.a', 40, 'Name'),
    control('column.a_2', 68, 'Name'),
    menuItem(`${prefix}input`, 12, '', { menu_item: false }),
    menuItem(`${prefix}type_menu`, 40, null, { menu_item: false }),
  ]);
  const js = menuSnapshot([control('0', 40, 'Name'), control('1', 68, 'Name')]);
  const scenario = makeScenario({
    checks: [
      {
        id: 'sort',
        prefix,
        metrics: ['menu.items', 'menu.text', 'menu.selected'],
      },
    ],
  });
  const report = compareParity({
    scenario,
    jsSnapshot: js,
    nativeSnapshot: native,
    reportAll: true,
  });
  assert.equal(report.passed, true, formatParitySummary(report));
  assert.deepEqual(report.results[1].native_value, ['Name', 'Name']);
});

void test('compare-parity CLI reads --deviations and writes the report', () => {
  const dir = mkdtempSync(join(tmpdir(), 'riir-cli-'));
  try {
    const scenarioPath = join(dir, 'scenario.json');
    const snapPath = join(dir, 'snap.json');
    const devPath = join(dir, 'deviations.json');
    const outPath = join(dir, 'report.json');
    writeFileSync(
      scenarioPath,
      JSON.stringify({
        id: 'cli-smoke',
        host: 'bs',
        viewport: { width: 400, height: 300 },
        steps: [{ op: 'wait_frames' }],
        checks: [{ id: 'a', target: 'a', metrics: ['text'] }],
      })
    );
    writeFileSync(
      snapPath,
      JSON.stringify(menuSnapshot([menuItem('a', 0, 'A', {})]))
    );
    writeFileSync(devPath, JSON.stringify({ deviations: [] }));
    const stdout = execFileSync(
      process.execPath,
      [
        join(HERE, 'compare-parity.mjs'),
        '--scenario',
        scenarioPath,
        '--js',
        snapPath,
        '--native',
        snapPath,
        '--deviations',
        devPath,
        '--out',
        outPath,
      ],
      { encoding: 'utf8' }
    );
    assert.match(stdout, /cli-smoke \(bs\) -> PASS/);
    assert.equal(JSON.parse(readFileSync(outPath, 'utf8')).passed, true);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

void test('menu metrics read real bs-harness column menus: closed, number format open, and type open', () => {
  const read = name =>
    JSON.parse(
      readFileSync(
        join(HERE, `scenarios/fixtures/db-column-menu.${name}.native.json`),
        'utf8'
      )
    );
  const menu = 'overlay.database_popover.column_menu.';
  const parent = [
    'Type Number',
    'Number Format',
    'Hide In View',
    'Filter',
    'Sort Ascending',
    'Sort Descending',
    'Insert Left Column',
    'Insert Right Column',
    'Move Left',
    'Duplicate',
    'Delete',
  ];
  // (frame, prefix, texts in visual order, [text, selected] rows or null, submenu rows)
  const cases = [
    [
      'closed',
      menu,
      parent,
      null,
      [
        ['Type Number', true],
        ['Number Format', true],
      ],
    ],
    ['formats', menu, parent, null, null],
    [
      'formats',
      `${menu}number_format_menu.`,
      ['# Number', '# With Commas', '% Percent', '$ Currency'],
      [
        ['# Number', false],
        ['# With Commas', false],
        ['% Percent', false],
        ['$ Currency', true],
      ],
      null,
    ],
    ['types', menu, parent, null, null],
  ];
  for (const [name, prefix, texts, selected, submenus] of cases) {
    const snapshot = read(name);
    const metrics = [
      'menu.items',
      'menu.text',
      'menu.disabled',
      'menu.submenu',
    ];
    if (selected) metrics.push('menu.selected');
    const scenario = makeScenario({
      checks: [{ id: 'menu', prefix, direct: true, metrics }],
    });
    // The JS side shows the same rows in the same order.
    const report = compareParity({
      scenario,
      jsSnapshot: snapshot,
      nativeSnapshot: snapshot,
      reportAll: true,
    });
    assert.equal(
      report.passed,
      true,
      `${name}: ${formatParitySummary(report)}`
    );
    const value = metric =>
      report.results.find(r => r.metric === metric).native_value;
    assert.deepEqual(value('menu.text'), texts, name);
    assert.ok(
      value('menu.disabled').every(([, flag]) => flag === false),
      name
    );
    if (selected) assert.deepEqual(value('menu.selected'), selected, name);
    if (submenus) {
      assert.deepEqual(
        value('menu.submenu').filter(([, opens]) => opens),
        submenus,
        name
      );
    }
  }
  // The trigger of the open menu reports it, and the other trigger keeps its target.
  const state = (name, id) => read(name).elements[`${menu}${id}`].state;
  assert.equal(state('formats', 'number_format').expanded, true);
  assert.equal(state('formats', 'type').expanded, false);
  assert.equal(state('types', 'type').expanded, true);
  assert.equal(
    state('closed', 'type').submenu,
    'overlay.database_popover.column_menu.type_menu'
  );
  assert.equal(state('types', 'type_menu.number').selected, true);
});

void test('menu rows without a disabled state stay items, so a missing row fails', () => {
  const menu = 'overlay.database_popover.column_menu.';
  const closed = JSON.parse(
    readFileSync(
      join(HERE, 'scenarios/fixtures/db-column-menu.closed.native.json'),
      'utf8'
    )
  );
  const without = (snapshot, edit) => {
    const copy = structuredClone(snapshot);
    edit(copy.elements);
    return copy;
  };
  const metrics = ['menu.items', 'menu.text', 'menu.disabled'];
  const scenario = makeScenario({
    checks: [{ id: 'menu', prefix: menu, direct: true, metrics }],
  });
  const statuses = (jsSnapshot, nativeSnapshot) =>
    compareParity({
      scenario,
      jsSnapshot,
      nativeSnapshot,
      reportAll: true,
    }).results.map(r => [r.metric, r.status]);
  // (case, JS frame, Native frame, statuses)
  const cases = [
    [
      'JS lost a row, Native lost its disabled state',
      without(closed, els => delete els[`${menu}delete`]),
      without(closed, els => delete els[`${menu}delete`].state.disabled),
      [
        ['menu.items', 'FAIL'],
        ['menu.text', 'FAIL'],
        ['menu.disabled', 'UNMEASURED'],
      ],
    ],
    [
      'a JS row without aria-disabled',
      without(closed, els => delete els[`${menu}hide`].state.disabled),
      closed,
      [
        ['menu.items', 'PASS'],
        ['menu.text', 'PASS'],
        ['menu.disabled', 'UNMEASURED'],
      ],
    ],
  ];
  for (const [name, js, native, expected] of cases) {
    assert.deepEqual(statuses(js, native), expected, name);
  }
});
