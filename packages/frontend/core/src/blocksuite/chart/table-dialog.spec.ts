// @vitest-environment happy-dom

import type { Store } from '@blocksuite/affine/store';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { openTableChartDialog } from './table-dialog';
import { chartSource, type TableChartOptions } from './table-source';

vi.unstubAllGlobals();
vi.mock('@blocksuite/affine/blocks/database', () => ({}));
vi.mock('@blocksuite/affine/blocks/table', () => ({}));
vi.mock('@blocksuite/affine/store', () => ({}));

afterEach(() => document.body.replaceChildren());

function databaseFixture() {
  const columns = [
    { id: 'cost', name: 'Cost', data: {}, type: 'number' },
    { id: 'title', name: 'Project', data: {}, type: 'title' },
  ];
  const database = {
    id: 'projects',
    flavour: 'affine:database',
    children: [],
    props: { columns, cells: {}, title: 'Projects' },
  };
  const store = {
    getModelsByFlavour: () => [database],
    getModelById: (id: string) => (id === database.id ? database : undefined),
    readonly: false,
  } as unknown as Store;
  return { store, columns };
}

describe('restoring database chart settings', () => {
  it('uses the renamed title column exactly once', () => {
    const { store } = databaseFixture();
    expect(chartSource(store, 'projects', false)?.columns).toEqual([
      { id: 'cost', label: 'Cost' },
      { id: 'title', label: 'Project' },
    ]);
  });

  it.each(['source', 'measure', 'filter'])(
    'requires an explicit replacement for a missing %s',
    missing => {
      const { store } = databaseFixture();
      const initial: TableChartOptions = {
        sourceId: missing === 'source' ? 'deleted' : 'projects',
        title: 'Cost',
        type: 'bar',
        header: false,
        category: 'title',
        aggregation: 'sum',
        measure: missing === 'measure' ? 'deleted' : 'cost',
        data: {
          filters:
            missing === 'filter'
              ? [{ field: 'deleted', op: 'filled', value: '' }]
              : [],
        },
      };
      const save = vi.fn();
      openTableChartDialog(store, save, initial);
      const form = document.querySelector<HTMLFormElement>('dialog form')!;
      const select = form.querySelector<HTMLOptionElement>(
        'option[value=deleted]'
      )!.parentElement as HTMLSelectElement;
      expect(select.value).toBe('deleted');
      form.dispatchEvent(new Event('submit', { cancelable: true }));
      expect(save).not.toHaveBeenCalled();
      select.value = missing === 'source' ? 'projects' : 'cost';
      select.dispatchEvent(new Event('change'));
      form.dispatchEvent(new Event('submit', { cancelable: true }));
      expect(save).toHaveBeenCalledOnce();
      expect(save.mock.calls[0][0]).toMatchObject({
        sourceId: 'projects',
        measure: 'cost',
      });
    }
  );
});
