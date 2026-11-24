/**
 * Reads the Y.Map and Y.Text values used by the desktop persistence check.
 * The input is the complete set of V1 frames for one document.
 */
import assert from 'node:assert/strict';

function decodeFrame(frame, add, remove, split) {
  const bytes = Buffer.from(frame.buffer, frame.byteOffset, frame.byteLength);
  let pos = 0;
  const byte = () => bytes.readUInt8(pos++);
  const take = length => {
    assert.ok(length <= bytes.length - pos, 'Truncated V1 frame');
    const start = pos;
    pos += length;
    return bytes.subarray(start, pos);
  };
  function uint() {
    let value = 0;
    for (let factor = 1; ; factor *= 128) {
      const b = byte();
      value += (b & 127) * factor;
      assert.ok(Number.isSafeInteger(value), 'V1 integer out of range');
      if (b < 128) return value;
    }
  }
  const string = () => take(uint()).toString('utf8');
  const binary = () => Uint8Array.from(take(uint()));
  const id = () => `${uint()}:${uint()}`;
  function repeat(count, read) {
    assert.ok(count <= bytes.length - pos, 'Truncated V1 sequence');
    return Array.from({ length: count }, read);
  }
  function any() {
    switch (byte()) {
      case 127:
        return undefined;
      case 126:
        return null;
      case 125: {
        const first = byte();
        const value = (first & 63) + (first & 128 ? uint() * 64 : 0);
        return first & 64 ? -value : value;
      }
      case 124:
        return take(4).readFloatBE();
      case 123:
        return take(8).readDoubleBE();
      case 122:
        return take(8).readBigInt64BE();
      case 121:
        return false;
      case 120:
        return true;
      case 119:
        return string();
      case 118:
        return Object.fromEntries(repeat(uint(), () => [string(), any()]));
      case 117:
        return repeat(uint(), any);
      case 116:
        return binary();
      default:
        throw new Error('Unknown Lib0 value tag');
    }
  }
  for (let groups = uint(); groups > 0; groups--) {
    const count = uint();
    const client = uint();
    let clock = uint();
    for (let i = 0; i < count; i++) {
      const info = byte();
      const kind = info & 31;
      if (kind === 10) {
        clock += uint();
        continue;
      }
      let left = info & 128 ? id() : null;
      const right = info & 64 ? id() : null;
      if (left !== null) {
        const [client, clock] = left.split(':').map(Number);
        split(client, clock + 1);
      }
      if (right !== null) split(...right.split(':').map(Number));
      const hasParent = kind !== 0 && left === null && right === null;
      const parent = hasParent
        ? uint() === 1
          ? `root:${string()}`
          : id()
        : null;
      const key = hasParent && info & 32 ? string() : null;
      let values = [undefined];
      let length = 1;
      switch (kind) {
        case 0:
        case 1:
          length = uint();
          break;
        case 2:
          values = repeat(uint(), () => {
            const json = string();
            return json === 'undefined' ? undefined : JSON.parse(json);
          });
          break;
        case 3:
          values = [binary()];
          break;
        case 4:
          values = string().split('');
          break;
        case 5:
          JSON.parse(string());
          break;
        case 6:
          string();
          JSON.parse(string());
          break;
        case 7: {
          const type = uint();
          assert.ok(type <= 6, 'Unknown Yjs shared type');
          if (type === 3 || type === 5) string();
          values = [type];
          break;
        }
        case 8:
          values = repeat(uint(), any);
          break;
        case 9:
          string();
          any();
          break;
        default:
          throw new Error(`Unknown Yjs V1 content tag ${kind}`);
      }
      if (kind <= 1) remove(client, clock, length);
      if (kind > 1) length = values.length;
      assert.ok(
        length > 0 && Number.isSafeInteger(clock + length),
        'Invalid V1 item length'
      );
      for (let offset = 0; offset < length; offset++) {
        const item = {
          id: `${client}:${clock}`,
          client,
          clock,
          kind,
          parent,
          key,
          left,
          right,
          value: values[offset],
        };
        add(item);
        left = item.id;
        clock++;
      }
    }
  }
  for (let groups = uint(); groups > 0; groups--) {
    const client = uint();
    for (let count = uint(); count > 0; count--) remove(client, uint(), uint());
  }
  assert.equal(pos, bytes.length, 'Trailing bytes in Yjs V1 frame');
}

export function inspectV1(frames) {
  const items = new Map();
  const deletions = new Map();
  const splits = new Map();
  const split = (client, clock) => {
    if (!splits.has(client)) splits.set(client, new Set());
    splits.get(client).add(clock);
  };
  for (const frame of frames) {
    decodeFrame(
      frame,
      item => {
        if (
          !items.has(item.id) ||
          (items.get(item.id).kind < item.kind && items.get(item.id).kind <= 1)
        ) {
          items.set(item.id, item);
        }
      },
      (client, clock, length) => {
        if (!deletions.has(client)) deletions.set(client, []);
        deletions.get(client).push([clock, clock + length]);
        split(client, clock);
        split(client, clock + length);
      },
      split
    );
  }

  // Yjs replaces both UTF-16 units when a split cuts a surrogate pair.
  for (const [client, clocks] of splits) {
    for (const clock of clocks) {
      const left = items.get(`${client}:${clock - 1}`);
      const right = items.get(`${client}:${clock}`);
      if (
        left?.kind === 4 &&
        right?.kind === 4 &&
        /^[\uD800-\uDBFF]$/.test(left.value) &&
        /^[\uDC00-\uDFFF]$/.test(right.value)
      ) {
        left.value = right.value = '\ufffd';
      }
    }
  }

  const children = new Map();
  function integrate(item) {
    if (item.done) return item;
    assert.ok(!item.visiting, 'Cyclic Yjs V1 references');
    item.visiting = true;
    const depend = id => {
      if (id === null || id.startsWith('root:')) return null;
      const dependency = items.get(id);
      assert.ok(dependency, `Missing Yjs V1 item ${id}`);
      return integrate(dependency);
    };
    if (item.kind !== 0) {
      const left = depend(item.left);
      const right = depend(item.right);
      const anchor = left ?? right;
      item.parent ??= anchor?.parent;
      if (anchor) item.key = anchor.key;
      if (
        item.parent &&
        ![left, right, depend(item.parent)].some(other => other?.kind === 0)
      ) {
        if (!children.has(item.parent)) children.set(item.parent, new Map());
        const slots = children.get(item.parent);
        if (!slots.has(item.key)) slots.set(item.key, []);
        const list = slots.get(item.key);
        let index = left ? list.indexOf(left) + 1 : 0;
        const before = new Set();
        const conflicting = new Set();
        // Items with the same origin sort by client ID. Include their descendants.
        for (let i = index; i < list.length && list[i] !== right; i++) {
          const other = list[i];
          before.add(other.id);
          conflicting.add(other.id);
          if (item.left === other.left) {
            if (item.client > other.client) {
              index = i + 1;
              conflicting.clear();
            } else if (item.right === other.right) break;
          } else if (before.has(other.left)) {
            if (!conflicting.has(other.left)) {
              index = i + 1;
              conflicting.clear();
            }
          } else break;
        }
        list.splice(index, 0, item);
      }
    }
    item.done = true;
    return item;
  }

  // Preserve each client's clock order across snapshots and updates.
  for (const item of [...items.values()].sort(
    (a, b) => a.client - b.client || a.clock - b.clock
  ))
    integrate(item);
  const live = item =>
    item &&
    item.kind > 1 &&
    !deletions
      .get(item.client)
      ?.some(([start, end]) => item.clock >= start && item.clock < end);
  function map(parent) {
    return new Map(
      Array.from(children.get(parent) ?? []).flatMap(([key, list]) => {
        const item = list.at(-1);
        if (key === null || !live(item) || item.kind === 9) return [];
        if (item.kind !== 7) return [[key, item.value]];
        if (item.value === 1) return [[key, map(item.id)]];
        if (item.value === 2) {
          const text = (children.get(item.id)?.get(null) ?? [])
            .filter(part => part.kind === 4 && live(part))
            .map(part => part.value)
            .join('')
            .toWellFormed();
          return [[key, text]];
        }
        return [];
      })
    );
  }
  return { map: name => map(`root:${name}`) };
}
