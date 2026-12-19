import { Framework } from '@toeverything/infra';
import { describe, expect, it, vi } from 'vitest';

import { DocRecordList } from '../entities/record-list';
import { DocsService } from './docs';

function createService(
  options: { waitForSyncReady?: () => Promise<void> } = {}
) {
  const released: string[] = [];
  const disposePriorityLoad = vi.fn();

  const createDoc = (id: string) => ({
    id,
    addPriorityLoad: () => disposePriorityLoad,
    waitForSyncReady: vi.fn(
      options.waitForSyncReady ?? (() => Promise.resolve())
    ),
    changeDocTitle: vi.fn(),
    getProperties: () => ({ id }),
    updateProperties: vi.fn(),
    record: { setMeta: vi.fn() },
    meta$: { value: { tags: [] } },
    title$: { value: id },
    blockSuiteDoc: { getBlocksByFlavour: () => [] },
  });

  const docs = new Map<string, ReturnType<typeof createDoc>>();
  const open = vi.fn((docId: string) => {
    let doc = docs.get(docId);
    if (!doc) {
      doc = createDoc(docId);
      docs.set(docId, doc);
    }
    return { doc, release: () => released.push(docId) };
  });

  const framework = new Framework();
  // DocsService creates a DocRecordList in a field initializer, and duplicate()
  // asks it whether the source doc is in the trash.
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

  return { service, released, disposePriorityLoad };
}

// waitForSyncReady() rejects when the doc's state stream ends before the doc
// reports as loaded, for example when it is removed while it is still loading.
const removedWhileLoading = () =>
  Promise.reject(new Error('doc was removed before it finished loading'));

describe('DocsService releases the docs it opens', () => {
  it('addLinkedDoc releases the doc when waiting for sync rejects', async () => {
    const { service, released, disposePriorityLoad } = createService({
      waitForSyncReady: removedWhileLoading,
    });

    await expect(service.addLinkedDoc('target', 'linked')).rejects.toThrow(
      'doc was removed'
    );

    expect(released).toEqual(['target']);
    expect(disposePriorityLoad).toHaveBeenCalledTimes(1);
  });

  it('changeDocTitle releases the doc when waiting for sync rejects', async () => {
    const { service, released, disposePriorityLoad } = createService({
      waitForSyncReady: removedWhileLoading,
    });

    await expect(service.changeDocTitle('doc', 'new title')).rejects.toThrow(
      'doc was removed'
    );

    expect(released).toEqual(['doc']);
    expect(disposePriorityLoad).toHaveBeenCalledTimes(1);
  });

  it('changeDocTitle releases the doc once on success', async () => {
    const { service, released, disposePriorityLoad } = createService();

    await service.changeDocTitle('doc', 'new title');

    expect(released).toEqual(['doc']);
    expect(disposePriorityLoad).toHaveBeenCalledTimes(1);
  });

  it('duplicate releases both docs when the source never becomes ready', async () => {
    const { service, released } = createService({
      waitForSyncReady: removedWhileLoading,
    });

    await expect(service.duplicate('source', 'target')).rejects.toThrow(
      'doc was removed'
    );

    expect(released.sort()).toEqual(['source', 'target']);
  });

  it('duplicateFromTemplate releases both docs when the source never becomes ready', async () => {
    const { service, released } = createService({
      waitForSyncReady: removedWhileLoading,
    });

    await expect(
      service.duplicateFromTemplate('source', 'target')
    ).rejects.toThrow('doc was removed');

    expect(released.sort()).toEqual(['source', 'target']);
  });
});
