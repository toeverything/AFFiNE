import { focusTextModel } from '@blocksuite/affine-rich-text';
import { beforeEach, expect, test } from 'vitest';

import { wait } from '../utils/common.js';
import { addNote } from '../utils/edgeless.js';
import { setupEditor } from '../utils/setup.js';

beforeEach(() => setupEditor());

test('reads the clipboard before the paste event ends', async () => {
  const note = doc.getBlock(addNote(doc))!.model;
  await wait();
  focusTextModel(editor.std, note.children[0].id);
  await wait();

  const clipboardData = new DataTransfer();
  clipboardData.setData(
    'text/html',
    '<div data-blocksuite-snapshot="N4XyA"><a href="https://affine.pro">AFFiNE</a></div>'
  );
  document.dispatchEvent(Object.assign(new Event('paste'), { clipboardData }));
  clipboardData.clearData();

  await expect
    .poll(() => note.children[0].text?.toDelta())
    .toEqual([
      { insert: 'AFFiNE', attributes: { link: 'https://affine.pro' } },
    ]);
});
