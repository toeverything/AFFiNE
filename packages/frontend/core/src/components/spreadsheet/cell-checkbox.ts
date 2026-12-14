import type { SheetMap } from './model';

const prefix = 'checkbox:';

export function isSheetCheckboxKey(key: string) {
  return key.startsWith(prefix);
}

export function asCheckboxState(value: string) {
  switch (value.trim().toUpperCase()) {
    case '1':
    case 'TRUE':
    case 'VRAI':
      return true;
    case '':
    case '0':
    case 'FALSE':
    case 'FAUX':
      return false;
    default:
      return undefined;
  }
}

export function sheetCheckboxState(map: SheetMap, cell: string) {
  if (!map.has(prefix + cell)) return undefined;
  return asCheckboxState(map.get(cell) ?? '');
}

export function setSheetCell(map: SheetMap, cell: string, value: string) {
  const marker = prefix + cell;
  const checkbox = map.has(marker);
  // A concurrent plain-text edit can outlive a stale checkbox marker.
  const state =
    sheetCheckboxState(map, cell) !== undefined
      ? asCheckboxState(value)
      : undefined;
  if (state !== undefined) value = state ? 'VRAI' : 'FAUX';
  const write = () => {
    if (checkbox && state === undefined) map.delete(marker);
    if (value) {
      if (map.get(cell) !== value) map.set(cell, value);
    } else if (map.has(cell)) {
      map.delete(cell);
    }
  };
  if (checkbox && state === undefined && map.doc) map.doc.transact(write);
  else write();
}

export function toggleSheetCheckbox(map: SheetMap, cell: string) {
  const marker = prefix + cell;
  if (map.has(marker)) {
    map.delete(marker);
    return true;
  }
  const state = asCheckboxState(map.get(cell) ?? '');
  if (state === undefined) return false;
  const convert = () => {
    map.set(marker, '1');
    setSheetCell(map, cell, state ? 'VRAI' : 'FAUX');
  };
  if (map.doc) map.doc.transact(convert);
  else convert();
  return true;
}
