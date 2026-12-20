import type { Doc } from 'yjs';

import type { DocSnapshot, TransformerMiddleware } from './transformer';

// Embedders can carry metadata through block deletion and portable snapshots.
export const transferHooks = {
  beforeDelete: new Set<(doc: Doc | null, id: string) => void>(),
  snapshots: new Set<TransformerMiddleware>(),
  // Older importers can display an ordinary document when an archive
  // contains metadata they cannot restore.
  archiveNotices: new Map<
    string,
    (
      docs: readonly DocSnapshot[],
      generateId: () => string
    ) => DocSnapshot | undefined
  >(),
};
