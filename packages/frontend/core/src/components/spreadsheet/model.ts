import type { Editor } from '@affine/core/modules/editor';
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

// The default view belongs to the document. Selection and scroll position
// belong to each editor, so two open tabs can show different parts of a sheet.
const openModes = new WeakMap<SpreadsheetEditor, boolean>();
const sheetLocations = new WeakMap<SpreadsheetEditor, string>();
const subscriptions = new WeakMap<SpreadsheetEditor, Set<() => void>>();

// Cell addresses, formatting and chart definitions share this document map.
// Only keys accepted by coordinates() represent cells.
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

export function setDefaultDocumentMode(
  editor: Editor,
  mode: 'page' | 'edgeless'
) {
  setSheetOpen(editor, false);
  sheetMap(editor).delete(defaultViewKey);
  editor.setMode(mode);
  editor.doc.setPrimaryMode(mode);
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
  // Escaped quotes occur in pairs, so only an odd count is inside a string.
  if ((left.match(/"/g)?.length ?? 0) % 2) return [];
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

// Quoted CSV fields can still be interpreted as formulas by spreadsheet apps.
// Preserve signed numeric values, including localized decimals and exponents.
export function needsTextEscape(value: string) {
  if (/^[+-](?:\d+(?:[.,]\d*)?|[.,]\d+)(?:[eE][+-]?\d+)?$/.test(value))
    return false;
  return /^'*(?:[\t\r\n]|\s*[=+@＝＋－＠-])/.test(value);
}

type Value = string | number | boolean;

class FormulaError extends Error {}

// Cycles and exhausted budgets depend on the current evaluation path.
// IFERROR must not turn them into a cached, order-dependent value.
class EvaluationStopped extends FormulaError {}

type CellPosition = NonNullable<ReturnType<typeof coordinates>>;
type PopulatedCell = CellPosition & { cell: string };

export function calculateSheet(map: SheetMap) {
  return sheetCalculator(
    cell => map.get(cell),
    () => map.keys()
  );
}

function indexPopulatedCells(keys: Iterable<string>): PopulatedCell[] {
  const cells: PopulatedCell[] = [];
  for (const cell of keys) {
    const position = coordinates(cell);
    if (position) cells.push({ ...position, cell });
  }
  // Range scans need the same row order as the grid, even after remote edits.
  return cells.sort((a, b) => a.row - b.row || a.column - b.column);
}

/** Reuse results within one refresh. Create a new calculator after a sheet edit. */
export function sheetCalculator(
  read: (cell: string) => string | undefined,
  populatedKeys?: () => Iterable<string>
) {
  let populated: PopulatedCell[] | undefined;
  const getPopulated = populatedKeys
    ? () => (populated ??= indexPopulatedCells(populatedKeys()))
    : undefined;

  const cache = new Map<string, Value | FormulaError>();
  let remainingReads = 0;
  function countRead() {
    if (--remainingReads < 0) throw new EvaluationStopped('#FORMULE!');
  }
  // Only a reference back into the current chain is a cycle. Other formulas
  // can safely depend on a cell that has already finished evaluating.
  const path = new Set<string>();

  const lookup = (cell: string): Value => {
    if (!coordinates(cell)) throw new FormulaError('#RÉF!');
    countRead();
    if (path.has(cell)) throw new EvaluationStopped('#CYCLE!');
    if (path.size >= 128) throw new EvaluationStopped('#FORMULE!');
    const cached = cache.get(cell);
    if (cached instanceof FormulaError) throw cached;
    if (cached !== undefined) return cached;
    const raw = read(cell) ?? '';
    // A leading apostrophe protects literal text imported from CSV.
    if (raw.startsWith("'") && needsTextEscape(raw.slice(1)))
      return raw.slice(1);
    if (!raw.startsWith('=')) return raw;

    path.add(cell);
    try {
      const result = evaluate(raw.slice(1), lookup, countRead, getPopulated);
      cache.set(cell, result);
      return result;
    } catch (error) {
      if (
        error instanceof FormulaError &&
        !(error instanceof EvaluationStopped)
      )
        cache.set(cell, error);
      throw error;
    } finally {
      path.delete(cell);
    }
  };

  return (cell: string): string => {
    try {
      // All references and range scans in this read share a single budget.
      remainingReads = 4_000_000;
      return valueText(lookup(cell));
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
  const leftValue = logicalValue(left) ?? left;
  const rightValue = logicalValue(right) ?? right;
  const leftNumber = cellNumber(leftValue);
  const rightNumber = cellNumber(rightValue);
  const order =
    leftNumber !== undefined && rightNumber !== undefined
      ? Math.sign(leftNumber - rightNumber)
      : textOrder.compare(String(leftValue), String(rightValue));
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
  if (typeof criterion !== 'string') return compare(value, criterion, '=');
  const operator = /^(<=|>=|<>|=|<|>)/.exec(criterion)?.[0];
  if (!operator) return compare(value, criterion, '=');

  const expected = criterion.slice(operator.length);
  // A numeric threshold such as ">2" must not match text by alphabetical order.
  const ordered = operator !== '=' && operator !== '<>';
  if (ordered && expected.trim()) {
    const expectsBoolean = logicalValue(expected) !== undefined;
    const isBoolean = logicalValue(value) !== undefined;
    if (expectsBoolean && !isBoolean) return false;

    const expectsNumber =
      !expectsBoolean && Number.isFinite(toNumber(expected));
    if (
      expectsNumber &&
      (isBoolean || !String(value).trim() || !Number.isFinite(toNumber(value)))
    ) {
      return false;
    }
  }
  return compare(value, expected, operator);
}

function cellNumber(value: Value) {
  if (typeof value === 'boolean' || value === '') return undefined;
  const number = toNumber(value);
  return Number.isFinite(number) ? number : undefined;
}

function aggregateValues(name: FormulaName, values: Iterable<Value>) {
  let total = 0;
  let count = 0;
  let min = Infinity;
  let max = -Infinity;
  for (const value of values) {
    // COUNTA includes text and boolean results. COUNT only includes numbers.
    if (name === 'NBVAL') {
      if (value !== '') count++;
      continue;
    }
    const number = cellNumber(value);
    if (number === undefined) continue;
    total += number;
    count++;
    min = Math.min(min, number);
    max = Math.max(max, number);
  }
  switch (name) {
    case 'NB':
    case 'NBVAL':
      return count;
    case 'MIN':
      return count ? min : 0;
    case 'MAX':
      return count ? max : 0;
    case 'MOYENNE':
      if (!count) throw new FormulaError('#DIV/0!');
      return numeric(total / count);
    case 'SOMME':
      return numeric(total);
    default:
      throw new FormulaError('#FORMULE!');
  }
}

// Parse expressions into functions so IF and IFERROR can skip unused branches.
// Evaluating every argument up front would turn IF(FALSE;1/0;0) into an error.
function evaluate(
  formula: string,
  lookup: (cell: string) => Value,
  countRead: () => void,
  getPopulated?: () => PopulatedCell[]
): Value {
  if (formula.length > 1024) throw new FormulaError('#FORMULE!');
  const tokens =
    formula
      .match(/"(?:[^"]|"")*"|[a-z][a-z0-9.]*|\d+(?:[.,]\d+)?|<=|>=|<>|[^\s]/gi)
      ?.map(token => (token.startsWith('"') ? token : token.toUpperCase())) ??
    [];
  let index = 0;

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

  function* entries(range: CellRange) {
    const { top, bottom, left, right } = range;
    const size = rangeSize(range);
    // A reference can span a million rows. Scan stored cells for large
    // ranges and stop as soon as the sorted index passes the bottom edge.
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

  function* values(args: Argument[], includeBlanks = false) {
    for (const arg of args) {
      if (typeof arg === 'function') {
        yield arg();
        continue;
      }
      // AND short-circuits on the first blank. Represent each gap once,
      // in row order, even when the range spans millions of empty cells.
      let next = 0;
      for (const { cell, row, column } of entries(arg)) {
        if (includeBlanks) {
          const offset =
            (row - arg.top) * (arg.right - arg.left + 1) + column - arg.left;
          if (offset > next) yield '';
          next = offset + 1;
        }
        yield lookup(cell);
      }
      if (includeBlanks && next < rangeSize(arg)) yield '';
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
            if (
              !(error instanceof FormulaError) ||
              error instanceof EvaluationStopped
            )
              throw error;
            return fallback();
          }
        };
      }
      case 'ET':
      case 'OU':
        return () => {
          for (const value of values(args, name === 'ET')) {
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
          // Sparse iteration skips empty cells. COUNTIF must still include
          // those addresses when the criterion matches an empty string.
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
            // SUMIF pairs cells by position even when the ranges start on different rows.
            const key = address(
              criteriaRange.top + row - sumRange.top,
              criteriaRange.left + column - sumRange.left
            );
            if (matches(lookup(key), criterion))
              total += cellNumber(lookup(cell)) ?? 0;
          }
          if (!Number.isFinite(total)) throw new FormulaError('#VALEUR!');
          return total;
        };
      }
      default:
        return () => aggregateValues(name, values(args));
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
