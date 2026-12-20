import type { GeneralIdentifier } from '@toeverything/infra';
import type { ValidateFunction } from 'ajv';

import type { createContext } from './context';
import type { ExtensionRegistry } from './extension-registry';
import type { Disposable, Lifetime } from './lifetime';
import type { Manifest, Platform } from './manifest';
import type { WorkspaceInfo } from './workspace';

export type Source = {
  bundled?: boolean;
  manifest: unknown;
  base: string;
  schema?: Record<string, unknown>;
  css?: string;
  enabled?: boolean;
  assets?: Map<string, Blob>;
  load: () => Promise<Plugin>;
};

export type Handler = (...args: unknown[]) => unknown;
export type Mount = (
  el: HTMLElement,
  props: Record<string, unknown>
) => Disposable;

export type Plugin = {
  configure?: (host: ReturnType<ExtensionRegistry['internals']>) => unknown;
  activate?: (ctx: ReturnType<typeof createContext>) => unknown;
};

export type Entry = {
  manifest: Manifest;
  source: Source;
  lifetime: Lifetime;
  plugin?: Plugin;
  validate?: ValidateFunction;
  status:
    | 'discovered'
    | 'loaded'
    | 'configured'
    | 'active'
    | 'failed'
    | 'disabled'
    | 'pending reload';
  pending?: Promise<unknown>;
  exports?: unknown;
  reason?: string;
  failures: number;
  generation: number;
};

export type Hook<T> = { owner: Entry; fn: T };

export type Options = {
  platform: Platform;
  version: string;
  modules: Record<string, unknown>;
  storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
  timeout?: number;
  palette?: (
    meta: Manifest['contributes']['commands'][number],
    run: () => Promise<void>
  ) => () => void;
  execute?: (id: string) => unknown;
  service?: (id: GeneralIdentifier<unknown>) => unknown;
  search?: (
    ws: WorkspaceInfo,
    text: string,
    options?: unknown
  ) => Promise<unknown>;
  setEnabled?: (id: string, enabled: boolean) => Promise<void>;
};

export type SlotRegistration = Hook<Mount>;

export function isEnabled(status: Entry['status']) {
  return status === 'configured' || status === 'active';
}

export function matchesActivation(manifest: Manifest, event: string) {
  const { activation, contributes } = manifest;
  if (activation.includes(event)) {
    return true;
  }
  // The host mounts a surface; a manifest can activate on one slot ID there.
  return contributes.slots.some(
    slot =>
      event === `onSlot:${slot.slot}` &&
      activation.includes(`onSlot:${slot.id}`)
  );
}
