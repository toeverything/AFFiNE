import type { IpcMainInvokeEvent as Event } from 'electron';

export type Grant = { key: string };
export type Installed = {
  id: string;
  enabled: boolean;
  manifest: unknown;
  bundled: boolean;
  node: boolean;
  grant: Grant;
};

export function registerPluginProtocol(): void;
export const pluginHandlers: {
  safeMode(e: Event): Promise<boolean>;
  list(e: Event): Promise<Installed[]>;
  choose(e: Event, folder: boolean): Promise<string | undefined>;
  enable(e: Event, grant: Grant, value: boolean): Promise<void>;
  remove(e: Event, grant: Grant): Promise<void>;
  install(e: Event, source: string, hash?: string): Promise<string>;
  call(
    e: Event,
    grant: Grant,
    method: string,
    args: unknown[],
    event?: boolean
  ): Promise<unknown>;
  stop(e: Event, grant: Grant): Promise<void>;
  events(e: Event, grant: Grant): Promise<{ name: string; args: unknown[] }[]>;
};
