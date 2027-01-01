import { Framework, LiveData } from '@toeverything/infra';
import { of } from 'rxjs';
import { describe, expect, test } from 'vitest';

import type { DocsService } from '../../doc';
import type { TagService } from '../../tag';
import { TagsFilterProvider } from '../impls/filters/tags';

function watchRule(method: string, value: string) {
  const tags$ = new LiveData<Record<string, string[]>>({
    work: ['doc1', 'doc2'],
    home: ['doc2'],
  });
  const tagService = {
    tagList: {
      tagByTagId$: (id: string) =>
        tags$.map(tags =>
          tags[id] ? { pageIds$: new LiveData(tags[id]) } : undefined
        ),
    },
  } as unknown as TagService;
  const docsService = {
    allDocIds$: () => of(['doc1', 'doc2', 'doc3']),
  } as unknown as DocsService;

  const framework = new Framework();
  framework.service(
    TagsFilterProvider,
    () => new TagsFilterProvider(tagService, docsService)
  );

  let result: string[] | undefined;
  framework
    .provider()
    .get(TagsFilterProvider)
    .filter$({ type: 'system', key: 'tags', method, value })
    .subscribe(docs => {
      result = [...docs];
    });

  return {
    result: () => result,
    deleteTag: (id: string) => {
      const { [id]: _, ...rest } = tags$.value;
      tags$.next(rest);
    },
  };
}

describe('tags rules', () => {
  test.each([
    ['include-all', ['doc1', 'doc2'], []],
    ['include-any-of', ['doc1', 'doc2'], []],
    ['not-include-all', ['doc3'], ['doc1', 'doc2', 'doc3']],
    ['not-include-any-of', ['doc3'], ['doc1', 'doc2', 'doc3']],
  ])('%s is updated when its only tag is deleted', (method, before, after) => {
    const rule = watchRule(method, 'work');
    expect(rule.result()).toEqual(before);

    rule.deleteTag('work');
    expect(rule.result()).toEqual(after);
  });

  test.each([
    ['include-all', []],
    ['include-any-of', []],
    ['not-include-all', ['doc1', 'doc2', 'doc3']],
    ['not-include-any-of', ['doc1', 'doc2', 'doc3']],
  ])('%s has a result when none of its tags exists', (method, expected) => {
    expect(watchRule(method, 'gone,lost').result()).toEqual(expected);
  });

  test('deleted tags are ignored while another tag of the rule exists', () => {
    const rule = watchRule('include-all', 'work,home');
    expect(rule.result()).toEqual(['doc2']);

    rule.deleteTag('home');
    expect(rule.result()).toEqual(['doc1', 'doc2']);
  });
});
