import {
  HtmlAdapter,
  MarkdownAdapter,
  PlainTextAdapter,
} from '@blocksuite/affine-shared/adapters';
import type { BlockSnapshot } from '@blocksuite/store';
import { describe, expect, test } from 'vitest';

import { createJob } from '../utils/create-job.js';
import { getProvider } from '../utils/get-provider.js';

const provider = getProvider();

const deltaText = (insert: string) => ({
  '$blocksuite:internal:text$': true,
  delta: insert ? [{ insert }] : [],
});

const databaseSnapshot = (
  cells: Record<string, Record<string, unknown>>
): BlockSnapshot => ({
  type: 'block',
  id: 'db',
  flavour: 'affine:database',
  props: {
    columns: [
      { id: 'col-title', type: 'title', name: 'Title', data: {} },
      { id: 'col-link', type: 'link', name: 'Link', data: {} },
      { id: 'col-text', type: 'rich-text', name: 'Text', data: {} },
      { id: 'col-date', type: 'date', name: 'Date', data: {} },
      {
        id: 'col-select',
        type: 'select',
        name: 'Select',
        data: {
          options: [
            { id: 'opt-1', value: 'Open', color: 'var(--affine-tag-white)' },
          ],
        },
      },
      {
        id: 'col-multi',
        type: 'multi-select',
        name: 'Tags',
        data: {
          options: [
            { id: 'tag-1', value: 'Alpha', color: 'var(--affine-tag-teal)' },
          ],
        },
      },
      {
        id: 'col-number',
        type: 'number',
        name: 'Count',
        data: { decimal: 0 },
      },
      { id: 'col-progress', type: 'progress', name: 'Progress', data: {} },
      { id: 'col-check', type: 'checkbox', name: 'Done', data: {} },
    ],
    cells,
  },
  children: [
    {
      type: 'block',
      id: 'row-1',
      flavour: 'affine:paragraph',
      props: { type: 'text', text: deltaText('Filled') },
      children: [],
    },
    {
      type: 'block',
      id: 'row-2',
      flavour: 'affine:paragraph',
      props: { type: 'text', text: deltaText('Empty') },
      children: [],
    },
  ],
});

const filledRowCells = {
  'col-link': { columnId: 'col-link', value: 'https://example.com' },
  'col-text': { columnId: 'col-text', value: deltaText('Note') },
  'col-date': { columnId: 'col-date', value: 1702598400000 },
  'col-select': { columnId: 'col-select', value: 'opt-1' },
  'col-multi': { columnId: 'col-multi', value: ['tag-1'] },
  'col-number': { columnId: 'col-number', value: 42 },
  'col-progress': { columnId: 'col-progress', value: 50 },
  'col-check': { columnId: 'col-check', value: true },
};

const expectedSnapshot = databaseSnapshot({
  'row-1': filledRowCells,
});

const emptyCellCases: Array<{
  label: string;
  emptyRowCells: Record<string, unknown>;
}> = [
  {
    label: 'missing value property',
    emptyRowCells: {
      'col-link': { columnId: 'col-link' },
      'col-text': { columnId: 'col-text' },
      'col-date': { columnId: 'col-date' },
      'col-select': { columnId: 'col-select' },
      'col-multi': { columnId: 'col-multi' },
      'col-number': { columnId: 'col-number' },
      'col-progress': { columnId: 'col-progress' },
      'col-check': { columnId: 'col-check' },
    },
  },
  {
    label: 'undefined value',
    emptyRowCells: {
      'col-link': { columnId: 'col-link', value: undefined },
      'col-text': { columnId: 'col-text', value: undefined },
      'col-date': { columnId: 'col-date', value: undefined },
      'col-select': { columnId: 'col-select', value: undefined },
      'col-multi': { columnId: 'col-multi', value: undefined },
      'col-number': { columnId: 'col-number', value: undefined },
      'col-progress': { columnId: 'col-progress', value: undefined },
      'col-check': { columnId: 'col-check', value: undefined },
    },
  },
  {
    label: 'null value',
    emptyRowCells: {
      'col-link': { columnId: 'col-link', value: null },
      'col-text': { columnId: 'col-text', value: null },
      'col-date': { columnId: 'col-date', value: null },
      'col-select': { columnId: 'col-select', value: null },
      'col-multi': { columnId: 'col-multi', value: null },
      'col-number': { columnId: 'col-number', value: null },
      'col-progress': { columnId: 'col-progress', value: null },
      'col-check': { columnId: 'col-check', value: null },
    },
  },
];

describe('database empty cells', () => {
  test.each([
    { name: 'html', Adapter: HtmlAdapter },
    { name: 'markdown', Adapter: MarkdownAdapter },
    { name: 'plain text', Adapter: PlainTextAdapter },
  ])(
    'export to $name matches absent cells when cell values are empty',
    async ({ Adapter }) => {
      const adapter = new Adapter(createJob(), provider);
      const expected = await adapter.fromBlockSnapshot({
        snapshot: expectedSnapshot,
      });

      for (const { emptyRowCells } of emptyCellCases) {
        const target = await adapter.fromBlockSnapshot({
          snapshot: databaseSnapshot({
            'row-1': filledRowCells,
            'row-2': emptyRowCells,
          }),
        });

        expect(target.file).toContain('https://example.com');
        expect(target.file).toBe(expected.file);
      }
    }
  );

  test.each([
    { name: 'html', Adapter: HtmlAdapter },
    { name: 'markdown', Adapter: MarkdownAdapter },
    { name: 'plain text', Adapter: PlainTextAdapter },
  ])(
    'export to $name preserves falsy primitive values like 0 and false',
    async ({ Adapter }) => {
      const adapter = new Adapter(createJob(), provider);
      const target = await adapter.fromBlockSnapshot({
        snapshot: databaseSnapshot({
          'row-1': filledRowCells,
          'row-2': {
            'col-number': { columnId: 'col-number', value: 0 },
            'col-progress': { columnId: 'col-progress', value: 0 },
            'col-check': { columnId: 'col-check', value: false },
          },
        }),
      });

      expect(target.file).toContain('False');
      expect(target.file).toContain('0');
    }
  );
});
