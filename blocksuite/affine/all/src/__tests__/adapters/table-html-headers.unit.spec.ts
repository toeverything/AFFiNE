import type { Element, ElementContent } from 'hast';
import { describe, expect, it } from 'vitest';

import {
  parseTableFromHtml,
  processTable,
} from '../../../../blocks/table/src/adapters/utils.js';

const element = (tagName: string, children: ElementContent[]): Element => ({
  type: 'element',
  tagName,
  properties: {},
  children,
});
const cell = (tagName: string, value: string) =>
  element(tagName, [{ type: 'text', value }]);
const importRows = (table: Element) => {
  const props = parseTableFromHtml(table, node => [
    {
      insert:
        node.type === 'element'
          ? node.children
              .map(child => (child.type === 'text' ? child.value : ''))
              .join('')
          : '',
    },
  ]);
  return processTable(props.columns, props.rows, props.cells).rows.map(row =>
    row.cells.map(cell => cell.value.delta.map(delta => delta.insert).join(''))
  );
};

describe('HTML table headers', () => {
  it('preserves row headers in body rows and mixed cells in the header', () => {
    const table = element('table', [
      element('thead', [
        element('tr', [cell('th', 'Name'), cell('td', 'Amount')]),
      ]),
      element('tbody', [
        element('tr', [cell('th', 'Total'), cell('td', '42')]),
      ]),
      element('tfoot', [
        element('tr', [cell('th', 'Footnote'), cell('td', 'End')]),
      ]),
    ]);
    expect(importRows(table)).toEqual([
      ['Name', 'Amount'],
      ['Total', '42'],
      ['Footnote', 'End'],
    ]);
  });

  it('keeps nested table cells out of the outer grid', () => {
    const nested = element('table', [
      element('tbody', [element('tr', [cell('td', 'nested')])]),
    ]);
    const table = element('table', [
      element('tbody', [
        element('tr', [element('td', [nested]), cell('td', 'outer')]),
      ]),
    ]);
    expect(importRows(table)).toEqual([['', 'outer']]);
  });
});
