/** @vitest-environment happy-dom */

import { Framework } from '@toeverything/infra';
import { firstValueFrom, of } from 'rxjs';
import { describe, expect, it, vi } from 'vitest';

import { DocDatabaseBacklinksService } from './doc-database-backlinks';

function createCountingDocsService() {
  const opens = new Map<string, number>();
  const releases = new Map<string, number>();

  const open = (docId: string) => {
    opens.set(docId, (opens.get(docId) ?? 0) + 1);
    return {
      doc: {
        blockSuiteDoc: {
          ready: true,
          load: vi.fn(),
          getBlock: vi.fn().mockReturnValue(undefined),
        },
        addPriorityLoad: vi.fn().mockReturnValue(vi.fn()),
        waitForSyncReady: vi.fn().mockResolvedValue(undefined),
      },
      release: () => {
        releases.set(docId, (releases.get(docId) ?? 0) + 1);
      },
    };
  };

  return {
    opens,
    releases,
    service: {
      open,
    },
  };
}

describe('DocDatabaseBacklinksService', () => {
  it('releases every doc reference opened while loading a backlinked row', async () => {
    const docs = createCountingDocsService();
    const docsSearchService = {
      watchDatabasesTo: vi.fn().mockReturnValue(
        of([
          {
            docId: 'db-doc',
            rowId: 'row-1',
            databaseBlockId: 'db-block',
            databaseName: 'DB',
          },
        ])
      ),
    };
    const framework = new Framework();
    framework.service(
      DocDatabaseBacklinksService,
      () =>
        new DocDatabaseBacklinksService(
          docs.service as never,
          docsSearchService as never
        )
    );
    const service = framework.provider().get(DocDatabaseBacklinksService);

    const rows = await firstValueFrom(service.watchDbBacklinkRows$('doc'));
    expect(rows).toHaveLength(1);

    await firstValueFrom(rows[0].row$);
    await new Promise(resolve => setTimeout(resolve, 0));

    // watchDatabaseRow$ opens the doc once for the subscription and once in
    // ensureDocLoaded; every open must be matched by a release, otherwise
    // the pooled doc keeps a non-zero refcount and is never disposed.
    expect(docs.opens.get('db-doc')).toBe(2);
    expect(docs.releases.get('db-doc')).toBe(2);
  });
});
