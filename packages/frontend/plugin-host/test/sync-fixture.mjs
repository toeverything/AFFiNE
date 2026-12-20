import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

import { expect } from '@playwright/test';
import { strFromU8, strToU8, unzipSync, zipSync } from 'fflate';

const notice = 'compatibility/plugins.snapshot.json';

async function importSnapshot(page, buffer) {
  const [chooser] = await Promise.all([
    page.waitForEvent('filechooser'),
    page.evaluate(() => window.importWorkspaceSnapshot()),
  ]);
  await chooser.setFiles({
    name: 'workspace.bs.zip',
    mimeType: 'application/zip',
    buffer,
  });
}

export async function checkInactiveImport(page) {
  await page.waitForFunction(
    () => window.currentWorkspace?.docCollection.docs.size > 0
  );
  const namespace = 'ext:org.example.inactive';
  const snapshot = {
    type: 'page',
    meta: { id: 'source', title: 'Portable', createDate: 1, tags: [] },
    blocks: {
      type: 'block',
      id: 'original',
      flavour: 'affine:page',
      props: {},
      children: [],
      pluginData: { [namespace]: { answer: 42 } },
    },
  };
  await importSnapshot(
    page,
    Buffer.from(
      zipSync({
        'portable.snapshot.json': strToU8(JSON.stringify(snapshot)),
      })
    )
  );
  await page.waitForFunction(key => {
    for (const doc of currentWorkspace.docCollection.docs.values()) {
      if (!doc.spaceDoc.share.has(key)) {
        continue;
      }
      const blocks = doc.spaceDoc.getMap('blocks');
      for (const [id, data] of doc.spaceDoc.getMap(key)) {
        if (
          id !== 'original' &&
          blocks.get(id)?.get('sys:flavour') === 'affine:page' &&
          data.get('answer') === 42
        ) {
          return true;
        }
      }
    }
    return false;
  }, namespace);
  assert.equal(
    await page.evaluate(() => typeof window.__AFFINE_EXT__),
    'undefined'
  );
  console.log(
    'ZIP import restored metadata on a remapped block without loading plugins'
  );
}

// Only the test runner contacts the disposable server. Both application
// profiles are local; no server credentials enter the plugin or the files.
export async function sendDocument(page, dir) {
  const data = await page.evaluate(async () => {
    const ws = probe.workspaces.current;
    const { Text } = probe.modules['@blocksuite/affine/store'];
    const Y = probe.modules.yjs;
    const store = matrixEditor.store;
    const doc = await probe.docs.get(ws, store.id);
    const note = store.getModelsByFlavour('affine:note')[0];
    const key = store.addBlock(
      'affine:paragraph',
      { text: new Text('Desktop transfer fixture') },
      note.id
    );
    const updates = [];
    for (const sequence of [1, 2, 3]) {
      const state =
        sequence === 1 ? undefined : Y.encodeStateVector(store.spaceDoc);
      doc.transact(() => doc.ext(key).set('transfer', { sequence, value: 42 }));
      updates.push(Y.encodeStateAsUpdate(store.spaceDoc, state).toBase64());
    }
    return { updates, key };
  });
  assert.equal(data.updates.length, 3);
  if (dir) {
    await writeFile(join(dir, 'desktop.json'), JSON.stringify(data));
    console.log('Electron wrote three revisions via DocHandle.transact');
  }
  return data;
}

export async function receiveDocument(page, dir) {
  // The standalone CI run exercises the actual transfer UI using locally
  // merged revisions. The cross-client run injects the server's merged state.
  const payload = dir
    ? JSON.parse(await readFile(join(dir, 'server.json'), 'utf8'))
    : await sendDocument(page);
  const received = await page.evaluate(async ({ key, missing, updates }) => {
    const ws = probe.workspaces.current;
    const raw = currentWorkspace.docCollection.createDoc();
    const handle = await probe.docs.get(ws, raw.id);
    const Y = probe.modules.yjs;
    const update = missing
      ? Uint8Array.fromBase64(missing)
      : Y.mergeUpdates(updates.map(bytes => Uint8Array.fromBase64(bytes)));
    Y.applyUpdate(raw.spaceDoc, update);
    return {
      docId: raw.id,
      block: handle.block(key)?.text,
      data: handle.ext(key).get('transfer'),
    };
  }, payload);
  const metadata = { sequence: 3, value: 42 };
  assert.equal(received.block, 'Desktop transfer fixture');
  assert.deepEqual(received.data, metadata);
  console.log(
    dir
      ? 'Web DocHandle after server restart:'
      : 'Web DocHandle after local merge:',
    received
  );
  for (const method of ['duplicate', 'duplicateFromTemplate']) {
    const duplicate = await page.evaluate(
      async ({ docId, method }) => {
        const copy = await currentWorkspace.docs[method](docId);
        const handle = await probe.docs.get(probe.workspaces.current, copy);
        const block = handle
          .blocks()
          .find(b => b.text === 'Desktop transfer fixture');
        return (
          block && { id: block.id, data: handle.ext(block.id).get('transfer') }
        );
      },
      { docId: received.docId, method }
    );
    assert(duplicate);
    assert.notEqual(duplicate.id, payload.key);
    assert.deepEqual(duplicate.data, metadata);
    console.log(method, 'retained metadata on a new block ID', duplicate);
  }
  const [download] = await Promise.all([
    page.waitForEvent('download'),
    page.evaluate(id => window.exportWorkspaceSnapshot([id]), received.docId),
  ]);
  const existing = await page.evaluate(() =>
    probe.docs.list(probe.workspaces.current)
  );
  const buffer = await readFile(await download.path());
  const files = unzipSync(buffer);
  const recovery = JSON.parse(strFromU8(files[notice]));
  assert.equal(recovery.meta.title, 'Plugin data was not imported');
  assert.match(JSON.stringify(recovery.blocks), /Keep the original ZIP/);
  await importSnapshot(page, buffer);
  await expect
    .poll(
      () =>
        page.evaluate(async previous => {
          const ws = probe.workspaces.current;
          for (const id of probe.docs.list(ws)) {
            if (previous.includes(id)) {
              continue;
            }
            const doc = await probe.docs.get(ws, id);
            const block = doc
              .blocks()
              .find(b => b.text === 'Desktop transfer fixture');
            if (block) {
              return doc.ext(block.id).get('transfer');
            }
          }
          return false;
        }, existing),
      { timeout: 30000 }
    )
    .toEqual(metadata);
  const after = await page.evaluate(() =>
    probe.docs.list(probe.workspaces.current)
  );
  assert.equal(after.length, existing.length + 1);
  console.log(
    'Legacy ZIP readers get a recovery notice; current readers skip it'
  );
  console.log('Workspace ZIP export and import retained metadata:', metadata);
}
