#!/usr/bin/env node
import { readFileSync, writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

import {
  COLOR_METRICS,
  DISCRETE_METRICS,
  GEOMETRY_METRICS,
  loadScenario,
  OPACITY_METRICS,
  validateScenario,
} from './parity-schema.mjs';

export const GEOMETRY_TOLERANCE_PX = 1.0;
export const TEXT_AXIS_MIN_TOLERANCE_PX = 2.0;
export const TEXT_AXIS_RATIO_TOLERANCE = 0.03;
export const COLOR_CHANNEL_TOLERANCE = 1;
export const OPACITY_TOLERANCE = 1 / 255 + 1e-6;

function isPlainObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function deepEqual(a, b) {
  if (Object.is(a, b)) return true;
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((item, i) => deepEqual(item, b[i]));
  }
  if (isPlainObject(a) && isPlainObject(b)) {
    const keysA = Object.keys(a).sort();
    const keysB = Object.keys(b).sort();
    return (
      keysA.length === keysB.length &&
      keysA.every((key, i) => key === keysB[i] && deepEqual(a[key], b[key]))
    );
  }
  return false;
}

function hasWildcard(text) {
  return /[*?[\]]/.test(text);
}

export function validateDeviations(raw) {
  if (!isPlainObject(raw)) {
    throw new Error('intentional-deviations must be a JSON object');
  }
  if ((raw.schema_version ?? 1) !== 1) {
    throw new Error(
      `unsupported deviations schema_version ${raw.schema_version}`
    );
  }
  if (!Array.isArray(raw.deviations)) {
    throw new Error('intentional-deviations.deviations must be an array');
  }

  const seen = new Set();
  return raw.deviations.map((entry, index) => {
    const prefix = `deviations[${index}]`;
    if (!isPlainObject(entry)) {
      throw new Error(`${prefix} must be an object`);
    }
    for (const key of ['scenario_scope', 'selector', 'field', 'decision_ref']) {
      if (typeof entry[key] !== 'string' || entry[key].trim().length === 0) {
        throw new Error(`${prefix}.${key} must be a non-empty string`);
      }
    }
    for (const key of ['scenario_scope', 'selector', 'field']) {
      if (hasWildcard(entry[key])) {
        throw new Error(
          `${prefix}.${key} "${entry[key]}" must not use wildcards; register each deviation explicitly`
        );
      }
    }
    if (
      !Object.hasOwn(entry, 'js_expected') ||
      entry.js_expected === undefined
    ) {
      throw new Error(`${prefix}.js_expected is required`);
    }
    if (
      !Object.hasOwn(entry, 'native_expected') ||
      entry.native_expected === undefined
    ) {
      throw new Error(`${prefix}.native_expected is required`);
    }
    const dedupKey = `${entry.scenario_scope}\0${entry.selector}\0${entry.field}`;
    if (seen.has(dedupKey)) {
      throw new Error(
        `duplicate deviation entry for ${entry.scenario_scope} / ${entry.selector} / ${entry.field}`
      );
    }
    seen.add(dedupKey);
    return {
      scenario_scope: entry.scenario_scope,
      selector: entry.selector,
      field: entry.field,
      js_expected: entry.js_expected,
      native_expected: entry.native_expected,
      decision_ref: entry.decision_ref,
    };
  });
}

export function loadDeviations(path) {
  return validateDeviations(JSON.parse(readFileSync(path, 'utf8')));
}

function normalizeSnapshotElements(snapshot) {
  if (!isPlainObject(snapshot)) {
    throw new Error('snapshot must be a JSON object');
  }
  const map = new Map();
  const repeated = new Map();

  if (isPlainObject(snapshot.repeated_ids)) {
    for (const [key, count] of Object.entries(snapshot.repeated_ids)) {
      if (typeof count === 'number' && count > 1) {
        repeated.set(key, count);
      }
    }
  }

  const rawElements = snapshot.elements;
  if (isPlainObject(rawElements)) {
    for (const [key, el] of Object.entries(rawElements)) {
      if (!isPlainObject(el)) continue;
      map.set(key, {
        ...el,
        id: el.id ?? key,
        local_id:
          el.local_id && el.local_id.length > 0 ? el.local_id : (el.id ?? key),
        surface: Array.isArray(el.surface) ? el.surface : [],
      });
    }
  } else if (Array.isArray(rawElements)) {
    for (const el of rawElements) {
      if (!isPlainObject(el) || typeof el.id !== 'string') continue;
      if (map.has(el.id)) {
        repeated.set(el.id, (repeated.get(el.id) ?? 1) + 1);
      }
      map.set(el.id, {
        ...el,
        local_id: el.local_id && el.local_id.length > 0 ? el.local_id : el.id,
        surface: Array.isArray(el.surface) ? el.surface : [],
      });
    }
  }

  return { map, repeated };
}

export function resolveSnapshotTarget(snapshot, target) {
  const { map, repeated } = normalizeSnapshotElements(snapshot);
  const exact = map.get(target);
  const matches = [];
  if (exact) {
    matches.push(exact);
  }
  for (const el of map.values()) {
    if (
      el.surface.length > 0 &&
      el.local_id === target &&
      (!exact || exact.id !== el.id)
    ) {
      matches.push(el);
    }
  }

  if (matches.length === 0) {
    return { status: 'missing' };
  }
  if (matches.length > 1) {
    const candidates = matches.map(el => el.id).sort();
    return {
      status: 'fault',
      code: 'AmbiguousTarget',
      message: `AmbiguousTarget: ${target} matches multiple surfaces: ${candidates.join(', ')}`,
      candidates,
    };
  }
  const found = matches[0];
  const repeatedCount = repeated.get(found.id);
  if (repeatedCount !== undefined) {
    return {
      status: 'fault',
      code: 'DuplicateSnapshotId',
      message: `DuplicateSnapshotId: ${found.id} was recorded ${repeatedCount} times`,
      key: found.id,
      count: repeatedCount,
    };
  }
  return { status: 'ok', element: found };
}

function effectiveBounds(element) {
  const candidate = element.paint?.bounds ?? element.bounds;
  if (!isPlainObject(candidate)) {
    return null;
  }
  for (const field of ['x', 'y', 'width', 'height']) {
    if (
      typeof candidate[field] !== 'number' ||
      !Number.isFinite(candidate[field])
    ) {
      return null;
    }
  }
  return candidate;
}

function sortVisually(items) {
  return [...items].sort((a, b) => {
    if (Math.abs(a.bounds.y - b.bounds.y) > 1) {
      return a.bounds.y - b.bounds.y;
    }
    if (Math.abs(a.bounds.x - b.bounds.x) > 1) {
      return a.bounds.x - b.bounds.x;
    }
    return a.key < b.key ? -1 : a.key > b.key ? 1 : 0;
  });
}

function readSingleMetric(snapshot, check, metric) {
  if (metric === 'count' || metric === 'order') {
    const { map, repeated } = normalizeSnapshotElements(snapshot);
    const items = [];
    if (check.targets) {
      for (const target of check.targets) {
        const res = resolveSnapshotTarget(snapshot, target);
        if (res.status === 'fault') {
          return res;
        }
        if (res.status === 'ok') {
          items.push({ key: target, element: res.element });
        }
      }
    } else {
      const surfaces = new Set();
      const matched = [];
      for (const el of map.values()) {
        if (
          el.id.startsWith(check.prefix) ||
          el.local_id.startsWith(check.prefix)
        ) {
          if (repeated.has(el.id)) {
            return {
              status: 'fault',
              code: 'DuplicateSnapshotId',
              message: `DuplicateSnapshotId: ${el.id} was recorded ${repeated.get(el.id)} times`,
              key: el.id,
              count: repeated.get(el.id),
            };
          }
          if (!check.prefix.includes('/') && el.surface.length > 0) {
            surfaces.add(el.surface.join('/'));
          }
          matched.push(el);
        }
      }
      if (!check.prefix.includes('/') && surfaces.size > 1) {
        const candidates = matched.map(el => el.id).sort();
        return {
          status: 'fault',
          code: 'AmbiguousTarget',
          message: `AmbiguousTarget: prefix "${check.prefix}" matches multiple surfaces (${[...surfaces].sort().join(', ')})`,
          candidates,
        };
      }
      for (const el of matched) {
        items.push({ key: el.local_id, element: el });
      }
    }

    if (metric === 'count') {
      return { status: 'ok', value: items.length };
    }
    const withBounds = [];
    for (const item of items) {
      const bounds = effectiveBounds(item.element);
      if (!bounds) {
        return {
          status: 'unmeasured',
          reason: `missing bounds for "${item.key}" during visual order check`,
        };
      }
      withBounds.push({ key: item.key, bounds });
    }
    return {
      status: 'ok',
      value: sortVisually(withBounds).map(item => item.key),
    };
  }

  const resolved = resolveSnapshotTarget(snapshot, check.target);
  if (resolved.status === 'fault') {
    return resolved;
  }
  if (metric === 'exists') {
    return { status: 'ok', value: resolved.status === 'ok' };
  }
  if (resolved.status !== 'ok') {
    return {
      status: 'unmeasured',
      reason: `target "${check.target}" is missing`,
    };
  }
  const el = resolved.element;

  if (metric === 'dx' || metric === 'dy') {
    const anchorRes = resolveSnapshotTarget(snapshot, check.anchor);
    if (anchorRes.status === 'fault') {
      return anchorRes;
    }
    if (anchorRes.status !== 'ok') {
      return {
        status: 'unmeasured',
        reason: `anchor "${check.anchor}" is missing`,
      };
    }
    const tb = effectiveBounds(el);
    const ab = effectiveBounds(anchorRes.element);
    if (!tb || !ab) {
      return {
        status: 'unmeasured',
        reason: 'missing bounds for target or anchor',
      };
    }
    return {
      status: 'ok',
      value: metric === 'dx' ? tb.x - ab.x : tb.y - ab.y,
    };
  }

  if (metric === 'width' || metric === 'height') {
    const bounds = effectiveBounds(el);
    if (!bounds) {
      return { status: 'unmeasured', reason: 'missing element bounds' };
    }
    return { status: 'ok', value: bounds[metric] };
  }

  if (metric === 'line_count') {
    const value = el.text_metrics?.line_count;
    if (typeof value !== 'number' || !Number.isInteger(value)) {
      return {
        status: 'unmeasured',
        reason: 'missing text_metrics.line_count',
      };
    }
    return { status: 'ok', value };
  }

  if (metric === 'text_span_px') {
    const value = el.text_metrics?.first_line?.width;
    if (typeof value !== 'number' || !Number.isFinite(value)) {
      return {
        status: 'unmeasured',
        reason: 'missing text_metrics.first_line.width',
      };
    }
    return { status: 'ok', value };
  }

  if (metric.startsWith('paint.')) {
    const sub = metric.slice('paint.'.length);
    if (
      !isPlainObject(el.paint) ||
      el.paint[sub] === undefined ||
      el.paint[sub] === null
    ) {
      return { status: 'unmeasured', reason: `missing ${metric}` };
    }
    return { status: 'ok', value: el.paint[sub] };
  }

  const direct = el[metric];
  if (direct === undefined || direct === null) {
    return { status: 'unmeasured', reason: `missing ${metric}` };
  }
  return { status: 'ok', value: direct };
}

function textSpanForTolerance(jsSnapshot, check, metric, jsValue) {
  if (metric === 'text_span_px' || metric === 'width') {
    const res = resolveSnapshotTarget(jsSnapshot, check.target);
    const measured =
      res.status === 'ok'
        ? res.element.text_metrics?.first_line?.width
        : undefined;
    if (
      typeof measured === 'number' &&
      Number.isFinite(measured) &&
      measured > 0
    ) {
      return measured;
    }
  }
  return typeof jsValue === 'number' && Number.isFinite(jsValue)
    ? Math.abs(jsValue)
    : 0;
}

function toleranceForMetric(metric, check, jsSnapshot, jsValue) {
  if (DISCRETE_METRICS.has(metric)) {
    return { kind: 'exact', tolerance: 0 };
  }
  if (COLOR_METRICS.has(metric)) {
    return { kind: 'rgba', tolerance: COLOR_CHANNEL_TOLERANCE };
  }
  if (OPACITY_METRICS.has(metric)) {
    return { kind: 'scalar', tolerance: OPACITY_TOLERANCE };
  }
  if (GEOMETRY_METRICS.has(metric)) {
    const isTextFlowAxis =
      metric === 'text_span_px' ||
      (metric === 'width' && check.text_axis === 'horizontal') ||
      (metric === 'height' && check.text_axis === 'vertical');
    if (isTextFlowAxis) {
      const span = textSpanForTolerance(jsSnapshot, check, metric, jsValue);
      return {
        kind: 'scalar',
        tolerance: Math.max(
          TEXT_AXIS_MIN_TOLERANCE_PX,
          TEXT_AXIS_RATIO_TOLERANCE * span
        ),
      };
    }
    return {
      kind:
        metric.startsWith('paint.') &&
        !metric.includes('font_size') &&
        !metric.includes('line_height')
          ? 'vec4'
          : 'scalar',
      tolerance: GEOMETRY_TOLERANCE_PX,
    };
  }
  return { kind: 'exact', tolerance: 0 };
}

function compareValues(expected, actual, spec) {
  if (spec.kind === 'exact') {
    const pass = deepEqual(expected, actual);
    return { pass, delta: pass ? 0 : null };
  }
  if (spec.kind === 'scalar') {
    if (typeof expected !== 'number' || typeof actual !== 'number') {
      return { pass: false, delta: null };
    }
    const delta = Math.abs(actual - expected);
    return { pass: delta <= spec.tolerance + 1e-9, delta };
  }
  if (spec.kind === 'vec4' || spec.kind === 'rgba') {
    if (
      !Array.isArray(expected) ||
      !Array.isArray(actual) ||
      expected.length !== 4 ||
      actual.length !== 4
    ) {
      return { pass: false, delta: null };
    }
    const deltas = expected.map((v, i) => Math.abs(actual[i] - v));
    const maxDelta = Math.max(...deltas);
    return { pass: maxDelta <= spec.tolerance + 1e-9, delta: maxDelta, deltas };
  }
  return { pass: false, delta: null };
}

function collectSnapshotFaults(snapshot, side) {
  const { repeated } = normalizeSnapshotElements(snapshot);
  const faults = [];
  for (const [key, count] of repeated.entries()) {
    faults.push({
      side,
      code: 'DuplicateSnapshotId',
      key,
      count,
      message: `${side} snapshot recorded "${key}" ${count} times`,
    });
  }
  return faults;
}

export function compareParity({
  scenario,
  jsSnapshot,
  nativeSnapshot,
  deviations = [],
  gate = true,
  reportAll = false,
  oracleKind = 'js-0.27.5',
  allowNativeFixture = false,
}) {
  const normalized = validateScenario(scenario);
  const deviationIndex = new Map();
  for (const dev of deviations) {
    if (dev.scenario_scope === normalized.id) {
      deviationIndex.set(`${dev.selector}\0${dev.field}`, dev);
    }
  }

  const snapshotFaults = [
    ...collectSnapshotFaults(jsSnapshot, 'js'),
    ...collectSnapshotFaults(nativeSnapshot, 'native'),
  ];
  if (oracleKind !== 'js-0.27.5' && !allowNativeFixture) {
    snapshotFaults.push({
      side: 'js',
      code: 'NonJsOracle',
      message: `oracle_kind "${oracleKind}" is rejected under --gate; use a real js-0.27.5 oracle or pass --allow-native-fixture for regression smoke tests`,
    });
  }

  const results = [];
  const earlyExit = gate && !reportAll;
  let stoppedEarly = false;

  if (earlyExit && snapshotFaults.length > 0) {
    stoppedEarly = true;
  }

  outer: for (const check of normalized.checks) {
    if (stoppedEarly) break;
    const selectorKey = check.target ?? check.prefix ?? check.id;
    for (const metric of check.metrics) {
      const jsRead = readSingleMetric(jsSnapshot, check, metric);
      const nativeRead = readSingleMetric(nativeSnapshot, check, metric);

      let entry;
      if (jsRead.status === 'fault' || nativeRead.status === 'fault') {
        entry = {
          check_id: check.id,
          target: selectorKey,
          metric,
          status: 'FAULT',
          js_fault: jsRead.status === 'fault' ? jsRead : null,
          native_fault: nativeRead.status === 'fault' ? nativeRead : null,
        };
      } else if (
        jsRead.status === 'unmeasured' ||
        nativeRead.status === 'unmeasured'
      ) {
        entry = {
          check_id: check.id,
          target: selectorKey,
          metric,
          status: 'UNMEASURED',
          js_value: jsRead.status === 'ok' ? jsRead.value : null,
          native_value: nativeRead.status === 'ok' ? nativeRead.value : null,
          js_reason: jsRead.status === 'unmeasured' ? jsRead.reason : null,
          native_reason:
            nativeRead.status === 'unmeasured' ? nativeRead.reason : null,
        };
      } else if (
        metric === 'exists' &&
        jsRead.value === false &&
        nativeRead.value === false &&
        !check.expect_absent
      ) {
        entry = {
          check_id: check.id,
          target: selectorKey,
          metric,
          status: 'UNMEASURED',
          js_value: false,
          native_value: false,
          js_reason:
            'target absent on both sides (set expect_absent: true if intended)',
          native_reason:
            'target absent on both sides (set expect_absent: true if intended)',
        };
      } else if (
        ((metric === 'count' && jsRead.value === 0 && nativeRead.value === 0) ||
          (metric === 'order' &&
            jsRead.value.length === 0 &&
            nativeRead.value.length === 0)) &&
        !check.expect_empty
      ) {
        entry = {
          check_id: check.id,
          target: selectorKey,
          metric,
          status: 'UNMEASURED',
          js_value: jsRead.value,
          native_value: nativeRead.value,
          js_reason:
            'empty collection on both sides (set expect_empty: true if intended)',
          native_reason:
            'empty collection on both sides (set expect_empty: true if intended)',
        };
      } else {
        const spec = toleranceForMetric(
          metric,
          check,
          jsSnapshot,
          jsRead.value
        );
        const deviation = deviationIndex.get(`${selectorKey}\0${metric}`);
        if (deviation) {
          const jsMatch = compareValues(
            deviation.js_expected,
            jsRead.value,
            spec
          );
          const nativeMatch = compareValues(
            deviation.native_expected,
            nativeRead.value,
            spec
          );
          let status = 'DEVIATION_MATCHED';
          if (!jsMatch.pass && !nativeMatch.pass) {
            status = 'DEVIATION_BOTH_DRIFT';
          } else if (!jsMatch.pass) {
            status = 'DEVIATION_JS_DRIFT';
          } else if (!nativeMatch.pass) {
            status = 'DEVIATION_NATIVE_DRIFT';
          }
          entry = {
            check_id: check.id,
            target: selectorKey,
            metric,
            status,
            js_value: jsRead.value,
            native_value: nativeRead.value,
            js_expected: deviation.js_expected,
            native_expected: deviation.native_expected,
            decision_ref: deviation.decision_ref,
            tolerance: spec.tolerance,
            js_delta: jsMatch.delta,
            native_delta: nativeMatch.delta,
          };
        } else {
          const cmp = compareValues(jsRead.value, nativeRead.value, spec);
          entry = {
            check_id: check.id,
            target: selectorKey,
            metric,
            status: cmp.pass ? 'PASS' : 'FAIL',
            js_value: jsRead.value,
            native_value: nativeRead.value,
            tolerance: spec.tolerance,
            delta: cmp.delta,
          };
          if (cmp.deltas) entry.deltas = cmp.deltas;
        }
      }

      results.push(entry);
      const isFailure =
        entry.status !== 'PASS' && entry.status !== 'DEVIATION_MATCHED';
      if (earlyExit && isFailure) {
        stoppedEarly = true;
        break outer;
      }
    }
  }

  const summary = {
    total: results.length,
    passed: results.filter(r => r.status === 'PASS').length,
    deviation_matched: results.filter(r => r.status === 'DEVIATION_MATCHED')
      .length,
    failed: results.filter(r => r.status === 'FAIL').length,
    unmeasured: results.filter(r => r.status === 'UNMEASURED').length,
    faults:
      snapshotFaults.length + results.filter(r => r.status === 'FAULT').length,
    deviation_drifts: results.filter(
      r => r.status.startsWith('DEVIATION_') && r.status !== 'DEVIATION_MATCHED'
    ).length,
  };

  const passed =
    summary.failed === 0 &&
    summary.unmeasured === 0 &&
    summary.faults === 0 &&
    summary.deviation_drifts === 0;

  return {
    schema_version: 1,
    scenario_id: normalized.id,
    host: normalized.host,
    mode: reportAll ? (gate ? 'gate+report-all' : 'report-all') : 'gate',
    stopped_early: stoppedEarly,
    passed,
    summary,
    snapshot_faults: snapshotFaults,
    results,
  };
}

export function formatParitySummary(report) {
  const lines = [
    `[parity] ${report.scenario_id} (${report.host}) -> ${report.passed ? 'PASS' : 'FAIL'}`,
    `  total=${report.summary.total} pass=${report.summary.passed} dev_ok=${report.summary.deviation_matched} fail=${report.summary.failed} unmeasured=${report.summary.unmeasured} faults=${report.summary.faults} dev_drift=${report.summary.deviation_drifts}`,
  ];
  for (const fault of report.snapshot_faults) {
    lines.push(`  [FAULT] ${fault.code}: ${fault.message}`);
  }
  for (const row of report.results) {
    if (row.status === 'PASS' || row.status === 'DEVIATION_MATCHED') continue;
    if (row.status === 'FAIL') {
      lines.push(
        `  [FAIL] ${row.check_id}.${row.metric} (${row.target}): js=${JSON.stringify(row.js_value)} native=${JSON.stringify(row.native_value)} delta=${row.delta} tol=${row.tolerance}`
      );
    } else if (row.status === 'UNMEASURED') {
      lines.push(
        `  [UNMEASURED] ${row.check_id}.${row.metric} (${row.target}): js=${row.js_reason ?? 'ok'} native=${row.native_reason ?? 'ok'}`
      );
    } else if (row.status === 'FAULT') {
      lines.push(
        `  [FAULT] ${row.check_id}.${row.metric} (${row.target}): ${row.js_fault?.message ?? row.native_fault?.message}`
      );
    } else {
      lines.push(
        `  [${row.status}] ${row.check_id}.${row.metric} (${row.target}, ${row.decision_ref}): js=${JSON.stringify(row.js_value)} (exp ${JSON.stringify(row.js_expected)}), native=${JSON.stringify(row.native_value)} (exp ${JSON.stringify(row.native_expected)})`
      );
    }
  }
  return lines.join('\n');
}

function parseCliArgs(argv) {
  const opts = {
    scenario: null,
    js: null,
    native: null,
    deviations: null,
    out: null,
    gate: false,
    reportAll: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--gate') {
      opts.gate = true;
    } else if (arg === '--report-all') {
      opts.reportAll = true;
    } else if (
      ['--scenario', '--js', '--native', '--deviations', '--out'].includes(arg)
    ) {
      const val = argv[++i];
      if (!val) throw new Error(`${arg} requires a value`);
      opts[arg.slice(2)] = val;
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  if (!opts.gate && !opts.reportAll) {
    opts.gate = true;
  }
  if (!opts.scenario || !opts.js || !opts.native) {
    throw new Error(
      'usage: compare-parity.mjs --scenario <file> --js <snapshot.json> --native <snapshot.json> [--deviations <file>] [--gate] [--report-all] [--out <report.json>]'
    );
  }
  return opts;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  const opts = parseCliArgs(process.argv.slice(2));
  const scenario = loadScenario(opts.scenario);
  const jsSnapshot = JSON.parse(readFileSync(opts.js, 'utf8'));
  const nativeSnapshot = JSON.parse(readFileSync(opts.native, 'utf8'));
  const deviations = opts.deviations ? loadDeviations(opts.deviations) : [];
  const report = compareParity({
    scenario,
    jsSnapshot,
    nativeSnapshot,
    deviations,
    gate: opts.gate,
    reportAll: opts.reportAll,
  });
  if (opts.out) {
    writeFileSync(opts.out, JSON.stringify(report, null, 2) + '\n');
  }
  process.stdout.write(formatParitySummary(report) + '\n');
  if (opts.gate && !report.passed) {
    process.exitCode = 1;
  }
}
