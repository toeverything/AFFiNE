import { I18n } from '@affine/i18n';
import {
  BlockSelection,
  type EditorHost,
  TextSelection,
} from '@blocksuite/affine/std';
import { Text } from '@blocksuite/affine/store';
import { html } from 'lit';

import type { Target } from './actions';
import type { Host } from './host';
import { notify } from './ui';

const fallbackIcon = 'M5 5h14v14H5zM8 12h8m-4-4v8';
const icon = (path = fallbackIcon) =>
  html` <svg
    width="20"
    height="20"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    stroke-width="1.75"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d=${path}></path>
  </svg>`;
type Toolbar = { host: EditorHost; getCurrentModel(): { id: string } | null };
type Slash = { std: { host: EditorHost }; model: { id: string } };
type Key = { identifierName: string; variant: string };
type Container = {
  getFactory(
    key: Key
  ): ((provider: unknown) => { config: { actions: unknown[] } }) | undefined;
  addFactory(
    key: Key,
    factory: (provider: unknown) => unknown,
    options?: { override: boolean }
  ): void;
};

// The only place the stable actions API knows the pinned editor's DI variants.
// Query on menu open so toggling a stable action never remounts an editor.
export class EditorBridge {
  private readonly editors = new Set<EditorHost>();
  private readonly badges = new Map<string, HTMLButtonElement>();
  private frame = 0;

  constructor(private readonly host: Host) {
    const { actions, binding } = host;
    actions.anchor = id =>
      this.current()?.querySelector<HTMLElement>(
        `[data-block-id="${CSS.escape(id)}"]`
      ) ?? undefined;
    binding.editor = doc => {
      const current = this.current();
      return current?.store.spaceDoc === doc
        ? { store: current.store, Text }
        : undefined;
    };
    actions.read = () => {
      const editor = this.current();
      if (!editor) {
        return [];
      }
      const targets: Target[] = [];
      for (const item of editor.std.selection.value) {
        if (
          !(item instanceof TextSelection || item instanceof BlockSelection)
        ) {
          continue;
        }
        const at = this.target(editor, item.blockId);
        if (at) {
          targets.push(at);
        }
        if (
          item instanceof TextSelection &&
          item.to &&
          item.to.blockId !== item.from.blockId
        ) {
          targets.push(...this.intermediateBlocks(editor, item));
          const end = this.target(editor, item.to.blockId);
          if (end) {
            targets.push(end);
          }
        }
      }
      return targets;
    };
    actions.select = at => {
      const editor = this.current();
      const target = editor && this.target(editor, at.id);
      if (
        !editor ||
        !target ||
        target.doc !== at.doc ||
        target.workspace !== at.workspace
      ) {
        throw new Error('Selection belongs to a different document or block');
      }
      const { selection } = editor.std;
      const { id: blockId, offset: index, length } = at;
      if (index === -1 && length === 0) {
        selection.setGroup('note', [
          selection.create(BlockSelection, { blockId }),
        ]);
        return;
      }
      const text = editor.store.getBlock(blockId)?.model.text;
      if (
        !text ||
        !Number.isSafeInteger(index) ||
        !Number.isSafeInteger(length) ||
        index < 0 ||
        length < 0 ||
        index + length > text.length
      ) {
        throw RangeError('Invalid selection');
      }
      selection.setGroup('note', [
        selection.create(TextSelection, {
          from: { blockId, index, length },
          to: null,
        }),
      ]);
    };
    binding.activeChanged.subscribe(() => {
      actions.selectionChanged.emit();
      this.refresh();
    });
    actions.redraw.subscribe(this.refresh);
  }

  private intermediateBlocks(editor: EditorHost, selection: TextSelection) {
    const { range } = editor.std;
    const selected = range.textSelectionToRange(selection);
    if (!selected) {
      return [];
    }
    const targets: Target[] = [];
    const blocks = range.getSelectedBlockComponentsByRange(selected, {
      mode: 'flat',
    });
    for (const { blockId, model } of blocks) {
      if (
        blockId === selection.from.blockId ||
        blockId === selection.to?.blockId
      ) {
        continue;
      }
      const target = this.target(editor, blockId);
      if (target) {
        if (model.text) {
          target.offset = 0;
          target.length = model.text.length;
          target.selected = model.text.toString();
        }
        targets.push(target);
      }
    }
    return targets;
  }

  private current() {
    const { binding } = this.host;
    const matches = [...this.editors].filter(
      e =>
        e.isConnected &&
        e.store.id === binding.activeDocId &&
        e.store.spaceDoc ===
          binding.workspace?.docCollection.docs.get(e.store.id)?.spaceDoc
    );
    return (
      matches.find(e => e.contains(document.activeElement)) ??
      matches.find(e => !e.store.readonly) ??
      matches[0]
    );
  }

  private target(editor: EditorHost, id?: string): Target | undefined {
    const { binding } = this.host;
    const ws = binding.current;
    if (
      !ws ||
      !editor.isConnected ||
      editor.store.id !== ws.activeDocId ||
      editor.store.spaceDoc !==
        binding.workspace?.docCollection.docs.get(editor.store.id)?.spaceDoc
    ) {
      return;
    }
    const selections = editor.std.selection.value;
    const text = selections.find(
      (s): s is TextSelection => s instanceof TextSelection
    );
    id ??=
      text?.blockId ??
      selections.find(s => s instanceof BlockSelection)?.blockId;
    if (!id) {
      return;
    }
    const model = editor.store.getBlock(id)?.model;
    if (
      !model ||
      ['affine:page', 'affine:note', 'affine:surface'].includes(model.flavour)
    ) {
      return;
    }
    const point =
      text?.from.blockId === id
        ? text.from
        : text?.to?.blockId === id
          ? text.to
          : null;
    const offset = point?.index ?? -1;
    const length = point?.length ?? 0;
    return {
      workspace: ws.id,
      doc: editor.store.id,
      id,
      offset,
      length,
      selected: point
        ? (model.text?.toString() ?? '').slice(offset, offset + length)
        : '',
      flavour: model.flavour,
      writable: !binding.readOnly && !editor.store.readonly,
    };
  }

  run = (id: string, at: Target) => {
    const editor = this.current();
    const now = editor && this.target(editor, at.id);
    if (!now || at.doc !== now.doc || at.workspace !== now.workspace) {
      return notify(I18n['com.affine.plugins.doc-changed']());
    }
    const action = this.host.actions.list().find(c => c.id === id);
    if (!action || (action.editor?.write && !now.writable)) {
      return notify(I18n['com.affine.plugins.action-unavailable']());
    }
    void this.host
      .execute(id, { ...at, writable: now.writable })
      .catch(e => notify(String(e)));
  };

  setup(container: unknown) {
    const di = container as Container;
    const key = {
      identifierName: 'AffineToolbarModuleIdentifier',
      variant: 'custom:affine:*',
    };
    const previous = di.getFactory(key);
    const groups = (['toolbar', 'more'] as const).map(surface => ({
      id: surface === 'toolbar' ? 'x.extensions' : 'b.extensions',
      placement: surface === 'toolbar' ? 2 : 4,
      generate: (context: Toolbar) => {
        const selection = context.host.std.selection.value;
        const multi =
          selection.some(s => s instanceof TextSelection && s.to) ||
          selection.filter(s => s instanceof BlockSelection).length > 1;
        const at =
          !multi && this.target(context.host, context.getCurrentModel()?.id);
        const items = at ? this.host.actions.forTarget(at, surface) : [];
        return {
          when: !!items.length,
          actions: items.map(item => ({
            id: `extension-${item.id.replaceAll('.', '-')}`,
            label: item.title,
            icon: icon(item.icon),
            tooltip: surface === 'toolbar' ? item.title : undefined,
            run: () => at && this.run(item.id, at),
          })),
        };
      },
    }));
    di.addFactory(
      key,
      provider => {
        const base = previous?.(provider);
        return {
          ...base,
          config: {
            ...base?.config,
            actions: [...(base?.config.actions ?? []), ...groups],
          },
        };
      },
      { override: true }
    );
    di.addFactory(
      {
        identifierName: 'affine-slash-menu-widget-config',
        variant: 'extensions',
      },
      () => ({
        items: ({ std, model }: Slash) => {
          const at = this.target(std.host, model.id);
          if (!at?.writable) {
            return [];
          }
          return this.host.actions
            .forTarget(at, 'slash')
            .map((item, index) => ({
              name: item.title,
              icon: icon(item.icon),
              group: `8_Notes@${index}`,
              searchAlias: [item.id.split('.').at(-1), ...item.aliases],
              action: ({ std, model }: Slash) => {
                const after = this.target(std.host, model.id);
                if (after) {
                  this.run(item.id, after);
                }
              },
            }));
        },
      })
    );
  }

  reveal(id: string) {
    const block = this.host.actions.anchor?.(id);
    if (!block) {
      return false;
    }
    block.scrollIntoView({ block: 'center' });
    if (!matchMedia('(prefers-reduced-motion: reduce)').matches) {
      block.animate(
        [{ background: 'rgba(30,150,235,.22)' }, { background: 'transparent' }],
        1500
      );
    }
    return true;
  }

  mount(editor: EditorHost) {
    this.editors.add(editor);
    const selection = editor.std.selection.slots.changed.subscribe(() => {
      if (editor === this.current()) {
        this.host.actions.selectionChanged.emit();
      }
    });
    const observer = new MutationObserver(list => {
      if (
        this.host.actions.markers.size &&
        list.some(mutation =>
          [...mutation.addedNodes, ...mutation.removedNodes].some(
            node =>
              node instanceof Element &&
              (node.matches('[data-block-id],.affine-block-component') ||
                node.querySelector('[data-block-id]'))
          )
        )
      ) {
        this.refresh();
      }
    });
    observer.observe(editor, { childList: true, subtree: true });
    this.refresh();
    return () => {
      this.editors.delete(editor);
      selection.unsubscribe();
      observer.disconnect();
      this.refresh();
    };
  }

  refresh = () => {
    if (!this.frame) {
      this.frame = requestAnimationFrame(() => this.draw());
    }
  };

  private draw() {
    this.frame = 0;
    const editor = this.current();
    const live = new Set<string>();
    const positions = new Map<HTMLElement, number>();
    for (const { workspace, doc, ids, command } of this.host.actions.markers) {
      if (
        !editor ||
        workspace !== this.host.binding.current?.id ||
        doc !== editor.store.id
      ) {
        continue;
      }
      for (const id of ids) {
        const at = this.target(editor, id);
        if (!at || (!at.writable && command.editor?.write)) {
          continue;
        }
        const outer = editor.querySelector<HTMLElement>(
          `[data-block-id="${CSS.escape(id)}"] > .affine-block-component`
        );
        if (!outer) {
          continue;
        }
        const key = JSON.stringify([command.id, workspace, doc, id]);
        live.add(key);
        const position = positions.get(outer) ?? 0;
        positions.set(outer, position + 1);
        let badge = this.badges.get(key);
        if (!badge) {
          badge = document.createElement('button');
          badge.type = 'button';
          badge.className = 'affine-ext-marker';
          badge.dataset.command = command.id;
          badge.title = command.editor?.title ?? command.title;
          badge.setAttribute('aria-label', badge.title);
          badge.contentEditable = 'false';
          const svg = document.createElementNS(
            'http://www.w3.org/2000/svg',
            'svg'
          );
          svg.setAttribute('viewBox', '0 0 24 24');
          const path = document.createElementNS(svg.namespaceURI, 'path');
          path.setAttribute('d', command.icon ?? fallbackIcon);
          svg.append(path);
          badge.append(svg);
          badge.onpointerdown = event => {
            if (event.pointerType === 'mouse') {
              event.preventDefault();
            }
            event.stopPropagation();
          };
          badge.onclick = event => {
            event.stopPropagation();
            // A marker belongs to the whole block, even if it was drawn
            // while some of that block's text happened to be selected.
            this.run(command.id, {
              ...at,
              offset: -1,
              length: 0,
              selected: '',
            });
          };
          this.badges.set(key, badge);
        }
        badge.style.setProperty('--marker-index', String(position));
        if (badge.parentElement !== outer) {
          outer.append(badge);
        }
      }
    }
    for (const [key, badge] of this.badges) {
      if (!live.has(key)) {
        if (badge.parentElement && !positions.has(badge.parentElement)) {
          badge.parentElement.style.removeProperty('--affine-ext-marker-count');
        }
        badge.remove();
        this.badges.delete(key);
      }
    }
    for (const [outer, count] of positions) {
      outer.style.setProperty('--affine-ext-marker-count', String(count));
    }
  }
}
