import { createHash, randomBytes } from 'node:crypto';
import {
  existsSync,
  mkdirSync,
  readFileSync,
  renameSync,
  writeFileSync,
} from 'node:fs';
import { dirname, join } from 'node:path';

import {
  canonicalizeJson,
  computeScenarioHash,
  validateScenario,
} from './parity-schema.mjs';

export const ORACLE_CACHE_SCHEMA_VERSION = 1;
export const ORACLE_KINDS = new Set(['js-0.27.5', 'native-fixture']);
export const DEFAULT_VIRTUAL_EPOCH_MS = Date.UTC(2026, 10, 28, 12, 0, 0);
const FRAME_STEP_MS = 17;

const PLAYWRIGHT_KEY_MAP = new Map([
  ['enter', 'Enter'],
  ['return', 'Enter'],
  ['escape', 'Escape'],
  ['esc', 'Escape'],
  ['backspace', 'Backspace'],
  ['tab', 'Tab'],
  ['space', ' '],
  [' ', ' '],
  ['up', 'ArrowUp'],
  ['arrowup', 'ArrowUp'],
  ['down', 'ArrowDown'],
  ['arrowdown', 'ArrowDown'],
  ['left', 'ArrowLeft'],
  ['arrowleft', 'ArrowLeft'],
  ['right', 'ArrowRight'],
  ['arrowright', 'ArrowRight'],
  ['delete', 'Delete'],
  ['home', 'Home'],
  ['end', 'End'],
  ['pageup', 'PageUp'],
  ['pagedown', 'PageDown'],
]);

export function normalizePlaywrightKey(key) {
  const mapped = PLAYWRIGHT_KEY_MAP.get(key.toLowerCase());
  return mapped ?? key;
}

export function resolvePlaywrightModifiers(
  modifiers,
  platform = process.platform
) {
  if (!modifiers) return [];
  const macos = platform === 'darwin';
  const out = [];
  if (modifiers.ctrl || (modifiers.cmd && !macos)) out.push('Control');
  if (modifiers.alt) out.push('Alt');
  if (modifiers.shift) out.push('Shift');
  if (modifiers.meta || (modifiers.cmd && macos)) out.push('Meta');
  return out;
}

export function computeEnvHash(env) {
  const normalized = {
    viewport: {
      width: env.viewport?.width ?? 1280,
      height: env.viewport?.height ?? 800,
    },
    scale_factor: env.scale_factor ?? 1.0,
    theme: env.theme ?? 'light',
    locale: env.locale ?? 'en-US',
    browser: env.browser ?? 'chromium',
    os: env.os ?? 'any',
  };
  return createHash('sha256')
    .update(canonicalizeJson(normalized))
    .digest('hex');
}

export function computeOracleCacheKey({ v0275Sha, scenarioHash, envHash }) {
  if (!v0275Sha || !scenarioHash || !envHash) {
    throw new Error(
      'v0275Sha, scenarioHash, and envHash are required for oracle cache key'
    );
  }
  return createHash('sha256')
    .update(
      canonicalizeJson({
        v0275_sha: v0275Sha,
        scenario_hash: scenarioHash,
        env_hash: envHash,
      })
    )
    .digest('hex');
}

export function oracleCachePath(cacheDir, cacheKey) {
  return join(cacheDir, `${cacheKey}.json`);
}

function writeJsonAtomic(filePath, data) {
  mkdirSync(dirname(filePath), { recursive: true });
  const tmpPath = `${filePath}.tmp.${process.pid}.${randomBytes(4).toString('hex')}`;
  writeFileSync(tmpPath, JSON.stringify(data, null, 2) + '\n');
  renameSync(tmpPath, filePath);
}

export function validateOracleRecord(
  record,
  { expectedScenarioHash, expectedEnvHash } = {}
) {
  if (!record || typeof record !== 'object' || Array.isArray(record)) {
    throw new Error('oracle file must be a JSON object');
  }
  if (record.schema_version !== ORACLE_CACHE_SCHEMA_VERSION) {
    throw new Error(
      `unsupported oracle schema_version ${record.schema_version}; expected ${ORACLE_CACHE_SCHEMA_VERSION}`
    );
  }
  if (!ORACLE_KINDS.has(record.oracle_kind)) {
    throw new Error(
      `oracle_kind "${record.oracle_kind}" is required and must be "js-0.27.5" or "native-fixture"`
    );
  }
  if (
    record.oracle_kind === 'native-fixture' &&
    record.v0275_sha === 'v0.27.5'
  ) {
    throw new Error('native-fixture oracle must not claim v0275_sha "v0.27.5"');
  }
  if (
    typeof record.scenario_hash !== 'string' ||
    record.scenario_hash.length === 0
  ) {
    throw new Error('oracle file is missing scenario_hash');
  }
  if (typeof record.env_hash !== 'string' || record.env_hash.length === 0) {
    throw new Error('oracle file is missing env_hash');
  }
  if (expectedScenarioHash && record.scenario_hash !== expectedScenarioHash) {
    throw new Error(
      `oracle scenario_hash mismatch: expected ${expectedScenarioHash}, got ${record.scenario_hash}`
    );
  }
  if (expectedEnvHash && record.env_hash !== expectedEnvHash) {
    throw new Error(
      `oracle env_hash mismatch: expected ${expectedEnvHash}, got ${record.env_hash}`
    );
  }
  if (!record.snapshot || typeof record.snapshot !== 'object') {
    throw new Error('oracle file is missing snapshot object');
  }
  return record;
}

export function readOracleCache({ cacheDir, v0275Sha, scenarioHash, envHash }) {
  const cacheKey = computeOracleCacheKey({ v0275Sha, scenarioHash, envHash });
  const filePath = oracleCachePath(cacheDir, cacheKey);
  if (!existsSync(filePath)) {
    return { hit: false, cacheKey, filePath, snapshot: null, oracleKind: null };
  }
  let record;
  try {
    record = validateOracleRecord(JSON.parse(readFileSync(filePath, 'utf8')), {
      expectedScenarioHash: scenarioHash,
      expectedEnvHash: envHash,
    });
  } catch {
    return { hit: false, cacheKey, filePath, snapshot: null, oracleKind: null };
  }
  if (record.cache_key !== cacheKey || record.v0275_sha !== v0275Sha) {
    return { hit: false, cacheKey, filePath, snapshot: null, oracleKind: null };
  }
  return {
    hit: true,
    cacheKey,
    filePath,
    snapshot: record.snapshot,
    oracleKind: record.oracle_kind,
    record,
  };
}

export function writeOracleCache({
  cacheDir,
  v0275Sha,
  scenarioHash,
  envHash,
  snapshot,
  targetPath,
  oracleKind = 'js-0.27.5',
}) {
  if (!ORACLE_KINDS.has(oracleKind)) {
    throw new Error(`unsupported oracleKind "${oracleKind}"`);
  }
  if (oracleKind === 'native-fixture' && v0275Sha === 'v0.27.5') {
    throw new Error('native-fixture oracle must not use v0275Sha "v0.27.5"');
  }
  const effectiveSha =
    oracleKind === 'native-fixture' ? (v0275Sha ?? 'native-fixture') : v0275Sha;
  const cacheKey = computeOracleCacheKey({
    v0275Sha: effectiveSha,
    scenarioHash,
    envHash,
  });
  const filePath = targetPath ?? oracleCachePath(cacheDir, cacheKey);
  const record = {
    schema_version: ORACLE_CACHE_SCHEMA_VERSION,
    oracle_kind: oracleKind,
    cache_key: cacheKey,
    v0275_sha: effectiveSha,
    scenario_hash: scenarioHash,
    env_hash: envHash,
    snapshot,
  };
  writeJsonAtomic(filePath, record);
  return { cacheKey, filePath, record };
}

export function loadOracleFile(
  filePath,
  { expectedScenarioHash, expectedEnvHash } = {}
) {
  const parsed = JSON.parse(readFileSync(filePath, 'utf8'));
  const record = validateOracleRecord(parsed, {
    expectedScenarioHash,
    expectedEnvHash,
  });
  return {
    snapshot: record.snapshot,
    oracleKind: record.oracle_kind,
    record,
  };
}

/**
 * Browser-side DOM measurement helper serialized into `page.evaluate`.
 * Keeps unset style properties and baselines as null instead of coercing them to 0.
 */
export function buildDomSnapshotEvaluator() {
  return ({ viewport, scaleFactor, targetSpecs }) => {
    const parseRgba = raw => {
      if (!raw || raw === 'transparent' || raw === 'none') return null;
      const m = raw.match(
        /rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)(?:\s*,\s*([\d.]+))?\s*\)/i
      );
      if (!m) return null;
      const alpha = m[4] === undefined ? 255 : Math.round(Number(m[4]) * 255);
      if (alpha === 0) return null;
      return [
        Math.round(Number(m[1])),
        Math.round(Number(m[2])),
        Math.round(Number(m[3])),
        alpha,
      ];
    };
    const pxNum = raw => {
      if (!raw || raw === 'normal' || raw === 'auto' || raw === 'none')
        return null;
      const v = Number.parseFloat(raw);
      return Number.isFinite(v) ? v : null;
    };
    const readBorderColor = (style, widths) => {
      const sideColors = [
        style.borderTopColor,
        style.borderRightColor,
        style.borderBottomColor,
        style.borderLeftColor,
      ];
      for (let i = 0; i < 4; i++) {
        if (typeof widths[i] === 'number' && widths[i] > 0) {
          return parseRgba(sideColors[i]);
        }
      }
      return null;
    };
    const measureText = node => {
      const text = (node.innerText ?? node.textContent ?? '').trim();
      if (!text) return null;
      const range = document.createRange();
      range.selectNodeContents(node);
      const rects = Array.from(range.getClientRects()).filter(
        r => r.width > 0 && r.height > 0
      );
      if (rects.length === 0) return null;
      const lines = [];
      for (const r of rects) {
        const last = lines[lines.length - 1];
        if (!last || Math.abs(r.top - last.top) > 2) {
          lines.push({ x: r.left, y: r.top, width: r.width, height: r.height });
        } else {
          const right = Math.max(last.x + last.width, r.right);
          last.x = Math.min(last.x, r.left);
          last.width = right - last.x;
          last.height = Math.max(last.height, r.height);
        }
      }
      const first = lines[0];
      return {
        first_baseline: null,
        first_line: first,
        line_count: lines.length,
        overflowed: node.scrollWidth > node.clientWidth + 1,
        ellipsis_allowed: getComputedStyle(node).textOverflow === 'ellipsis',
      };
    };

    const snapshotNode = (id, node) => {
      const rect = node.getBoundingClientRect();
      const style = getComputedStyle(node);
      const bounds = {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
      };
      const opacity = Number.parseFloat(style.opacity);
      const role = node.getAttribute('role') ?? 'generic';
      const checkedAttr = node.getAttribute('aria-checked');
      const selectedAttr = node.getAttribute('aria-selected');
      const text = (node.innerText ?? node.textContent ?? '').trim();
      const padding = [
        pxNum(style.paddingTop),
        pxNum(style.paddingRight),
        pxNum(style.paddingBottom),
        pxNum(style.paddingLeft),
      ];
      const cornerRadii = [
        pxNum(style.borderTopLeftRadius),
        pxNum(style.borderTopRightRadius),
        pxNum(style.borderBottomRightRadius),
        pxNum(style.borderBottomLeftRadius),
      ];
      const borderWidths = [
        pxNum(style.borderTopWidth),
        pxNum(style.borderRightWidth),
        pxNum(style.borderBottomWidth),
        pxNum(style.borderLeftWidth),
      ];
      const fontWeight = Number.parseInt(style.fontWeight, 10);

      return {
        id,
        local_id: id,
        surface: [],
        bounds,
        content_mask: {
          x: 0,
          y: 0,
          width: viewport.width,
          height: viewport.height,
        },
        opacity: Number.isFinite(opacity) ? opacity : 1,
        interactive:
          node.tabIndex >= 0 ||
          ['BUTTON', 'INPUT', 'A', 'TEXTAREA', 'SELECT'].includes(
            node.tagName
          ) ||
          style.cursor === 'pointer',
        focused:
          document.activeElement === node ||
          node.contains(document.activeElement),
        text: text.length > 0 ? text : null,
        role,
        checked: checkedAttr === null ? undefined : checkedAttr === 'true',
        selected: selectedAttr === null ? undefined : selectedAttr === 'true',
        cursor: style.cursor || null,
        text_metrics: measureText(node),
        paint: {
          bounds,
          opacity: Number.isFinite(opacity) ? opacity : 1,
          padding: padding.every(v => v !== null) ? padding : null,
          corner_radii: cornerRadii.every(v => v !== null) ? cornerRadii : null,
          border_widths: borderWidths.every(v => v !== null)
            ? borderWidths
            : null,
          bg_rgba: parseRgba(style.backgroundColor),
          border_rgba: readBorderColor(style, borderWidths),
          fg_rgba: parseRgba(style.color),
          font_size: pxNum(style.fontSize),
          font_weight: Number.isFinite(fontWeight) ? fontWeight : null,
          line_height: pxNum(style.lineHeight),
          has_shadow: style.boxShadow !== 'none' && style.boxShadow !== '',
        },
      };
    };

    const elements = {};
    const repeatedIds = {};

    for (const spec of targetSpecs) {
      const nodes = Array.from(document.querySelectorAll(spec.selector));
      if (nodes.length === 0) continue;
      if (spec.isList) {
        nodes.forEach((node, idx) => {
          const itemId =
            node.dataset?.parityId ??
            node.dataset?.testid ??
            `${spec.prefix}${idx}`;
          if (Object.hasOwn(elements, itemId)) {
            repeatedIds[itemId] = (repeatedIds[itemId] ?? 1) + 1;
          }
          elements[itemId] = snapshotNode(itemId, node);
        });
        continue;
      }
      if (nodes.length > 1) {
        repeatedIds[spec.id] = nodes.length;
      }
      elements[spec.id] = snapshotNode(spec.id, nodes[nodes.length - 1]);
    }

    const out = {
      viewport: { x: 0, y: 0, width: viewport.width, height: viewport.height },
      scale_factor: scaleFactor,
      elements,
      hit_probes: [],
    };
    if (Object.keys(repeatedIds).length > 0) {
      out.repeated_ids = repeatedIds;
    }
    return out;
  };
}

export function collectJsTargetSpecs(scenario) {
  const byKey = new Map();
  for (const check of scenario.checks) {
    if (check.target && check.js_selector) {
      byKey.set(`id:${check.target}`, {
        id: check.target,
        selector: check.js_selector,
        isList: false,
      });
    }
    if (check.anchor && check.js_anchor_selector) {
      byKey.set(`id:${check.anchor}`, {
        id: check.anchor,
        selector: check.js_anchor_selector,
        isList: false,
      });
    }
    if (check.targets) {
      for (const target of check.targets) {
        const selector =
          check.js_targets?.[target] ?? `[data-testid="${target}"]`;
        byKey.set(`id:${target}`, { id: target, selector, isList: false });
      }
    }
    if (check.prefix && check.js_item_selector) {
      byKey.set(`list:${check.prefix}`, {
        prefix: check.prefix,
        selector: check.js_item_selector,
        isList: true,
      });
    }
  }
  return Array.from(byKey.values());
}

/**
 * Drives a Playwright page with a frozen virtual clock (zero wall-clock sleeps).
 */
export function createVirtualClockDriver(
  page,
  { epochMs = DEFAULT_VIRTUAL_EPOCH_MS, platform = process.platform } = {}
) {
  return {
    async run(scenario, { url, imageOut }) {
      const normalized = validateScenario(scenario);
      if (
        !page.clock ||
        typeof page.clock.install !== 'function' ||
        typeof page.clock.pauseAt !== 'function' ||
        typeof page.clock.runFor !== 'function'
      ) {
        throw new Error(
          'Playwright page.clock.install, pauseAt, and runFor are required for virtual clock execution'
        );
      }
      await page.setViewportSize(normalized.viewport);
      await page.clock.install({ time: epochMs });
      await page.clock.pauseAt(epochMs);
      if (url) {
        await page.goto(url, { waitUntil: 'domcontentloaded' });
      }
      const flushFrames = async count => {
        const n = Math.max(1, count);
        for (let i = 0; i < n; i++) {
          await page.clock.runFor(FRAME_STEP_MS);
        }
      };

      const elementCenter = async selector => {
        const box = await page.locator(selector).first().boundingBox();
        if (!box) {
          throw new Error(`target "${selector}" has no bounding box`);
        }
        return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
      };

      for (const step of normalized.steps) {
        switch (step.op) {
          case 'wait_frames':
            await flushFrames(step.n);
            break;
          case 'advance_ms':
            await page.clock.runFor(step.ms);
            await flushFrames(1);
            break;
          case 'click_id': {
            const selector = step.js_selector ?? `[data-testid="${step.id}"]`;
            const modifiers = resolvePlaywrightModifiers(
              step.modifiers,
              platform
            );
            const clickOpts = { button: step.button, clickCount: step.clicks };
            if (modifiers.length > 0) clickOpts.modifiers = modifiers;
            await page.locator(selector).first().click(clickOpts);
            break;
          }
          case 'hover_id': {
            const selector = step.js_selector ?? `[data-testid="${step.id}"]`;
            await page.locator(selector).first().hover();
            break;
          }
          case 'scroll': {
            const selector = step.js_selector ?? `[data-testid="${step.id}"]`;
            await page.locator(selector).first().hover();
            await page.mouse.wheel(-step.dx, -step.dy);
            await flushFrames(1);
            break;
          }
          case 'drag_id': {
            const fromSelector =
              step.js_from_selector ?? `[data-testid="${step.from_id}"]`;
            const toSelector =
              step.js_to_selector ?? `[data-testid="${step.to_id}"]`;
            const from = await elementCenter(fromSelector);
            const to = await elementCenter(toSelector);
            const modifiers = resolvePlaywrightModifiers(
              step.modifiers,
              platform
            );
            for (const mod of modifiers) {
              await page.keyboard.down(mod);
            }
            try {
              await page.mouse.move(from.x, from.y);
              await page.mouse.down({ button: step.button });
              for (let i = 1; i <= step.steps; i++) {
                const t = i / step.steps;
                await page.mouse.move(
                  from.x + (to.x - from.x) * t,
                  from.y + (to.y - from.y) * t
                );
              }
              await page.mouse.up({ button: step.button });
            } finally {
              for (const mod of [...modifiers].reverse()) {
                await page.keyboard.up(mod);
              }
            }
            await flushFrames(1);
            break;
          }
          case 'key': {
            const modifiers = resolvePlaywrightModifiers(step, platform);
            const keyName = normalizePlaywrightKey(step.key);
            const combo =
              modifiers.length > 0
                ? `${modifiers.join('+')}+${keyName}`
                : keyName;
            await page.keyboard.press(combo);
            break;
          }
          case 'type_text':
            await page.keyboard.insertText(step.text);
            break;
          case 'ime_preedit':
            throw new Error('ime_preedit is not supported in js-driver yet');
          case 'shot':
          case 'dump_ids':
            break;
          default:
            throw new Error(`unsupported JS driver step "${step.op}"`);
        }
      }

      if (imageOut) {
        mkdirSync(dirname(imageOut), { recursive: true });
        await page.screenshot({ path: imageOut });
      }
      const targetSpecs = collectJsTargetSpecs(normalized);
      return page.evaluate(buildDomSnapshotEvaluator(), {
        viewport: normalized.viewport,
        scaleFactor: normalized.scale_factor,
        targetSpecs,
      });
    },
  };
}

export async function resolveJsSnapshot({
  scenario,
  oraclePath,
  recordOraclePath,
  cacheDir,
  v0275Sha = 'v0.27.5',
  envInfo = {},
  driver = null,
  jsUrl = null,
  imageOut = null,
}) {
  const normalized = validateScenario(scenario);
  const scenarioHash = computeScenarioHash(normalized);
  const envHash = computeEnvHash({
    viewport: normalized.viewport,
    scale_factor: normalized.scale_factor,
    theme: normalized.theme,
    ...envInfo,
  });
  const cacheKey = computeOracleCacheKey({ v0275Sha, scenarioHash, envHash });

  if (oraclePath) {
    const { snapshot, oracleKind, record } = loadOracleFile(oraclePath, {
      expectedScenarioHash: scenarioHash,
      expectedEnvHash: envHash,
    });
    return {
      source: 'oracle-file',
      oracleKind,
      cacheKey,
      scenarioHash,
      envHash,
      snapshot,
      record,
    };
  }

  if (cacheDir && !recordOraclePath) {
    const cached = readOracleCache({
      cacheDir,
      v0275Sha,
      scenarioHash,
      envHash,
    });
    if (cached.hit) {
      return {
        source: 'oracle-cache',
        oracleKind: cached.oracleKind,
        cacheKey,
        scenarioHash,
        envHash,
        snapshot: cached.snapshot,
        record: cached.record,
      };
    }
  }

  if (!driver) {
    throw new Error(
      `oracle cache miss (key=${cacheKey.slice(0, 12)}) and no live JS driver provided; pass --oracle <file> or --js-url <url>`
    );
  }

  const snapshot = await driver.run(normalized, { url: jsUrl, imageOut });
  if (recordOraclePath || cacheDir) {
    writeOracleCache({
      cacheDir: cacheDir ?? dirname(recordOraclePath),
      v0275Sha,
      scenarioHash,
      envHash,
      snapshot,
      targetPath: recordOraclePath,
      oracleKind: 'js-0.27.5',
    });
  }
  return {
    source: 'live-driver',
    oracleKind: 'js-0.27.5',
    cacheKey,
    scenarioHash,
    envHash,
    snapshot,
    record: null,
  };
}
