/** @vitest-environment happy-dom */

import { Framework } from '@toeverything/infra';
import { describe, expect, test, vi } from 'vitest';

import { SearchMenuService } from './index';

describe('SearchMenuService', () => {
  test('finds tags by name', () => {
    const tags = [
      { id: 'design', name: 'Design review', color: 'red' },
      { id: 'sales', name: 'Sales', color: 'blue' },
    ];
    const framework = new Framework();
    framework.service(
      SearchMenuService,
      () =>
        new SearchMenuService(
          {} as never,
          {} as never,
          {} as never,
          {} as never,
          { tagList: { tagMetas$: { value: tags } } } as never,
          {} as never
        )
    );
    const service = framework.provider().get(SearchMenuService);
    const search = (query: string) =>
      service.getTagMenuGroup(query, vi.fn(), new AbortController().signal)
        .items;

    expect(search('')).toMatchObject([{ key: 'design' }, { key: 'sales' }]);
    expect(search('review')).toMatchObject([{ key: 'design' }]);
    expect(search('marketing')).toEqual([]);
  });
});
