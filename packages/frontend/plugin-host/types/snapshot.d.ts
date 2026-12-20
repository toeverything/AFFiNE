import type { Doc } from 'yjs';

export function removeBlockData(doc: Doc | null, id: string): void;

export function snapshotMiddleware(
  source?: Doc
): import('@blocksuite/store').TransformerMiddleware;
