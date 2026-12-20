import type { Installed, pluginHandlers } from './desktop';

type Handlers = typeof pluginHandlers;
export type PluginIPC = {
  [K in keyof Handlers]: Handlers[K] extends (
    event: infer _Event,
    ...args: infer Args
  ) => infer Result
    ? (...args: Args) => Result
    : never;
};

export type NodePort = {
  call(method: string, args: unknown[], event?: boolean): Promise<unknown>;
  events(): ReturnType<Handlers['events']>;
  stop(): Promise<void>;
};

export type Desktop = Pick<PluginIPC, 'safeMode' | 'choose' | 'install'> & {
  list(): Promise<(Omit<Installed, 'grant' | 'node'> & { node?: NodePort })[]>;
  enable(id: string, value: boolean): Promise<void>;
  remove(id: string): Promise<void>;
};

export function pluginPreload(ipc: PluginIPC): () => Desktop | undefined;
