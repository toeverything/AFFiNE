// `js_bindings` of a scenario: placeholders in JS selectors that the live JS 0.27.5 page fills,
// because its model IDs (rows, columns, tag options) differ from the native fixture IDs.

import { jsBindingNames } from './parity-schema.mjs';

/**
 * Browser-side lookup of one `js_bindings` entry in the JS 0.27.5 DOM. Returns every distinct
 * match, so the caller can refuse a binding that names no element or more than one.
 */
export function buildJsBindingLookup() {
  return ({ kind, value }) => {
    const text = node => (node?.innerText ?? node?.textContent ?? '').trim();
    const pick = (selector, keep, read) => [
      ...new Set(
        [...document.querySelectorAll(selector)].filter(keep).map(read)
      ),
    ];
    switch (kind) {
      case 'value':
        return [value];
      case 'row_title':
        return pick(
          'dv-table-view-cell-container[data-row-id]',
          node => text(node) === value,
          node => node.dataset.rowId
        );
      case 'column_name':
        return pick(
          '[data-column-id]:not(dv-table-view-cell-container)',
          node => text(node) === value,
          node => node.dataset.columnId
        );
      case 'tag_option':
        return pick(
          'affine-multi-tag-select [data-wc-dnd-draggable-id]',
          node =>
            text(node.querySelector('[data-testid="tag-name"]')) === value,
          node => node.dataset.wcDndDraggableId
        );
      default:
        throw new Error(`unsupported js binding kind "${kind}"`);
    }
  };
}

/** A `js_bindings` entry that names no element, more than one, or no value. */
export class JsBindingError extends Error {}

/** Replaces each `{{name}}` in `selector` with `values[name]`. */
export function fillJsSelector(selector, values) {
  return selector.replace(/\{\{([a-z][a-z0-9_]*)\}\}/g, (_, name) => {
    if (!Object.hasOwn(values, name)) {
      throw new JsBindingError(
        `js binding "${name}" has no value for "${selector}"`
      );
    }
    return values[name];
  });
}

/**
 * Resolves the `js_bindings` of a scenario on first use. `overrides` (`--js-bind name=value`)
 * win over the page lookup.
 */
export function createJsBindings(page, bindings = {}, overrides = {}) {
  const values = { ...overrides };
  const resolve = async name => {
    if (Object.hasOwn(values, name)) return values[name];
    const spec = bindings[name];
    if (!spec) throw new JsBindingError(`js binding "${name}" is not declared`);
    const [kind, value] = Object.entries(spec)[0];
    const found = await page.evaluate(buildJsBindingLookup(), { kind, value });
    if (found.length !== 1) {
      throw new JsBindingError(
        `js binding "${name}" (${kind} ${JSON.stringify(value)}) matched ${found.length} elements: ${JSON.stringify(found)}`
      );
    }
    values[name] = found[0];
    return found[0];
  };
  return {
    // Fills a selector of a step: a binding that does not resolve stops the run.
    async fill(selector) {
      for (const name of jsBindingNames(selector)) {
        await resolve(name);
      }
      return fillJsSelector(selector, values);
    },
    // Fills a selector of a check: `{ selector }`, or `{ unresolved }` with the reason when a
    // binding does not resolve, so the checks of that target read UNMEASURED. Any other error
    // stops the run.
    async tryFill(selector) {
      try {
        return { selector: await this.fill(selector) };
      } catch (error) {
        if (error instanceof JsBindingError) {
          return { unresolved: error.message };
        }
        throw error;
      }
    },
  };
}
