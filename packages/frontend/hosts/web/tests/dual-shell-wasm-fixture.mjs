import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

export function writeWasmFixture(tmpWasm) {
  const encodeUleb = n => {
    const out = [];
    let v = n >>> 0;
    do {
      let b = v & 0x7f;
      v >>>= 7;
      if (v !== 0) b |= 0x80;
      out.push(b);
    } while (v !== 0);
    return out;
  };
  const section = (id, body) => [id, ...encodeUleb(body.length), ...body];
  const makeValidTestWasm = (exportNames, { memory = false } = {}) => {
    const typeSec = section(1, [1, 0x60, 0, 0]);
    const funcSec = section(3, [
      ...encodeUleb(exportNames.length),
      ...exportNames.map(() => 0),
    ]);
    const expEntries = [];
    for (const [idx, name] of exportNames.entries()) {
      const nb = Buffer.from(name, 'utf8');
      expEntries.push(
        ...encodeUleb(nb.length),
        ...nb,
        0x00,
        ...encodeUleb(idx)
      );
    }
    if (memory) {
      const nb = Buffer.from('memory', 'utf8');
      expEntries.push(...encodeUleb(nb.length), ...nb, 0x02, 0);
    }
    const memorySec = memory ? section(5, [1, 0x00, 1]) : [];
    const exportSec = section(7, [
      ...encodeUleb(exportNames.length + (memory ? 1 : 0)),
      ...expEntries,
    ]);
    const codeBodies = [];
    for (const _ of exportNames) {
      codeBodies.push(2, 0, 0x0b);
    }
    const codeSec = section(10, [
      ...encodeUleb(exportNames.length),
      ...codeBodies,
    ]);
    const padName = Buffer.from('pad', 'utf8');
    const customSec = section(0, [
      ...encodeUleb(padName.length),
      ...padName,
      ...new Uint8Array(11 * 1024),
    ]);
    return Buffer.from([
      0x00,
      0x61,
      0x73,
      0x6d,
      0x01,
      0x00,
      0x00,
      0x00,
      ...typeSec,
      ...funcSec,
      ...memorySec,
      ...exportSec,
      ...codeSec,
      ...customSec,
    ]);
  };
  const workerExports = ['prepare', 'invoke', 'output_ptr'];
  for (const kind of ['mermaid', 'math', 'typst', 'pdf']) {
    writeFileSync(
      join(tmpWasm, `${kind}.wasm`),
      makeValidTestWasm(workerExports, { memory: true })
    );
  }
  mkdirSync(join(tmpWasm, 'pkg'), { recursive: true });
  writeFileSync(
    join(tmpWasm, 'pkg/playground.js'),
    'export default async function init() {}\nexport function merge_updates_v1(u) { return u[0]; }\nexport function extract_subdoc_ids() { return []; }\n'
  );
  writeFileSync(
    join(tmpWasm, 'pkg/playground_bg.wasm'),
    makeValidTestWasm(['merge_updates_v1', 'extract_subdoc_ids'])
  );
}
