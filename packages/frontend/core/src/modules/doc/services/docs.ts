import { DebugLogger } from '@affine/debug';
import { Unreachable } from '@affine/env/constant';
import { replaceIdMiddleware } from '@blocksuite/affine/shared/adapters';
import type { AffineTextAttributes } from '@blocksuite/affine/shared/types';
import type { DeltaInsert } from '@blocksuite/affine/store';
import { Slice, Text, Transformer } from '@blocksuite/affine/store';
import { ObjectPool, Service } from '@toeverything/infra';
import { combineLatest, map } from 'rxjs';

import { initDocFromProps } from '../../../blocksuite/initialization';
import { sheetMap } from '../../../components/spreadsheet/model';
import { getAFFiNEWorkspaceSchema } from '../../workspace/global-schema';
import type { Doc } from '../entities/doc';
import { DocRecordList } from '../entities/record-list';
import { DocCreated, DocInitialized } from '../events';
import type { DocCreateMiddleware } from '../providers/doc-create-middleware';
import { DocScope } from '../scopes/doc';
import type { DocPropertiesStore } from '../stores/doc-properties';
import type { DocsStore } from '../stores/docs';
import type { DocCreateOptions } from '../types';
import { DocService } from './doc';
import { getDuplicatedDocTitle } from './duplicate-title';

const logger = new DebugLogger('DocsService');

export class DocsService extends Service {
  list = this.framework.createEntity(DocRecordList);

  pool = new ObjectPool<string, Doc>({
    onDelete(obj) {
      obj.scope.dispose();
    },
  });

  /**
   * Get all property values of a property, used for search
   *
   * Results may include docs in trash or deleted docs
   * Legacy property data such as old `journal` will not be included in the values
   */
  propertyValues$(propertyKey: string) {
    return combineLatest([
      this.store.watchDocIds(),
      this.docPropertiesStore.watchPropertyAllValues(propertyKey),
    ]).pipe(
      map(([docIds, propertyValues]) => {
        const result = new Map<string, string | undefined>();
        for (const docId of docIds) {
          result.set(docId, propertyValues.get(docId));
        }
        return result;
      })
    );
  }

  /**
   * used for search
   */
  allDocsCreatedDate$() {
    return this.store.watchAllDocCreateDate();
  }

  /**
   * used for search
   */
  allDocsUpdatedDate$() {
    return this.store.watchAllDocUpdatedDate();
  }

  allDocsTagIds$() {
    return this.store.watchAllDocTagIds();
  }

  allDocIds$() {
    return this.store.watchDocIds();
  }

  allNonTrashDocIds$() {
    return this.store.watchNonTrashDocIds();
  }

  allTrashDocIds$() {
    return this.store.watchTrashDocIds();
  }

  allDocTitle$() {
    return this.store.watchAllDocTitle();
  }

  constructor(
    private readonly store: DocsStore,
    private readonly docPropertiesStore: DocPropertiesStore,
    private readonly docCreateMiddlewares: DocCreateMiddleware[]
  ) {
    super();
  }

  loaded(docId: string) {
    const exists = this.pool.get(docId);
    if (exists) {
      return { doc: exists.obj, release: exists.release };
    }
    return null;
  }

  open(docId: string) {
    const docRecord = this.list.doc$(docId).value;
    if (!docRecord) {
      throw new Error('Doc record not found');
    }
    const blockSuiteDoc = this.store.getBlockSuiteDoc(docId);
    if (!blockSuiteDoc) {
      throw new Error('Doc not found');
    }

    const exists = this.pool.get(docId);
    if (exists) {
      return { doc: exists.obj, release: exists.release };
    }

    const docScope = this.framework.createScope(DocScope, {
      docId,
      blockSuiteDoc,
      record: docRecord,
    });

    try {
      blockSuiteDoc.load();
    } catch (e) {
      logger.error('Failed to load doc', {
        docId,
        error: e,
      });
    }

    const doc = docScope.get(DocService).doc;

    doc.scope.emitEvent(DocInitialized, doc);

    const { obj, release } = this.pool.put(docId, doc);

    return { doc: obj, release };
  }

  createDoc(options: DocCreateOptions = {}) {
    for (const middleware of this.docCreateMiddlewares) {
      options = middleware.beforeCreate
        ? middleware.beforeCreate(options)
        : options;
    }
    const id = this.store.createDoc(options.id);
    const docStore = this.store.getBlockSuiteDoc(id);
    if (!docStore) {
      throw new Error('Failed to create doc');
    }
    if (options.skipInit !== true) {
      initDocFromProps(docStore, options.docProps, options);
    }
    const docRecord = this.list.doc$(id).value;
    if (!docRecord) {
      throw new Unreachable();
    }
    if (options.primaryMode) {
      docRecord.setPrimaryMode(options.primaryMode);
    }
    if (options.isTemplate) {
      docRecord.setProperty('isTemplate', true);
    }
    for (const middleware of this.docCreateMiddlewares) {
      middleware.afterCreate?.(docRecord, options);
    }
    docRecord.setCreatedAt(Date.now());
    docRecord.setUpdatedAt(Date.now());
    this.eventBus.emit(DocCreated, {
      doc: docRecord,
      docCreateOptions: options,
    });
    return docRecord;
  }

  getCustomPropertyById(docId: string, propertyId: string) {
    return this.docPropertiesStore.getDocProperties(docId)?.[
      'custom:' + propertyId
    ] as string | undefined;
  }

  setCustomPropertyById(docId: string, propertyId: string, value: string) {
    return this.docPropertiesStore.updateDocProperties(docId, {
      ['custom:' + propertyId]: value,
    });
  }

  async addLinkedDoc(targetDocId: string, linkedDocId: string) {
    const { doc, release } = this.open(targetDocId);
    const disposePriorityLoad = doc.addPriorityLoad(10);
    await doc.waitForSyncReady();
    disposePriorityLoad();
    const text = new Text([
      {
        insert: ' ',
        attributes: {
          reference: {
            type: 'LinkedPage',
            pageId: linkedDocId,
          },
        },
      },
    ] as DeltaInsert<AffineTextAttributes>[]);
    const [frame] = doc.blockSuiteDoc.getBlocksByFlavour('affine:note');
    frame &&
      doc.blockSuiteDoc.addBlock(
        'affine:paragraph' as never, // TODO(eyhn): fix type
        { text },
        frame.id
      );
    release();
  }

  async changeDocTitle(docId: string, newTitle: string) {
    const { doc, release } = this.open(docId);
    const disposePriorityLoad = doc.addPriorityLoad(10);
    await doc.waitForSyncReady();
    disposePriorityLoad();
    doc.changeDocTitle(newTitle);
    release();
  }

  private async copyContents(source: Doc, target: Doc) {
    await Promise.all([source.waitForSyncReady(), target.waitForSyncReady()]);
    const from = source.blockSuiteDoc;
    const to = target.blockSuiteDoc;
    if (!from.root || !to.root) throw new Error('Document root missing');
    const collection = this.store.getBlocksuiteCollection();
    using transformer = new Transformer({
      schema: getAFFiNEWorkspaceSchema(),
      blobCRUD: collection.blobSync,
      docCRUD: {
        create: id => {
          this.createDoc({ id });
          const store = collection.getDoc(id)?.getStore({ id });
          if (!store) throw new Error('Failed to create doc');
          return store;
        },
        get: id => collection.getDoc(id)?.getStore({ id }) ?? null,
        delete: id => collection.removeDoc(id),
      },
      middlewares: [replaceIdMiddleware(collection.idGenerator)],
    });
    const snapshot = transformer.sliceToSnapshot(
      Slice.fromModels(from, [...from.root.children])
    );
    if (!snapshot) throw new Error('Failed to serialize document');
    const cells = [...sheetMap({ doc: source })];
    const previous = [...to.root.children];
    const copy = await transformer.snapshotToSlice(snapshot, to, to.root.id);
    // Import remaps the snapshot IDs. Remove only blocks from this attempt on failure.
    if (!copy || copy.data.content.length !== snapshot.content.length) {
      to.transact(() => {
        for (const { id } of snapshot.content) {
          const block = to.getModelById(id);
          if (block && !previous.includes(block)) to.deleteBlock(block);
        }
      });
      throw new Error('Failed to import document');
    }
    to.transact(() => {
      previous.forEach(block => to.deleteBlock(block));
      const targetSheet = sheetMap({ doc: target });
      targetSheet.clear();
      for (const [key, value] of cells) targetSheet.set(key, value);
    });
  }

  async duplicate(sourceDocId: string, targetDocId?: string) {
    return this.duplicateDocument(sourceDocId, targetDocId, false);
  }

  /**
   * Duplicate a doc from template
   * @param sourceDocId - the id of the source doc to be duplicated
   * @param targetDocId - the id of the target doc to be duplicated, if not provided, a new doc will be created
   * @returns the id of the new doc
   */
  async duplicateFromTemplate(sourceDocId: string, targetDocId?: string) {
    return this.duplicateDocument(sourceDocId, targetDocId, true);
  }

  private async duplicateDocument(
    sourceDocId: string,
    existingTargetId: string | undefined,
    fromTemplate: boolean
  ) {
    const targetDocId = existingTargetId ?? this.createDoc().id;
    if (this.list.doc$(sourceDocId).value?.trash$.value) return targetDocId;
    if (sourceDocId === targetDocId) return targetDocId;
    const source = this.open(sourceDocId);
    const target = this.open(targetDocId);
    try {
      await this.copyContents(source.doc, target.doc);
      if (!fromTemplate) {
        target.doc.record.setMeta({ tags: source.doc.meta$.value.tags });
        target.doc.changeDocTitle(
          getDuplicatedDocTitle(source.doc.title$.value)
        );
      }
      const properties = source.doc.getProperties();
      for (const key of ['id', 'isTemplate', 'journal']) delete properties[key];
      target.doc.updateProperties(properties);
      return targetDocId;
    } catch (error) {
      logger.error('Failed to duplicate doc', {
        sourceDocId,
        targetDocId,
        error,
      });
      if (!existingTargetId) await target.doc.moveToTrash();
      throw error;
    } finally {
      source.release();
      target.release();
    }
  }
}
