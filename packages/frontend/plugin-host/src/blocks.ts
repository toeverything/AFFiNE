import type { Store, Text } from '@blocksuite/affine/store';
import * as Y from 'yjs';
import { z } from 'zod';

// Keep this list deliberately narrower than the schema registry. Unknown
// flavours, geometry, references and structured props need a native adapter.
const shapes = {
  'affine:paragraph': z
    .object({
      type: z
        .enum(['text', 'quote', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6'])
        .optional(),
    })
    .strict(),
  'affine:list': z
    .object({
      type: z.enum(['bulleted', 'numbered', 'todo', 'toggle']).optional(),
      checked: z.boolean().optional(),
    })
    .strict(),
  'affine:code': z.object({ language: z.string().max(80).optional() }).strict(),
};
const marks = z
  .object({
    bold: z.boolean().optional(),
    italic: z.boolean().optional(),
    underline: z.boolean().optional(),
    strike: z.boolean().optional(),
    code: z.boolean().optional(),
    link: z
      .string()
      .max(4096)
      .url()
      .regex(/^(?:https?:|mailto:)/i)
      .nullable()
      .optional(),
  })
  .strict();
type Input = {
  flavour: string;
  text?: string;
  props?: Record<string, unknown>;
};
const props = (flavour: string, values: unknown) => {
  if (!Object.hasOwn(shapes, flavour)) {
    throw new Error('Unsupported block type');
  }
  return shapes[flavour as keyof typeof shapes].parse(values);
};

function range(text: Y.Text, start: number, length: number) {
  if (
    !Number.isSafeInteger(start) ||
    !Number.isSafeInteger(length) ||
    start < 0 ||
    length < 0 ||
    start + length > text.length
  ) {
    throw RangeError('Invalid text range');
  }
  const value = text.toString();
  for (const index of [start, start + length]) {
    if (
      /[\uD800-\uDBFF]/.test(value[index - 1]) &&
      /[\uDC00-\uDFFF]/.test(value[index])
    ) {
      throw RangeError('Range splits a Unicode character');
    }
  }
}

export function blockAPI(
  blocks: Y.Map<Y.Map<unknown>>,
  guard: (write?: boolean) => void,
  active: () => { store: Store; Text: typeof Text } | undefined
) {
  const get = (id: string) => {
    const block = blocks.get(id);
    if (!block) {
      throw new Error(`Unknown block: ${id}`);
    }
    return block;
  };
  const text = (id: string) => {
    const content = get(id).get('prop:text');
    if (!(content instanceof Y.Text)) {
      throw new Error('Block has no text');
    }
    return content;
  };
  const children = (id: string) => {
    const list = get(id).get('sys:children');
    if (!(list instanceof Y.Array)) {
      throw new Error('Invalid parent');
    }
    return list.toArray() as string[];
  };
  const parent = (id: string) => {
    guard();
    get(id);
    for (const [key, block] of blocks) {
      const list = block.get('sys:children');
      if (list instanceof Y.Array && list.toArray().includes(id)) {
        return key;
      }
    }
    return undefined;
  };
  const writable = () => {
    guard(true);
    const editor = active();
    if (!editor || editor.store.readonly) {
      throw new Error('Open an editable document to change block structure');
    }
    return editor;
  };
  const position = (parent: string, before?: string) => {
    const flavour = String(get(parent).get('sys:flavour'));
    if (!['affine:note', 'affine:paragraph', 'affine:list'].includes(flavour)) {
      throw new Error('Unsupported parent');
    }
    const list = children(parent);
    if (before !== undefined && !list.includes(before)) {
      throw new Error('Target is not a child of the parent');
    }
    return before === undefined ? list.length : list.indexOf(before);
  };
  return {
    parent,
    textRuns(id: string) {
      guard();
      // Do not hand out Yjs attribute objects or inline models.
      return JSON.parse(JSON.stringify(text(id).toDelta()));
    },
    replaceText(id: string, start: number, length: number, value: string) {
      guard(true);
      const content = text(id);
      range(content, start, length);
      if (typeof value !== 'string') {
        throw new Error('Expected text');
      }
      if (length) {
        content.delete(start, length);
      }
      if (value) {
        content.insert(start, value, {});
      }
    },
    formatText(
      id: string,
      start: number,
      length: number,
      style: z.input<typeof marks>
    ) {
      guard(true);
      const content = text(id);
      range(content, start, length);
      const attributes = Object.fromEntries(
        Object.entries(marks.parse(style)).map(([key, value]) => [
          key,
          value || null,
        ])
      );
      if (length) {
        content.format(start, length, attributes);
      }
    },
    insertBlock(parent: string, input: Input, before?: string) {
      const { store, Text } = writable();
      const index = position(parent, before);
      const values = props(input.flavour, input.props ?? {});
      if (input.text !== undefined && typeof input.text !== 'string') {
        throw new Error('Expected text');
      }
      return store.addBlock(
        input.flavour,
        { ...values, text: new Text(input.text ?? '') },
        parent,
        index
      );
    },
    updateBlock(id: string, patch: Record<string, unknown>) {
      const { store } = writable();
      const values = props(String(get(id).get('sys:flavour')), patch);
      if (!store.getBlock(id)) {
        throw new Error('Wait for the block to mount before updating it');
      }
      store.updateBlock(id, values);
    },
    moveBlock(id: string, to: string, before?: string) {
      const { store } = writable();
      props(String(get(id).get('sys:flavour')), {});
      position(to, before);
      if (before === id) {
        return;
      }
      const seen = new Set([id]);
      for (
        let ancestor: string | undefined = to;
        ancestor;
        ancestor = parent(ancestor)
      ) {
        if (seen.has(ancestor)) {
          throw new Error('Cannot create a cycle');
        }
        seen.add(ancestor);
      }
      const model = store.getBlock(id)?.model;
      const destination = store.getBlock(to)?.model;
      const sibling = before ? store.getBlock(before)?.model : null;
      if (!model || !destination || (before && !sibling) || !parent(id)) {
        throw new Error('Missing block model');
      }
      store.moveBlocks([model], destination, sibling);
    },
    deleteBlock(id: string, options?: { recursive?: boolean }) {
      const { store } = writable();
      props(String(get(id).get('sys:flavour')), {});
      if (!parent(id)) {
        throw new Error('Cannot remove a root');
      }
      if (children(id).length && options?.recursive !== true) {
        throw new Error(
          'Block has children; request recursive deletion explicitly'
        );
      }
      store.deleteBlock(id);
    },
  };
}
