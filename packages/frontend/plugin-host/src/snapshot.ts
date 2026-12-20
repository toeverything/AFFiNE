import type { TransformerMiddleware } from '@blocksuite/affine/store';
import * as Y from 'yjs';

import { copy, type Json } from './json';
import { identifier } from './manifest';

type Extra = { pluginData?: Record<string, Record<string, Json>> };

export function removeBlockData(doc: Y.Doc | null, id: string) {
  if (!doc) {
    return;
  }
  for (const key of doc.share.keys()) {
    if (key.startsWith('ext:')) {
      doc.getMap(key).delete(id);
    }
  }
}

export function snapshotMiddleware(source?: Y.Doc): TransformerMiddleware {
  return ({ slots, docCRUD }) => {
    let doc = source;
    const before = slots.beforeExport.subscribe(e => {
      if (e.type === 'page') {
        doc = e.page.spaceDoc;
      }
      // Export models are drafts without a store. A duplicated document or
      // template is a slice with no page event and no mounted clipboard.
      if (e.type === 'slice') {
        doc = source ?? docCRUD.get(e.slice.docId)?.spaceDoc;
      }
    });
    const save = slots.afterExport.subscribe(e => {
      if (e.type !== 'block' || !doc) {
        return;
      }
      const extra: NonNullable<Extra['pluginData']> = {};
      for (const key of doc.share.keys()) {
        if (
          !key.startsWith('ext:') ||
          !identifier.safeParse(key.slice(4)).success
        ) {
          continue;
        }
        const values = doc.getMap(key).get(e.model.id);
        if (values instanceof Y.Map) {
          extra[key] = copy(values.toJSON());
        }
      }
      if (Object.keys(extra).length) {
        (e.snapshot as Extra).pluginData = extra;
      }
    });
    const restore = slots.afterImport.subscribe(e => {
      if (e.type !== 'block') {
        return;
      }
      const data = (e.snapshot as Extra).pluginData;
      if (!data) {
        return;
      }
      for (const [key, values] of Object.entries(data)) {
        if (
          !key.startsWith('ext:') ||
          !identifier.safeParse(key.slice(4)).success ||
          !values ||
          typeof values !== 'object' ||
          Array.isArray(values)
        ) {
          continue;
        }
        const map = e.model.store.spaceDoc.getMap(key);
        map.set(e.model.id, new Y.Map(Object.entries(copy(values))));
      }
    });
    return () => {
      before.unsubscribe();
      save.unsubscribe();
      restore.unsubscribe();
    };
  };
}
