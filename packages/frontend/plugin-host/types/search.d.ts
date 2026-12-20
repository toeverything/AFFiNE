type Block = {
  get(field: 'blockId' | 'blob'): string | string[] | undefined;
  insert(field: 'content', value: string): void;
};

export function createPluginIndex(
  workspace: string,
  schedule: (docId?: string) => void
): {
  enrich(
    docId: string,
    blocks: Block[],
    timestamp: number
  ): Promise<{ complete: boolean; enriched: boolean }>;
  isCurrent(docId: string): boolean;
  forget(docId: string): void;
  close(): void;
} | undefined;
