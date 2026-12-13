import type { SheetMap } from './model';

const prefix = 'format:';
const hex = /^#[0-9a-f]{6}$/i;

const options = {
  bold: ['1'],
  italic: ['1'],
  underline: ['1'],
  strike: ['1'],
  align: ['left', 'center', 'right'],
};

export type CellStyle = keyof typeof options | 'color' | 'background';

export function isCellStyleKey(key: string) {
  return key.startsWith(prefix);
}

export function cellStyle(map: SheetMap, address: string, style: CellStyle) {
  const value = map.get(`${prefix}${address}:${style}`) ?? '';
  if (style === 'color' || style === 'background')
    return hex.test(value) ? value : '';
  return options[style].includes(value) ? value : '';
}

export function setCellStyle(
  map: SheetMap,
  address: string,
  style: CellStyle,
  value: string
) {
  const key = `${prefix}${address}:${style}`;
  if (value) map.set(key, value);
  else map.delete(key);
}

export function clearCellStyle(map: SheetMap, address: string) {
  const clear = () => {
    for (const style of [
      'bold',
      'italic',
      'underline',
      'strike',
      'align',
      'color',
      'background',
    ] as const) {
      setCellStyle(map, address, style, '');
    }
  };
  if (map.doc) map.doc.transact(clear);
  else clear();
}

export function applyCellStyle(
  element: HTMLElement,
  map: SheetMap,
  address: string
) {
  element.style.fontWeight = cellStyle(map, address, 'bold') ? '700' : '';
  element.style.fontStyle = cellStyle(map, address, 'italic') ? 'italic' : '';
  element.style.textDecoration = [
    cellStyle(map, address, 'underline') ? 'underline' : '',
    cellStyle(map, address, 'strike') ? 'line-through' : '',
  ]
    .filter(Boolean)
    .join(' ');
  element.style.textAlign = cellStyle(map, address, 'align');
  element.style.color = cellStyle(map, address, 'color');
  element.style.backgroundColor = cellStyle(map, address, 'background');
}
