import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';

export const SCHEMA_VERSION = 1;
export const ALLOWED_HOSTS = new Set(['desktop', 'bs', 'mobile']);
export const ALLOWED_THEMES = new Set(['light', 'dark']);
export const ALLOWED_TEXT_AXES = new Set(['none', 'horizontal', 'vertical']);
export const ALLOWED_BUTTONS = new Set(['left', 'right', 'middle']);

export const ALLOWED_STEP_OPS = new Set([
  'wait_frames',
  'advance_ms',
  'dump_ids',
  'click_id',
  'hover_id',
  'scroll',
  'drag_id',
  'key',
  'type_text',
  'ime_preedit',
  'shot',
]);

export const FORBIDDEN_STEP_OPS = new Set([
  'click_xy',
  'hover_xy',
  'wait_ms',
  'sleep',
  'sleep_ms',
]);

const FORBIDDEN_STEP_KEYS = new Set([
  'x',
  'y',
  'xy',
  'offset',
  'from_xy',
  'to_xy',
  'wait_ms',
  'sleep_ms',
  'timeout_ms',
]);

export const DISCRETE_METRICS = new Set([
  'exists',
  'count',
  'order',
  'text',
  'role',
  'checked',
  'selected',
  'focused',
  'interactive',
  'cursor',
  'line_count',
  'paint.has_shadow',
  'paint.font_weight',
  'text_metrics.overflowed',
  'menu.items',
  'menu.text',
  'menu.selected',
  'menu.disabled',
  'menu.submenu',
]);

// Semantic states (`state.checked`, `state.expanded`, `state.select_mode`, ...). They are
// discrete, and a state that a side does not report is UNMEASURED.
export const STATE_METRIC = /^state\.[a-z][a-z0-9_]*$/;

// Metrics over the elements that `targets[]` or `prefix` select instead of one target.
export const COLLECTION_METRICS = new Set([
  'count',
  'order',
  'menu.items',
  'menu.text',
  'menu.selected',
  'menu.disabled',
  'menu.submenu',
]);

export function isDiscreteMetric(metric) {
  return DISCRETE_METRICS.has(metric) || STATE_METRIC.test(metric);
}

export const GEOMETRY_METRICS = new Set([
  'dx',
  'dy',
  'width',
  'height',
  'text_span_px',
  'paint.padding',
  'paint.corner_radii',
  'paint.border_widths',
  'paint.font_size',
  'paint.line_height',
]);

export const COLOR_METRICS = new Set([
  'paint.bg_rgba',
  'paint.border_rgba',
  'paint.fg_rgba',
]);

export const OPACITY_METRICS = new Set(['paint.opacity']);

export const ALLOWED_METRICS = new Set([
  ...DISCRETE_METRICS,
  ...GEOMETRY_METRICS,
  ...COLOR_METRICS,
  ...OPACITY_METRICS,
]);

// A JS selector can name `{{binding}}` placeholders that `js-driver.mjs` fills from the live
// JS 0.27.5 page, because its model IDs differ from the native fixture IDs:
// - `value`: the text as given.
// - `row_title`: `data-row-id` of the one database table cell whose text is this.
// - `column_name`: `data-column-id` of the one column header whose text is this.
// - `tag_option`: `data-wc-dnd-draggable-id` of the one open tag option with this name.
export const JS_BINDING_KINDS = new Set([
  'value',
  'row_title',
  'column_name',
  'tag_option',
]);
const PLACEHOLDER = /\{\{([a-z][a-z0-9_]*)\}\}/g;

export function jsBindingNames(selector) {
  return [...selector.matchAll(PLACEHOLDER)].map(match => match[1]);
}

function validateJsBindings(raw) {
  assert(isPlainObject(raw), 'js_bindings must be an object');
  const out = {};
  for (const [name, spec] of Object.entries(raw)) {
    assert(
      /^[a-z][a-z0-9_]*$/.test(name),
      `js_bindings name "${name}" must be snake_case`
    );
    assert(
      isPlainObject(spec) && Object.keys(spec).length === 1,
      `js_bindings.${name} must have exactly one of ${[...JS_BINDING_KINDS].join(', ')}`
    );
    const [kind, value] = Object.entries(spec)[0];
    assert(
      JS_BINDING_KINDS.has(kind),
      `js_bindings.${name}.${kind} is not a supported binding`
    );
    assertNonEmptyString(value, `js_bindings.${name}.${kind}`);
    out[name] = { [kind]: value };
  }
  return out;
}

function jsSelectorsOf(item) {
  const out = [];
  for (const [key, value] of Object.entries(item)) {
    if (!key.startsWith('js_')) continue;
    if (typeof value === 'string') out.push(value);
    else if (isPlainObject(value)) out.push(...Object.values(value));
  }
  return out;
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

function isPlainObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function assertNonEmptyString(value, field) {
  assert(
    typeof value === 'string' && value.trim().length > 0,
    `${field} must be a non-empty string`
  );
}

function assertFiniteNumber(value, field) {
  assert(
    typeof value === 'number' && Number.isFinite(value),
    `${field} must be a finite number`
  );
}

function assertPositiveInteger(value, field) {
  assert(
    Number.isInteger(value) && value > 0,
    `${field} must be a positive integer`
  );
}

function assertNonNegativeInteger(value, field) {
  assert(
    Number.isInteger(value) && value >= 0,
    `${field} must be a non-negative integer`
  );
}

function normalizeModifiers(raw, prefix) {
  if (raw === undefined) {
    return undefined;
  }
  assert(isPlainObject(raw), `${prefix} must be an object`);
  const allowed = new Set(['cmd', 'ctrl', 'meta', 'alt', 'shift']);
  const out = {};
  for (const [key, val] of Object.entries(raw)) {
    assert(allowed.has(key), `${prefix}.${key} is not a supported modifier`);
    assert(typeof val === 'boolean', `${prefix}.${key} must be a boolean`);
    if (val) {
      out[key] = true;
    }
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

function validateStep(step, index) {
  const prefix = `steps[${index}]`;
  assert(isPlainObject(step), `${prefix} must be an object`);
  assertNonEmptyString(step.op, `${prefix}.op`);

  const opLower = step.op.toLowerCase();
  if (
    FORBIDDEN_STEP_OPS.has(step.op) ||
    opLower.includes('timeout') ||
    opLower.includes('sleep') ||
    opLower.endsWith('_xy')
  ) {
    throw new Error(
      `${prefix}.op "${step.op}" is forbidden; use coordinate-free IDs and explicit advance_ms`
    );
  }
  assert(
    ALLOWED_STEP_OPS.has(step.op),
    `${prefix}.op "${step.op}" is not supported`
  );

  for (const key of Object.keys(step)) {
    if (FORBIDDEN_STEP_KEYS.has(key) || key.toLowerCase().includes('timeout')) {
      throw new Error(
        `${prefix}.${key} is forbidden; parity scenarios must not hardcode pixel coordinates or wall-clock waits`
      );
    }
  }

  switch (step.op) {
    case 'wait_frames': {
      const n = step.n ?? 1;
      assertPositiveInteger(n, `${prefix}.n`);
      return { op: 'wait_frames', n };
    }
    case 'advance_ms': {
      assertNonNegativeInteger(step.ms, `${prefix}.ms`);
      const fps = step.fps ?? 60;
      assertPositiveInteger(fps, `${prefix}.fps`);
      return { op: 'advance_ms', ms: step.ms, fps };
    }
    case 'dump_ids': {
      const out = { op: 'dump_ids' };
      if (step.prefix !== undefined) {
        assert(
          typeof step.prefix === 'string',
          `${prefix}.prefix must be a string`
        );
        out.prefix = step.prefix;
      }
      if (step.out !== undefined) {
        assertNonEmptyString(step.out, `${prefix}.out`);
        out.out = step.out;
      }
      return out;
    }
    case 'click_id': {
      assertNonEmptyString(step.id, `${prefix}.id`);
      const button = step.button ?? 'left';
      assert(
        ALLOWED_BUTTONS.has(button),
        `${prefix}.button "${button}" is invalid`
      );
      const clicks = step.clicks ?? 1;
      assert(
        Number.isInteger(clicks) && clicks >= 1 && clicks <= 3,
        `${prefix}.clicks must be 1, 2, or 3`
      );
      const out = { op: 'click_id', id: step.id, button, clicks };
      const modifiers = normalizeModifiers(
        step.modifiers,
        `${prefix}.modifiers`
      );
      if (modifiers) out.modifiers = modifiers;
      if (step.js_selector !== undefined) {
        assertNonEmptyString(step.js_selector, `${prefix}.js_selector`);
        out.js_selector = step.js_selector;
      }
      return out;
    }
    case 'hover_id': {
      assertNonEmptyString(step.id, `${prefix}.id`);
      const out = { op: 'hover_id', id: step.id };
      if (step.js_selector !== undefined) {
        assertNonEmptyString(step.js_selector, `${prefix}.js_selector`);
        out.js_selector = step.js_selector;
      }
      return out;
    }
    case 'scroll': {
      assertNonEmptyString(step.id, `${prefix}.id`);
      const dx = step.dx ?? 0;
      const dy = step.dy ?? 0;
      assertFiniteNumber(dx, `${prefix}.dx`);
      assertFiniteNumber(dy, `${prefix}.dy`);
      const out = { op: 'scroll', id: step.id, dx, dy };
      if (step.js_selector !== undefined) {
        assertNonEmptyString(step.js_selector, `${prefix}.js_selector`);
        out.js_selector = step.js_selector;
      }
      return out;
    }
    case 'drag_id': {
      assertNonEmptyString(step.from_id, `${prefix}.from_id`);
      assertNonEmptyString(step.to_id, `${prefix}.to_id`);
      const steps = step.steps ?? 6;
      assertPositiveInteger(steps, `${prefix}.steps`);
      const button = step.button ?? 'left';
      assert(
        ALLOWED_BUTTONS.has(button),
        `${prefix}.button "${button}" is invalid`
      );
      const out = {
        op: 'drag_id',
        from_id: step.from_id,
        to_id: step.to_id,
        steps,
        button,
      };
      const modifiers = normalizeModifiers(
        step.modifiers,
        `${prefix}.modifiers`
      );
      if (modifiers) out.modifiers = modifiers;
      if (step.js_from_selector !== undefined) {
        assertNonEmptyString(
          step.js_from_selector,
          `${prefix}.js_from_selector`
        );
        out.js_from_selector = step.js_from_selector;
      }
      if (step.js_to_selector !== undefined) {
        assertNonEmptyString(step.js_to_selector, `${prefix}.js_to_selector`);
        out.js_to_selector = step.js_to_selector;
      }
      return out;
    }
    case 'key': {
      assertNonEmptyString(step.key, `${prefix}.key`);
      const out = { op: 'key', key: step.key };
      for (const mod of ['cmd', 'ctrl', 'meta', 'alt', 'shift']) {
        if (step[mod] !== undefined) {
          assert(
            typeof step[mod] === 'boolean',
            `${prefix}.${mod} must be a boolean`
          );
          if (step[mod]) out[mod] = true;
        }
      }
      return out;
    }
    case 'type_text': {
      assert(typeof step.text === 'string', `${prefix}.text must be a string`);
      return { op: 'type_text', text: step.text };
    }
    case 'ime_preedit': {
      assert(typeof step.text === 'string', `${prefix}.text must be a string`);
      const out = { op: 'ime_preedit', text: step.text };
      if (step.selected_utf16 !== undefined) {
        assert(
          Array.isArray(step.selected_utf16) &&
            step.selected_utf16.length === 2 &&
            step.selected_utf16.every(v => Number.isInteger(v) && v >= 0),
          `${prefix}.selected_utf16 must be a pair of non-negative integers`
        );
        out.selected_utf16 = [...step.selected_utf16];
      }
      return out;
    }
    case 'shot': {
      assertNonEmptyString(step.out, `${prefix}.out`);
      const out = { op: 'shot', out: step.out };
      if (step.crop_id !== undefined) {
        assertNonEmptyString(step.crop_id, `${prefix}.crop_id`);
        out.crop_id = step.crop_id;
      }
      if (step.pad !== undefined) {
        assertFiniteNumber(step.pad, `${prefix}.pad`);
        assert(step.pad >= 0, `${prefix}.pad must be non-negative`);
        out.pad = step.pad;
      }
      if (step.snapshot_out !== undefined) {
        assertNonEmptyString(step.snapshot_out, `${prefix}.snapshot_out`);
        out.snapshot_out = step.snapshot_out;
      }
      if (step.audit !== undefined) {
        assert(
          typeof step.audit === 'boolean',
          `${prefix}.audit must be a boolean`
        );
        out.audit = step.audit;
      }
      return out;
    }
    default:
      throw new Error(`${prefix}.op "${step.op}" is not supported`);
  }
}

function validateCheck(check, index) {
  const prefix = `checks[${index}]`;
  assert(isPlainObject(check), `${prefix} must be an object`);
  assertNonEmptyString(check.id, `${prefix}.id`);
  assert(
    Array.isArray(check.metrics) && check.metrics.length > 0,
    `${prefix}.metrics must be a non-empty array`
  );

  const metrics = [];
  const seenMetrics = new Set();
  for (const metric of check.metrics) {
    assertNonEmptyString(metric, `${prefix}.metrics[]`);
    assert(
      ALLOWED_METRICS.has(metric) || STATE_METRIC.test(metric),
      `${prefix}.metrics contains unsupported metric "${metric}"`
    );
    if (!seenMetrics.has(metric)) {
      seenMetrics.add(metric);
      metrics.push(metric);
    }
  }

  const hasCollection = metrics.some(m => COLLECTION_METRICS.has(m));
  const hasSingle = metrics.some(m => !COLLECTION_METRICS.has(m));
  if (metrics.some(m => m.startsWith('menu.'))) {
    assertNonEmptyString(check.prefix, `${prefix}.prefix`);
    assert(
      check.targets === undefined,
      `${prefix} menu metrics read a subtree by prefix and take no targets[]`
    );
  }
  if (hasSingle) {
    assertNonEmptyString(check.target, `${prefix}.target`);
  }
  if (hasCollection) {
    const hasTargets =
      Array.isArray(check.targets) &&
      check.targets.length > 0 &&
      check.targets.every(t => typeof t === 'string' && t.trim().length > 0);
    const hasPrefix =
      typeof check.prefix === 'string' && check.prefix.trim().length > 0;
    assert(
      hasTargets || hasPrefix,
      `${prefix} requires targets[] or prefix when checking count or order`
    );
  }
  if (metrics.includes('dx') || metrics.includes('dy')) {
    assertNonEmptyString(check.anchor, `${prefix}.anchor`);
  }

  const textAxis = check.text_axis ?? 'none';
  assert(
    ALLOWED_TEXT_AXES.has(textAxis),
    `${prefix}.text_axis "${textAxis}" must be none, horizontal, or vertical`
  );

  const out = {
    id: check.id,
    metrics,
    text_axis: textAxis,
    expect_absent: check.expect_absent ?? false,
    expect_empty: check.expect_empty ?? false,
  };
  assert(
    typeof out.expect_absent === 'boolean',
    `${prefix}.expect_absent must be a boolean`
  );
  assert(
    typeof out.expect_empty === 'boolean',
    `${prefix}.expect_empty must be a boolean`
  );
  if (check.direct !== undefined) {
    assert(
      typeof check.direct === 'boolean',
      `${prefix}.direct must be a boolean`
    );
    out.direct = check.direct;
  }
  if (check.exclude !== undefined) {
    assert(
      Array.isArray(check.exclude) &&
        check.exclude.every(v => typeof v === 'string' && v.length > 0),
      `${prefix}.exclude must be an array of non-empty strings`
    );
    out.exclude = [...check.exclude];
  }
  if (check.target !== undefined) out.target = check.target;
  if (check.anchor !== undefined) out.anchor = check.anchor;
  if (check.targets !== undefined) out.targets = [...check.targets];
  if (check.prefix !== undefined) out.prefix = check.prefix;
  if (check.js_selector !== undefined) {
    assertNonEmptyString(check.js_selector, `${prefix}.js_selector`);
    out.js_selector = check.js_selector;
  }
  if (check.js_anchor_selector !== undefined) {
    assertNonEmptyString(
      check.js_anchor_selector,
      `${prefix}.js_anchor_selector`
    );
    out.js_anchor_selector = check.js_anchor_selector;
  }
  if (check.js_item_selector !== undefined) {
    assertNonEmptyString(check.js_item_selector, `${prefix}.js_item_selector`);
    out.js_item_selector = check.js_item_selector;
  }
  if (check.js_targets !== undefined) {
    assert(
      isPlainObject(check.js_targets),
      `${prefix}.js_targets must be an object`
    );
    const jsTargets = {};
    for (const [k, v] of Object.entries(check.js_targets)) {
      assertNonEmptyString(k, `${prefix}.js_targets key`);
      assertNonEmptyString(v, `${prefix}.js_targets[${k}]`);
      jsTargets[k] = v;
    }
    out.js_targets = jsTargets;
  }
  return out;
}

export function validateScenario(raw) {
  assert(isPlainObject(raw), 'scenario must be a JSON object');
  const version = raw.schema_version ?? SCHEMA_VERSION;
  assert(
    version === SCHEMA_VERSION,
    `unsupported schema_version ${version}; expected ${SCHEMA_VERSION}`
  );
  assertNonEmptyString(raw.id, 'id');
  assert(
    ALLOWED_HOSTS.has(raw.host),
    `host "${raw.host}" must be desktop, bs, or mobile`
  );

  assert(isPlainObject(raw.viewport), 'viewport must be an object');
  assertPositiveInteger(raw.viewport.width, 'viewport.width');
  assertPositiveInteger(raw.viewport.height, 'viewport.height');

  const scaleFactor = raw.scale_factor ?? 1.0;
  assertFiniteNumber(scaleFactor, 'scale_factor');
  assert(scaleFactor > 0, 'scale_factor must be positive');

  const theme = raw.theme ?? 'light';
  assert(ALLOWED_THEMES.has(theme), `theme "${theme}" must be light or dark`);

  const hostConfig = raw.host_config ?? {};
  assert(isPlainObject(hostConfig), 'host_config must be an object');

  assert(
    Array.isArray(raw.steps) && raw.steps.length > 0,
    'steps must be a non-empty array'
  );
  const steps = raw.steps.map((step, i) => validateStep(step, i));

  assert(
    Array.isArray(raw.checks) && raw.checks.length > 0,
    'checks must be a non-empty array'
  );
  const checkIds = new Set();
  const checks = raw.checks.map((check, i) => {
    const normalized = validateCheck(check, i);
    assert(
      !checkIds.has(normalized.id),
      `duplicate check id "${normalized.id}"`
    );
    checkIds.add(normalized.id);
    return normalized;
  });

  const jsBindings =
    raw.js_bindings === undefined ? {} : validateJsBindings(raw.js_bindings);
  for (const item of [...steps, ...checks]) {
    for (const selector of jsSelectorsOf(item)) {
      for (const name of jsBindingNames(selector)) {
        assert(
          Object.hasOwn(jsBindings, name),
          `selector "${selector}" names undeclared js_bindings entry "${name}"`
        );
      }
    }
  }

  const capture = raw.capture ?? {};
  assert(isPlainObject(capture), 'capture must be an object');
  const normalizedCapture = {
    image: capture.image ?? `${raw.id}.png`,
    snapshot: capture.snapshot ?? `${raw.id}.snapshot.json`,
    audit: capture.audit ?? false,
  };
  assertNonEmptyString(normalizedCapture.image, 'capture.image');
  assertNonEmptyString(normalizedCapture.snapshot, 'capture.snapshot');
  assert(
    typeof normalizedCapture.audit === 'boolean',
    'capture.audit must be a boolean'
  );
  if (capture.crop_id !== undefined) {
    assertNonEmptyString(capture.crop_id, 'capture.crop_id');
    normalizedCapture.crop_id = capture.crop_id;
  }
  if (capture.pad !== undefined) {
    assertFiniteNumber(capture.pad, 'capture.pad');
    assert(capture.pad >= 0, 'capture.pad must be non-negative');
    normalizedCapture.pad = capture.pad;
  }

  const out = {
    schema_version: SCHEMA_VERSION,
    id: raw.id,
    host: raw.host,
    viewport: {
      width: raw.viewport.width,
      height: raw.viewport.height,
    },
    scale_factor: scaleFactor,
    theme,
    host_config: { ...hostConfig },
    steps,
    checks,
    capture: normalizedCapture,
  };
  if (Object.keys(jsBindings).length > 0) {
    out.js_bindings = jsBindings;
  }
  if (raw.description !== undefined) {
    assert(typeof raw.description === 'string', 'description must be a string');
    out.description = raw.description;
  }
  return out;
}

export function loadScenario(path) {
  const text = readFileSync(path, 'utf8');
  return validateScenario(JSON.parse(text));
}

export function canonicalizeJson(value) {
  if (value === null || typeof value !== 'object') {
    return JSON.stringify(value);
  }
  if (Array.isArray(value)) {
    return `[${value.map(canonicalizeJson).join(',')}]`;
  }
  const entries = Object.keys(value)
    .sort()
    .filter(key => value[key] !== undefined)
    .map(key => `${JSON.stringify(key)}:${canonicalizeJson(value[key])}`);
  return `{${entries.join(',')}}`;
}

export function computeScenarioHash(scenario) {
  const normalized = validateScenario(scenario);
  return createHash('sha256')
    .update(canonicalizeJson(normalized))
    .digest('hex');
}

export function hostToBinaryName(host) {
  switch (host) {
    case 'desktop':
      return 'desktop-harness';
    case 'bs':
      return 'bs-harness';
    case 'mobile':
      return 'mobile-harness';
    default:
      throw new Error(`unsupported host "${host}"`);
  }
}

export function toNativeShotBatch(scenario, options = {}) {
  const normalized = validateScenario(scenario);
  const imageOut = options.imageOut ?? normalized.capture.image;
  const snapshotOut = options.snapshotOut ?? normalized.capture.snapshot;

  const nativeSteps = normalized.steps.map(step => {
    switch (step.op) {
      case 'click_id': {
        const out = {
          op: 'click_id',
          id: step.id,
          button: step.button,
          clicks: step.clicks,
        };
        if (step.modifiers) out.modifiers = step.modifiers;
        return out;
      }
      case 'hover_id':
        return { op: 'hover_id', id: step.id };
      case 'scroll':
        return { op: 'scroll', id: step.id, dx: step.dx, dy: step.dy };
      case 'drag_id': {
        const out = {
          op: 'drag',
          from_id: step.from_id,
          to_id: step.to_id,
          steps: step.steps,
          button: step.button,
        };
        if (step.modifiers) out.modifiers = step.modifiers;
        return out;
      }
      default:
        return { ...step };
    }
  });

  const hasShot = nativeSteps.some(
    step => step.op === 'shot' && step.snapshot_out
  );
  if (!hasShot) {
    const shotStep = {
      op: 'shot',
      out: imageOut,
      snapshot_out: snapshotOut,
      audit: normalized.capture.audit,
    };
    if (normalized.capture.crop_id !== undefined) {
      shotStep.crop_id = normalized.capture.crop_id;
    }
    if (normalized.capture.pad !== undefined) {
      shotStep.pad = normalized.capture.pad;
    }
    nativeSteps.push(shotStep);
  }

  return {
    config: {
      width: normalized.viewport.width,
      height: normalized.viewport.height,
      scale: normalized.scale_factor,
      host: {
        theme: normalized.theme,
        ...normalized.host_config,
      },
    },
    steps: nativeSteps,
  };
}
