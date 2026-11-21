#!/usr/bin/env node
import { readFileSync, writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

import { readMenuMetric } from './compare-menu.mjs';
import { loadDeviations, validateDeviations } from './deviations.mjs';
import {
  COLLECTION_METRICS,
  COLOR_METRICS,
  DISCRETE_METRICS,
  GEOMETRY_METRICS,
  loadScenario,
  OPACITY_METRICS,
  validateScenario,
} from './parity-schema.mjs';
import {
  collectPrefixItems,
  effectiveBounds,
  normalizeSnapshotElements,
  resolveSnapshotTarget,
  sortVisually,
} from './snapshot-elements.mjs';

export { loadDeviations, resolveSnapshotTarget, validateDeviations };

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

// A target whose JS selector could not be filled (`unresolved_targets` of the snapshot) is
// unmeasured for every metric, `exists` and the collection metrics included.
function unresolvedReason(snapshot, check, metric) {
  const unresolved = isPlainObject(snapshot.unresolved_targets)
    ? snapshot.unresolved_targets
    : {};
  const keys = [
    check.target,
    metric === 'dx' || metric === 'dy' ? check.anchor : undefined,
    ...(check.targets ?? []),
    check.prefix,
  ].filter(key => typeof key === 'string' && Object.hasOwn(unresolved, key));
  return keys.length > 0
    ? keys.map(key => `"${key}": ${unresolved[key]}`).join('; ')
    : null;
}

function readSingleMetric(snapshot, check, metric) {
  const unresolved = unresolvedReason(snapshot, check, metric);
  if (unresolved) {
    return {
      status: 'unmeasured',
      reason: `unresolved selector ${unresolved}`,
    };
  }
  if (metric.startsWith('menu.')) {
    return readMenuMetric(snapshot, check, metric);
  }
  if (metric === 'count' || metric === 'order') {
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
      const found = collectPrefixItems(snapshot, check.prefix, {
        direct: check.direct,
        exclude: check.exclude,
      });
      if (found.status === 'fault') {
        return found;
      }
      items.push(...found.items);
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

  if (metric === 'text_metrics.overflowed') {
    const value = el.text_metrics?.overflowed;
    if (typeof value !== 'boolean') {
      return {
        status: 'unmeasured',
        reason: 'missing text_metrics.overflowed',
      };
    }
    return { status: 'ok', value };
  }

  if (metric.startsWith('state.')) {
    const name = metric.slice('state.'.length);
    const value = isPlainObject(el.state) ? el.state[name] : undefined;
    if (value === undefined || value === null) {
      return { status: 'unmeasured', reason: `missing ${metric}` };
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

// A label that the native frame cuts off without an intended ellipsis, where the JS element of
// the same key does not overflow too. JS overflows are listed for context only.
// Labels cut off without an intended ellipsis, element by element. Each Native one fails the
// gate whatever the JS side shows; the JS ones are listed for context only.
function collectTextOverflows(jsSnapshot, nativeSnapshot) {
  const overflowing = snapshot =>
    [...normalizeSnapshotElements(snapshot).map.values()]
      .filter(
        el =>
          el.text_metrics?.overflowed === true &&
          el.text_metrics.ellipsis_allowed !== true
      )
      .map(el => ({ key: el.id, text: el.text ?? null }));
  return { native: overflowing(nativeSnapshot), js: overflowing(jsSnapshot) };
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
          (COLLECTION_METRICS.has(metric) &&
            Array.isArray(jsRead.value) &&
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

  const textOverflows = collectTextOverflows(jsSnapshot, nativeSnapshot);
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
    text_overflows: textOverflows.native.length,
  };

  const passed =
    summary.failed === 0 &&
    summary.unmeasured === 0 &&
    summary.faults === 0 &&
    summary.deviation_drifts === 0 &&
    summary.text_overflows === 0;

  return {
    schema_version: 1,
    scenario_id: normalized.id,
    host: normalized.host,
    mode: reportAll ? (gate ? 'gate+report-all' : 'report-all') : 'gate',
    stopped_early: stoppedEarly,
    passed,
    summary,
    snapshot_faults: snapshotFaults,
    text_overflows: textOverflows,
    results,
  };
}

export function formatParitySummary(report) {
  const lines = [
    `[parity] ${report.scenario_id} (${report.host}) -> ${report.passed ? 'PASS' : 'FAIL'}`,
    `  total=${report.summary.total} pass=${report.summary.passed} dev_ok=${report.summary.deviation_matched} fail=${report.summary.failed} unmeasured=${report.summary.unmeasured} faults=${report.summary.faults} dev_drift=${report.summary.deviation_drifts} text_overflow=${report.summary.text_overflows}`,
  ];
  for (const fault of report.snapshot_faults) {
    lines.push(`  [FAULT] ${fault.code}: ${fault.message}`);
  }
  for (const overflow of report.text_overflows.native) {
    lines.push(
      `  [TEXT_OVERFLOW] ${overflow.key}: native cuts off ${JSON.stringify(overflow.text)} without an intended ellipsis`
    );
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
