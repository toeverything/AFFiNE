import {
  applyUpdate,
  Array as YArray,
  Doc,
  encodeStateAsUpdate,
  encodeStateVector,
  Map as YMap,
} from 'yjs';

import { DocReader, DocWriter } from '../../../core/doc';
import { PgWorkspaceDocStorageAdapter } from '../../../core/doc/adapters/workspace';
import { Mockers } from '../../mocks';
import { app, e2e } from '../test';

e2e(
  'a sheet chart stays linked when two clients sync and a third reopens the note',
  async t => {
    const owner = await app.signup();
    const workspace = await app.create(Mockers.Workspace, {
      owner: { id: owner.id },
    });
    const reader = app.get(DocReader);
    const storage = app.get(PgWorkspaceDocStorageAdapter);
    const { docId } = await app
      .get(DocWriter)
      .createDoc(workspace.id, 'Ventes', 'Janvier', owner.id);
    const open = async () => {
      const snapshot = await reader.getDoc(workspace.id, docId);
      if (!snapshot) throw new Error('Missing document');
      const doc = new Doc({ guid: docId });
      applyUpdate(doc, snapshot.bin);
      t.teardown(() => doc.destroy());
      return doc;
    };
    const save = (update: Uint8Array) =>
      storage.pushDocUpdates(workspace.id, docId, [update], owner.id);

    const first = await open();
    const initial = encodeStateVector(first);
    const sheet = first.getMap<string>('affine:spreadsheet');
    const blocks = first.getMap<YMap<unknown>>('blocks');
    const note = [...blocks.values()].find(
      block => block.get('sys:flavour') === 'affine:note'
    )!;
    const chart = new YMap<unknown>();
    const chartKey = 'chart:ventes';
    first.transact(() => {
      sheet.set('A2', 'Janvier');
      sheet.set('B2', '12');
      sheet.set('B3', '=SOMME(B2;1)');
      sheet.set(
        chartKey,
        JSON.stringify({
          kind: 'range',
          options: {
            title: 'Ventes',
            type: 'bar',
            labels: 'A2:A3',
            values: 'B2:B3',
          },
        })
      );
      chart.set('sys:id', 'ventes-note');
      chart.set('sys:version', 1);
      chart.set('sys:flavour', 'affine:chart');
      chart.set('sys:children', new YArray());
      chart.set('prop:sheetChart', chartKey);
      blocks.set('ventes-note', chart);
      (note.get('sys:children') as YArray<string>).push(['ventes-note']);
    });
    await save(encodeStateAsUpdate(first, initial));
    const second = await open();
    const common = encodeStateVector(second);
    sheet.set('B2', '24');
    second.getMap('affine:spreadsheet').set('A3', 'Février');
    await save(encodeStateAsUpdate(second, common));
    await save(encodeStateAsUpdate(first, common));

    const reopened = await open();
    const data = reopened.getMap<string>('affine:spreadsheet');
    const linked = reopened.getMap<YMap<unknown>>('blocks').get('ventes-note')!;
    t.is(linked.get('prop:sheetChart'), chartKey);
    t.is(JSON.parse(data.get(chartKey)!).options.values, 'B2:B3');
    t.is(data.get('B2'), '24');
    t.is(data.get('A3'), 'Février');
    t.is(data.get('B3'), '=SOMME(B2;1)');
  }
);
