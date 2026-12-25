import type { DocsService } from '@affine/core/modules/doc';
import { combineLatest, map, type Observable, of } from 'rxjs';

export function byLastModified(
  docs: DocsService,
  inventory?: Observable<{
    docs: Array<{ docId: string; timestamp: number }>;
  } | null>
) {
  return combineLatest([
    docs.allDocsUpdatedDate$(),
    docs.allDocsCreatedDate$(),
    inventory ?? of(null),
  ]).pipe(
    map(([updated, created, state]) => {
      const modified = new Map(created.map(doc => [doc.id, doc.createDate]));
      for (const { id, updatedDate } of updated) {
        if (updatedDate && Number.isFinite(updatedDate)) {
          modified.set(id, updatedDate);
        }
      }
      for (const { docId, timestamp } of state?.docs ?? []) {
        if (
          Number.isFinite(timestamp) &&
          timestamp > (modified.get(docId) ?? 0)
        ) {
          modified.set(docId, timestamp);
        }
      }
      return [...modified].sort(
        ([a, aTime], [b, bTime]) =>
          (bTime || 0) - (aTime || 0) || a.localeCompare(b)
      );
    })
  );
}

export function groupByLastModified(
  ids: readonly string[],
  modified: readonly [string, number][],
  groupByDate: boolean
) {
  const included = new Set(ids);
  const groups = new Map<string, string[]>();
  for (const [id, time] of modified) {
    if (!included.delete(id)) continue;
    const date = new Date(time);
    const key =
      groupByDate && time && Number.isFinite(date.valueOf())
        ? `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`
        : '';
    const items = groups.get(key) ?? [];
    items.push(id);
    groups.set(key, items);
  }
  if (included.size) {
    groups.set('', [...(groups.get('') ?? []), ...[...included].sort()]);
  }
  return [...groups].map(([key, items]) => ({ key, items }));
}

export function searchTitles(docs: DocsService, query: string) {
  const normalize = (value: string) =>
    value.normalize('NFKC').toLowerCase().trim();
  const needle = normalize(query);
  return combineLatest([docs.allDocTitle$(), docs.allNonTrashDocIds$()]).pipe(
    map(([titles, ids]) => {
      const visible = new Set(ids);
      return titles.flatMap(({ id: docId, title }) => {
        if (!visible.has(docId)) return [];
        const name = normalize(title);
        if (!name.includes(needle)) return [];
        return [
          {
            docId,
            score: name === needle ? 3 : name.startsWith(needle) ? 2 : 1,
          },
        ];
      });
    })
  );
}
