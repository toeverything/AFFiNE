import {
  collectPrefixItems,
  effectiveBounds,
  sortVisually,
} from './snapshot-elements.mjs';

// Menu and popover subtree metrics. A check names the subtree by `prefix`; its items are the
// elements under it (only the direct ones with `direct`, minus `exclude`) in visual order,
// except the cards and inputs that report `state.menu_item: false`. Each
// side keys its items in its own way (semantic native IDs, `<prefix><index>` for a JS item
// selector), so items pair by their text.
//
// - `menu.items`: the sorted set of item texts.
// - `menu.text`: the item texts in visual order.
// - `menu.selected`, `menu.disabled`: `[text, flag]` in visual order.
// - `menu.submenu`: `[text, opens a submenu]` in visual order.
//
// A missing text, bound, or state is UNMEASURED, never `false` or empty.
export const MENU_METRICS = new Set([
  'menu.items',
  'menu.text',
  'menu.selected',
  'menu.disabled',
  'menu.submenu',
]);

function stateFlag(element, name) {
  const value = element.state?.[name];
  if (name === 'submenu') {
    if (typeof value === 'string') return value.length > 0;
    return typeof value === 'boolean' ? value : undefined;
  }
  return typeof value === 'boolean' ? value : undefined;
}

function itemText(element) {
  if (typeof element.text !== 'string') return undefined;
  const text = element.text.split(/\s+/).filter(Boolean).join(' ');
  return text.length > 0 ? text : undefined;
}

export function readMenuMetric(snapshot, check, metric) {
  const found = collectPrefixItems(snapshot, check.prefix, {
    direct: check.direct,
    exclude: check.exclude,
  });
  if (found.status === 'fault') {
    return found;
  }
  const rows = [];
  for (const { key, element } of found.items) {
    // A card or an input that the renderer marks `menu_item: false` is no item. Every other
    // element is, also without a `disabled` state, which `menu.disabled` then reports.
    if (element.state?.menu_item === false) {
      continue;
    }
    const bounds = effectiveBounds(element);
    if (!bounds) {
      return {
        status: 'unmeasured',
        reason: `missing bounds for menu item "${key}"`,
      };
    }
    const text = itemText(element);
    if (text === undefined) {
      return {
        status: 'unmeasured',
        reason: `menu item "${key}" has no text`,
      };
    }
    rows.push({ key, bounds, text, element });
  }
  const ordered = sortVisually(rows);
  switch (metric) {
    case 'menu.items':
      return { status: 'ok', value: ordered.map(row => row.text).sort() };
    case 'menu.text':
      return { status: 'ok', value: ordered.map(row => row.text) };
    case 'menu.selected':
    case 'menu.disabled':
    case 'menu.submenu': {
      const name = metric.slice('menu.'.length);
      const value = [];
      for (const row of ordered) {
        const flag = stateFlag(row.element, name);
        if (flag === undefined) {
          return {
            status: 'unmeasured',
            reason: `menu item "${row.key}" has no ${name} state`,
          };
        }
        value.push([row.text, flag]);
      }
      return { status: 'ok', value };
    }
    default:
      throw new Error(`unsupported menu metric "${metric}"`);
  }
}
