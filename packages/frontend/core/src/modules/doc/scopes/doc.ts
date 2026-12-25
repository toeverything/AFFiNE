import type { IconData } from '@affine/component';
import type { Store } from '@blocksuite/affine/store';
import { type LiveData, Scope } from '@toeverything/infra';

import type { DocRecord } from '../entities/record';

export class DocScope extends Scope<{
  docId: string;
  record: DocRecord;
  blockSuiteDoc: Store;
  draft?: {
    icon$: LiveData<IconData | undefined>;
    favorite$: LiveData<boolean>;
  };
}> {}
