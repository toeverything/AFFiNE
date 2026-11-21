import { readFileSync } from 'node:fs';

function isPlainObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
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
