import { Framework } from '@toeverything/infra';
import { describe, expect, it, vi } from 'vitest';

import { DocRecordList } from '../entities/record-list';
import { DocsService } from './docs';

type DocDouble = Record<string, unknown> & {
  addPriorityLoad: ReturnType<typeof vi.fn>;
  waitForSyncReady: ReturnType<typeof vi.fn>;
};

/**
 * Real DocsService methods with fake collaborators: `open` is replaced by a
 * stub that counts releases, so a test can assert that every reference a
 * method takes is given back, including when the method fails.
 */
function setup(options: { waitForSyncReady?: () => Promise<void> } = {}) {
  const released: string[] = [];
  const priorityDisposers: ReturnType<typeof vi.fn>[] = [];

  const makeDoc = (id: string): DocDouble => {
    const disposePriorityLoad = vi.fn();
    priorityDisposers.push(disposePriorityLoad);
    return {
      id,
      addPriorityLoad: vi.fn().mockReturnValue(disposePriorityLoad),
      waitForSyncReady: vi
        .fn()
        .mockImplementation(options.waitForSyncReady ?? (async () => {})),
      changeDocTitle: vi.fn(),
      getProperties: () => ({}),
      updateProperties: vi.fn(),
      meta$: { value: { tags: [] } },
      title$: { value: `title of ${id}` },
      record: { setMeta: vi.fn() },
      blockSuiteDoc: { getBlocksByFlavour: vi.fn().mockReturnValue([]) },
    };
  };

  const docs = new Map<string, DocDouble>();
  const open = vi.fn((docId: string) => {
    let doc = docs.get(docId);
    if (!doc) {
      doc = makeDoc(docId);
      docs.set(docId, doc);
    }
    return {
      doc,
      release: vi.fn(() => {
        released.push(docId);
      }),
    };
  });

  const framework = new Framework();
  // DocsService creates a DocRecordList in a field initializer; the fake only
  // needs to answer "is this doc in the trash?" for duplicate().
  framework.entity(
    DocRecordList,
    () =>
      ({
        doc$: () => ({ value: { trash$: { value: false } } }),
      }) as never
  );
  framework.service(
    DocsService,
    () => new DocsService({} as never, {} as never, [])
  );
  const service = framework.provider().get(DocsService);
  vi.spyOn(service, 'open').mockImplementation(open as never);

  const releasesOf = (docId: string) => released.filter(id => id === docId);
  return { service, open, released, releasesOf, priorityDisposers };
}

const syncNeverBecomesReady = async () => {
  throw new Error('doc was removed before it finished loading');
};

describe('DocsService releases the doc references it takes', () => {
  describe('addLinkedDoc', () => {
    it('releases the doc and the priority load when the doc never becomes ready', async () => {
      const { service, releasesOf, priorityDisposers } = setup({
        waitForSyncReady: syncNeverBecomesReady,
      });

      await expect(
        service.addLinkedDoc('target-doc', 'linked-doc')
      ).rejects.toThrow('doc was removed');

      // An unreleased reference keeps the pooled doc alive for the rest of
      // the session; an undisposed priority load keeps it fully loaded.
      expect(releasesOf('target-doc')).toHaveLength(1);
      expect(priorityDisposers[0]).toHaveBeenCalledTimes(1);
    });
  });

  describe('changeDocTitle', () => {
    it('releases the doc and the priority load when the doc never becomes ready', async () => {
      const { service, releasesOf, priorityDisposers } = setup({
        waitForSyncReady: syncNeverBecomesReady,
      });

      await expect(
        service.changeDocTitle('doc-1', 'new title')
      ).rejects.toThrow('doc was removed');

      expect(releasesOf('doc-1')).toHaveLength(1);
      expect(priorityDisposers[0]).toHaveBeenCalledTimes(1);
    });

    it('releases the doc when changing the title throws', async () => {
      const { service, open, released, releasesOf } = setup();
      open.mockReturnValueOnce({
        doc: {
          addPriorityLoad: vi.fn().mockReturnValue(vi.fn()),
          waitForSyncReady: vi.fn().mockResolvedValue(undefined),
          changeDocTitle: vi.fn().mockImplementation(() => {
            throw new Error('title update failed');
          }),
        },
        release: vi.fn(() => {
          released.push('doc-1');
        }),
      });

      await expect(
        service.changeDocTitle('doc-1', 'new title')
      ).rejects.toThrow('title update failed');

      expect(releasesOf('doc-1')).toHaveLength(1);
    });

    it('releases the doc once on success', async () => {
      const { service, releasesOf } = setup();

      await service.changeDocTitle('doc-1', 'new title');

      expect(releasesOf('doc-1')).toHaveLength(1);
    });
  });

  describe('duplicate', () => {
    it('releases both docs when the source doc never becomes ready', async () => {
      const { service, releasesOf } = setup({
        waitForSyncReady: syncNeverBecomesReady,
      });

      await expect(
        service.duplicate('source-doc', 'target-doc')
      ).rejects.toThrow('doc was removed');

      // The existing try/finally only starts after the source doc is ready,
      // so a failure while waiting used to leak both references.
      expect(releasesOf('source-doc')).toHaveLength(1);
      expect(releasesOf('target-doc')).toHaveLength(1);
    });
  });

  describe('duplicateFromTemplate', () => {
    it('releases both docs when the source doc never becomes ready', async () => {
      const { service, releasesOf } = setup({
        waitForSyncReady: syncNeverBecomesReady,
      });

      await expect(
        service.duplicateFromTemplate('source-doc', 'target-doc')
      ).rejects.toThrow('doc was removed');

      expect(releasesOf('source-doc')).toHaveLength(1);
      expect(releasesOf('target-doc')).toHaveLength(1);
    });
  });
});
