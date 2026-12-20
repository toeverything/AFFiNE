import { copy } from './json';
import { type Lifetime, Signal } from './lifetime';
import type { Manifest } from './manifest';
import type { WorkspaceBinding } from './workspace';

type Command = Manifest['contributes']['commands'][number];

export type Surface = NonNullable<Command['editor']>['surfaces'][number];

export type Target = {
  workspace: string;
  doc: string;
  id: string;
  offset: number;
  length: number;
  selected: string;
  flavour: string;
  writable: boolean;
};
type Present = (at: Target, surface: Surface) => false | string | undefined;
type Marker = {
  workspace: string;
  doc: string;
  ids: Set<string>;
  command: Command;
};

// Manifest actions are usable before activation. A presenter can refine a
// label or hide the action after activation, but cannot lift a write guard.
export class Actions {
  readonly markers = new Set<Marker>();
  readonly redraw = new Signal<void>();
  readonly selectionChanged = new Signal<void>();
  private readonly commands = new Map<string, Command>();
  private readonly presenters = new Map<string, Present>();
  read = (): Target[] => [];
  anchor?: (id: string) => HTMLElement | undefined;
  select?: (
    at: Pick<Target, 'doc' | 'workspace' | 'id' | 'offset' | 'length'>
  ) => void;

  register(command: Command, lifetime: Lifetime) {
    this.commands.set(command.id, command);
    lifetime.add(() => this.commands.delete(command.id));
  }

  list() {
    return copy([...this.commands.values()]);
  }

  has(id: string) {
    return this.commands.has(id);
  }

  forTarget(at: Target, surface: Surface) {
    const items: {
      id: string;
      title: string;
      icon?: string;
      aliases: string[];
    }[] = [];
    for (const command of this.commands.values()) {
      const { id, editor } = command;
      if (
        !editor?.surfaces.includes(surface) ||
        (editor.write && !at.writable) ||
        (editor.flavours && !editor.flavours.includes(at.flavour)) ||
        (editor.selection === 'text' && !at.length) ||
        (editor.selection === 'caret' && (at.offset < 0 || at.length)) ||
        (editor.selection === 'block' && at.offset !== -1)
      ) {
        continue;
      }
      try {
        const label = this.presenters.get(id)?.(copy(at), surface);
        if (label === false) {
          continue;
        }
        if (label !== undefined && typeof label !== 'string') {
          throw new Error('Expected a synchronous command label');
        }
        items.push({
          id,
          title: label || editor.title || command.title,
          icon: command.icon,
          aliases: editor.aliases ?? [],
        });
      } catch (error) {
        console.error(`Plugin command ${id}`, error);
      }
    }
    return items;
  }

  context(
    manifest: Manifest,
    binding: WorkspaceBinding,
    lifetime: Lifetime,
    check: () => void
  ) {
    const own = (id: string) => {
      check();
      const command = this.commands.get(id);
      if (!command || !manifest.contributes.commands.includes(command)) {
        throw new Error(`Undeclared command ${id}`);
      }
      return command;
    };
    const current = () => {
      check();
      const targets = this.read();
      return targets.length === 1 ? copy(targets[0]) : undefined;
    };
    return {
      selection: {
        get: current,
        getAll: () => {
          check();
          return copy(this.read());
        },
        set: (at: Parameters<NonNullable<Actions['select']>>[0]) => {
          check();
          if (!this.select) {
            throw new Error('No active editor');
          }
          this.select(at);
        },
        onDidChange: (fn: (at?: Target) => void) => {
          check();
          return lifetime.add(
            this.selectionChanged.subscribe(() => fn(current()))
          );
        },
      },
      commands: {
        has: (id: string) => {
          check();
          return this.has(id);
        },
        list: () => {
          check();
          return this.list();
        },
        present: (id: string, fn: Present) => {
          if (!own(id).editor || this.presenters.has(id)) {
            throw new Error(`Missing or duplicate editor action ${id}`);
          }
          this.presenters.set(id, fn);
          return lifetime.add(() => this.presenters.delete(id));
        },
      },
      registerBlockMarkers: (commandId: string) => {
        const command = own(commandId);
        const entry: Marker = {
          workspace: '',
          doc: '',
          ids: new Set(),
          command,
        };
        this.markers.add(entry);
        const token = lifetime.add(() => {
          this.markers.delete(entry);
          this.redraw.emit();
        });
        return {
          dispose: token.dispose,
          set: (doc: string, ids: string[]) => {
            check();
            if (!this.markers.has(entry)) {
              throw new Error('Marker disposed');
            }
            entry.workspace = binding.require().id;
            entry.doc = doc;
            entry.ids = new Set(ids);
            this.redraw.emit();
          },
        };
      },
    };
  }
}
