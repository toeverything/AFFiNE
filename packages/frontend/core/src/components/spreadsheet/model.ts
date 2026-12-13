import type { Doc as YDoc, Map as YMap } from 'yjs';

import {
  formulaLibrary,
  type FormulaName,
  formulaNames,
} from './formula-functions';

export const sheetRows = 1_048_576;
export const sheetColumns = 16_384;
export const defaultViewKey = 'defaultView';

export type SheetMap = YMap<string>;

type SpreadsheetEditor = { doc: { yDoc: YDoc } };

const openModes = new WeakMap<SpreadsheetEditor, boolean>();
const sheetLocations = new WeakMap<SpreadsheetEditor, string>();
const subscriptions = new WeakMap<SpreadsheetEditor, Set<() => void>>();

export function sheetMap(editor: SpreadsheetEditor) {
  return editor.doc.yDoc.getMap<string>('affine:spreadsheet');
}

export function sheetIsOpen(editor: SpreadsheetEditor) {
  return (
    openModes.get(editor) ?? sheetMap(editor).get(defaultViewKey) === 'sheet'
  );
}

export function sheetLocation(editor: SpreadsheetEditor) {
  return sheetLocations.get(editor);
}

export function setSheetOpen(
  editor: SpreadsheetEditor,
  open: boolean,
  cell?: string
) {
  if (open && cell && coordinates(cell)) sheetLocations.set(editor, cell);
  else sheetLocations.delete(editor);
  openModes.set(editor, open);
  subscriptions.get(editor)?.forEach(listener => listener());
}

export function subscribeToSheet(
  editor: SpreadsheetEditor,
  listener: () => void
) {
  const map = sheetMap(editor);
  let listeners = subscriptions.get(editor);
  if (!listeners) {
    listeners = new Set();
    subscriptions.set(editor, listeners);
  }
  listeners.add(listener);
  const observeDefault = (event: { keysChanged: Set<string> }) => {
    if (event.keysChanged.has(defaultViewKey)) listener();
  };
  map.observe(observeDefault);
  return () => {
    listeners.delete(listener);
    map.unobserve(observeDefault);
  };
}

export function columnName(column: number) {
  let name = '';
  for (
    let value = column + 1;
    value > 0;
    value = Math.floor((value - 1) / 26)
  ) {
    name = String.fromCharCode(65 + ((value - 1) % 26)) + name;
  }
  return name;
}

export function address(row: number, column: number) {
  return columnName(column) + (row + 1);
}

export function coordinates(cell: string) {
  const match = /^([A-Z]{1,3})([1-9][0-9]{0,6})$/.exec(cell);
  if (!match) return undefined;
  const row = Number(match[2]) - 1;
  let column = 0;
  for (const letter of match[1])
    column = column * 26 + letter.charCodeAt(0) - 64;
  column -= 1;
  return row < sheetRows && column < sheetColumns ? { row, column } : undefined;
}

export function formulaCompletions(value: string, cursor: number) {
  if (!value.startsWith('=')) return [];
  const left = value.slice(0, cursor);
  const token = /[a-z.]+$/i.exec(left)?.[0] ?? '';
  const ahead = value.slice(cursor).replace(/^[a-z.]+/i, '');
  if (
    !/[=(;,+*:/<>-]$/.test(
      left.slice(0, left.length - token.length).trimEnd()
    ) ||
    /^\d/.test(ahead)
  )
    return [];
  const prefix = token.toUpperCase();
  return [...formulaNames]
    .filter(
      ([name]) =>
        name.startsWith(prefix) && (name !== prefix || !ahead.startsWith('('))
    )
    .map(([name, key]) => ({ name, label: formulaLibrary[key].label }));
}

export function completeFormula(value: string, cursor: number, name: string) {
  const before = value.slice(0, cursor).replace(/[a-z.]+$/i, '') + name;
  const after = value.slice(cursor).replace(/^[a-z.]+/i, '');
  return {
    value: before + (after.startsWith('(') ? after : '()' + after),
    cursor: before.length + 1,
  };
}

type Value = string | number | boolean;

class FormulaError extends Error {}

type CellPosition = NonNullable<ReturnType<typeof coordinates>>;
type PopulatedCell = CellPosition & { cell: string };

export function calculateSheet(map: SheetMap) {
  return sheetCalculator(
    cell => map.get(cell),
    () => map.keys()
  );
}

export function sheetCalculator(
  read: (cell: string) => string | undefined,
  populatedKeys?: () => Iterable<string>
) {
  let populated: PopulatedCell[] | undefined;
  const getPopulated =
    populatedKeys &&
    (() => {
      if (!populated) {
        populated = [];
        for (const cell of populatedKeys()) {
          const position = coordinates(cell);
          if (position) populated.push({ ...position, cell });
        }
        populated.sort(
          (left, right) => left.row - right.row || left.column - right.column
        );
      }
      return populated;
    });
  const cache = new Map<string, Value>();
  const path = new Set<string>();

  const lookup = (cell: string): Value => {
    if (!coordinates(cell)) throw new FormulaError('#RÉF!');
    if (path.has(cell)) throw new FormulaError('#CYCLE!');
    if (path.size >= 128) throw new FormulaError('#FORMULE!');
    const cached = cache.get(cell);
    if (cached !== undefined) return cached;
    const raw = read(cell) ?? '';
    if (!raw.startsWith('=')) return raw;

    path.add(cell);
    try {
      const result = evaluate(raw.slice(1), lookup, getPopulated);
      cache.set(cell, result);
      return result;
    } finally {
      path.delete(cell);
    }
  };

  return (cell: string): string => {
    try {
      const value = lookup(cell);
      return valueText(value);
    } catch (error) {
      return error instanceof FormulaError ? error.message : '#FORMULE!';
    }
  };
}

function valueText(value: Value): string {
  if (typeof value === 'boolean') return value ? 'VRAI' : 'FAUX';
  return typeof value === 'number'
    ? String(Number(value.toPrecision(12)))
    : value;
}

function logicalValue(value: Value): boolean | undefined {
  if (typeof value === 'boolean') return value;
  if (typeof value !== 'string') return undefined;
  switch (value.trim().toUpperCase()) {
    case 'TRUE':
    case 'VRAI':
      return true;
    case 'FALSE':
    case 'FAUX':
      return false;
    default:
      return undefined;
  }
}

function toNumber(value: Value) {
  return typeof value === 'string'
    ? Number(value.replace(',', '.'))
    : Number(value);
}

function numeric(value: Value) {
  const number = toNumber(logicalValue(value) ?? value);
  if (!Number.isFinite(number)) throw new FormulaError('#VALEUR!');
  return number;
}

function truthy(value: Value) {
  return logicalValue(value) ?? numeric(value) !== 0;
}

type Expression = () => Value;
type CellRange = { top: number; left: number; bottom: number; right: number };
type Argument = Expression | CellRange;

function rangeSize(range: CellRange) {
  return (range.bottom - range.top + 1) * (range.right - range.left + 1);
}

const textOrder = new Intl.Collator(undefined, { sensitivity: 'accent' });

function compare(left: Value, right: Value, operator: string) {
  const a = logicalValue(left) ?? left;
  const b = logicalValue(right) ?? right;
  const va = toNumber(a);
  const vb = toNumber(b);
  const order =
    a !== '' &&
    b !== '' &&
    typeof a !== 'boolean' &&
    typeof b !== 'boolean' &&
    Number.isFinite(va) &&
    Number.isFinite(vb)
      ? Math.sign(va - vb)
      : textOrder.compare(String(a), String(b));
  switch (operator) {
    case '=':
      return order === 0;
    case '<>':
      return order !== 0;
    case '<':
      return order < 0;
    case '<=':
      return order <= 0;
    case '>':
      return order > 0;
    case '>=':
      return order >= 0;
    default:
      throw new FormulaError('#FORMULE!');
  }
}

function matches(value: Value, criterion: Value) {
  if (typeof criterion === 'string') {
    const operator = /^(<=|>=|<>|=|<|>)/.exec(criterion)?.[0];
    if (operator) {
      const expected = criterion.slice(operator.length);
      if (operator !== '=' && operator !== '<>' && expected.trim()) {
        const expectedBoolean = logicalValue(expected);
        const actualBoolean = logicalValue(value);
        if (expectedBoolean !== undefined && actualBoolean === undefined)
          return false;
        if (
          expectedBoolean === undefined &&
          Number.isFinite(toNumber(expected)) &&
          (actualBoolean !== undefined ||
            !String(value).trim() ||
            !Number.isFinite(toNumber(value)))
        )
          return false;
      }
      return compare(value, expected, operator);
    }
  }
  return compare(value, criterion, '=');
}

function evaluate(
  formula: string,
  lookup: (cell: string) => Value,
  getPopulated?: () => PopulatedCell[]
): Value {
  if (formula.length > 1024) throw new FormulaError('#FORMULE!');
  const tokens =
    formula
      .match(/"(?:[^"]|"")*"|[a-z][a-z0-9.]*|\d+(?:[.,]\d+)?|<=|>=|<>|[^\s]/gi)
      ?.map(token => (token.startsWith('"') ? token : token.toUpperCase())) ??
    [];
  let index = 0;
  let rangeReads = 0;

  function take(token: string) {
    if (tokens[index] !== token) return false;
    index++;
    return true;
  }

  function required(token: string) {
    if (!take(token)) throw new FormulaError('#FORMULE!');
  }

  function makeRange(): CellRange {
    const from = coordinates(tokens[index] ?? '');
    const separator = tokens[index + 1] === ':';
    const to = separator ? coordinates(tokens[index + 2] ?? '') : from;
    index += separator ? 3 : 1;
    if (!from || !to) throw new FormulaError('#RÉF!');
    return {
      top: Math.min(from.row, to.row),
      bottom: Math.max(from.row, to.row),
      left: Math.min(from.column, to.column),
      right: Math.max(from.column, to.column),
    };
  }

  function argument(allowSingleCell: boolean): Argument {
    const next = tokens[index + 1];
    if (
      next === ':' ||
      (allowSingleCell &&
        /^[A-Z]+[0-9]+$/.test(tokens[index] ?? '') &&
        [',', ';', ')'].includes(next))
    )
      return makeRange();
    return expression();
  }

  function countRead() {
    if (++rangeReads > 4_000_000) throw new FormulaError('#FORMULE!');
  }

  function* entries(range: CellRange) {
    const { top, bottom, left, right } = range;
    const size = rangeSize(range);
    if (size > 4096 && getPopulated) {
      for (const entry of getPopulated()) {
        countRead();
        if (entry.row > bottom) break;
        if (entry.row >= top && entry.column >= left && entry.column <= right)
          yield entry;
      }
      return;
    }
    if (size > 250_000) throw new FormulaError('#FORMULE!');
    for (let row = top; row <= bottom; row++) {
      for (let column = left; column <= right; column++) {
        countRead();
        yield { row, column, cell: address(row, column) };
      }
    }
  }

  function* values(args: Argument[]) {
    for (const arg of args) {
      if (typeof arg === 'function') yield arg();
      else for (const { cell } of entries(arg)) yield lookup(cell);
    }
  }

  function functionCall(name: FormulaName): Expression {
    required('(');
    const args = [argument(name === 'NB.SI' || name === 'SOMME.SI')];
    while (take(';') || take(','))
      args.push(argument(name === 'SOMME.SI' && args.length === 2));
    required(')');

    function arity(min: number, max = min) {
      if (args.length < min || args.length > max)
        throw new FormulaError('#FORMULE!');
    }

    function scalar(position: number): Expression {
      const arg = args[position];
      if (typeof arg !== 'function') throw new FormulaError('#FORMULE!');
      return arg;
    }

    function range(position: number) {
      const arg = args[position];
      if (!arg || typeof arg === 'function')
        throw new FormulaError('#FORMULE!');
      return arg;
    }

    switch (name) {
      case 'SI': {
        arity(3);
        const condition = scalar(0);
        const yes = scalar(1);
        const no = scalar(2);
        return () => (truthy(condition()) ? yes() : no());
      }
      case 'SIERREUR': {
        arity(2);
        const value = scalar(0);
        const fallback = scalar(1);
        return () => {
          try {
            return value();
          } catch (error) {
            if (!(error instanceof FormulaError)) throw error;
            return fallback();
          }
        };
      }
      case 'ET':
      case 'OU':
        return () => {
          for (const value of values(args)) {
            if (truthy(value) === (name === 'OU')) return name === 'OU';
          }
          return name === 'ET';
        };
      case 'ARRONDI': {
        arity(2);
        const number = scalar(0);
        const places = scalar(1);
        return () => {
          const value = numeric(number());
          const decimals = numeric(places());
          if (!Number.isInteger(decimals) || Math.abs(decimals) > 15)
            throw new FormulaError('#VALEUR!');
          const factor = 10 ** decimals;
          if (!Number.isFinite(value * factor)) return value;
          return (
            (Math.sign(value) *
              Math.round(Number((Math.abs(value) * factor).toPrecision(15)))) /
            factor
          );
        };
      }
      case 'ABS': {
        arity(1);
        const number = scalar(0);
        return () => Math.abs(numeric(number()));
      }
      case 'CONCAT':
        return () => {
          let result = '';
          for (const value of values(args)) {
            result += valueText(value);
            if (result.length > 100_000) throw new FormulaError('#VALEUR!');
          }
          return result;
        };
      case 'NB.SI': {
        arity(2);
        const criteriaRange = range(0);
        const criteria = scalar(1);
        return () => {
          const criterion = criteria();
          let count = 0;
          let visited = 0;
          for (const { cell } of entries(criteriaRange)) {
            visited++;
            if (matches(lookup(cell), criterion)) count++;
          }
          return (
            count +
            (matches('', criterion) ? rangeSize(criteriaRange) - visited : 0)
          );
        };
      }
      case 'SOMME.SI': {
        arity(2, 3);
        const criteriaRange = range(0);
        const criteria = scalar(1);
        const sumRange = args.length === 2 ? criteriaRange : range(2);
        if (
          sumRange.bottom - sumRange.top !==
            criteriaRange.bottom - criteriaRange.top ||
          sumRange.right - sumRange.left !==
            criteriaRange.right - criteriaRange.left
        )
          throw new FormulaError('#RÉF!');
        return () => {
          const criterion = criteria();
          let total = 0;
          for (const { row, column, cell } of entries(sumRange)) {
            const value = lookup(cell);
            const number =
              typeof value === 'boolean' || value === ''
                ? NaN
                : toNumber(value);
            if (!Number.isFinite(number)) continue;
            const key = address(
              criteriaRange.top + row - sumRange.top,
              criteriaRange.left + column - sumRange.left
            );
            if (matches(lookup(key), criterion)) total += number;
          }
          if (!Number.isFinite(total)) throw new FormulaError('#VALEUR!');
          return total;
        };
      }
      default:
        return () => {
          let total = 0;
          let count = 0;
          let min = Infinity;
          let max = -Infinity;
          for (const value of values(args)) {
            if (value === '') continue;
            const number =
              name === 'NBVAL'
                ? 0
                : typeof value === 'boolean'
                  ? NaN
                  : toNumber(value);
            if (!Number.isFinite(number)) continue;
            total += number;
            count++;
            min = Math.min(min, number);
            max = Math.max(max, number);
          }
          if (name === 'NB' || name === 'NBVAL') return count;
          if (name === 'MIN') return count ? min : 0;
          if (name === 'MAX') return count ? max : 0;
          if (name === 'MOYENNE' && !count) throw new FormulaError('#DIV/0!');
          const result = name === 'SOMME' ? total : total / count;
          if (!Number.isFinite(result)) throw new FormulaError('#VALEUR!');
          return result;
        };
    }
  }

  function primary(): Expression {
    if (take('-')) {
      const right = primary();
      return () => -numeric(right());
    }
    if (take('+')) {
      const right = primary();
      return () => numeric(right());
    }
    if (take('(')) {
      const value = expression();
      required(')');
      return value;
    }
    const token = tokens[index++] ?? '';
    if (/^\d+(?:[.,]\d+)?$/.test(token)) return () => numeric(token);
    if (token.length > 1 && token.startsWith('"') && token.endsWith('"'))
      return () => token.slice(1, -1).replaceAll('""', '"');
    const name = formulaNames.get(token);
    if (name) return functionCall(name);
    if (/^[A-Z]+[0-9]+$/.test(token)) return () => lookup(token);
    const bool = logicalValue(token);
    if (bool !== undefined) return () => bool;
    throw new FormulaError('#FORMULE!');
  }

  function product(): Expression {
    let value = primary();
    while (tokens[index] === '*' || tokens[index] === '/') {
      const operator = tokens[index++];
      const left = value;
      const right = primary();
      value = () => {
        const a = numeric(left());
        const b = numeric(right());
        if (operator === '/' && b === 0) throw new FormulaError('#DIV/0!');
        const result = operator === '*' ? a * b : a / b;
        if (!Number.isFinite(result)) throw new FormulaError('#VALEUR!');
        return result;
      };
    }
    return value;
  }

  function sum(): Expression {
    let value = product();
    while (tokens[index] === '+' || tokens[index] === '-') {
      const operator = tokens[index++];
      const left = value;
      const right = product();
      value = () => {
        const a = numeric(left());
        const b = numeric(right());
        const result = operator === '+' ? a + b : a - b;
        if (!Number.isFinite(result)) throw new FormulaError('#VALEUR!');
        return result;
      };
    }
    return value;
  }

  function expression(): Expression {
    const left = sum();
    const operator = tokens[index];
    if (!['=', '<>', '<', '<=', '>', '>='].includes(operator)) return left;
    index++;
    const right = sum();
    return () => compare(left(), right(), operator);
  }

  const result = expression();
  if (index !== tokens.length) throw new FormulaError('#FORMULE!');
  return result();
}
