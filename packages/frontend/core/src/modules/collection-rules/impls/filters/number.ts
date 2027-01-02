import type { DocsService } from '@affine/core/modules/doc';
import type { WorkspacePropertyFilter } from '@affine/core/modules/workspace-property';
import { Service } from '@toeverything/infra';
import { map, type Observable } from 'rxjs';

import type { FilterProvider } from '../../provider';
import type { FilterParams } from '../../types';

export class NumberPropertyFilterProvider
  extends Service
  implements FilterProvider
{
  constructor(private readonly docsService: DocsService) {
    super();
  }

  filter$(params: FilterParams): Observable<Set<string>> {
    const method = params.method as WorkspacePropertyFilter<'number'>;
    const values$ = this.docsService.propertyValues$('custom:' + params.key);
    if (method === 'is-not-empty') {
      return values$.pipe(
        map(o => {
          const match = new Set<string>();
          for (const [id, value] of o) {
            if (value !== undefined && value !== null && value !== '') {
              match.add(id);
            }
          }
          return match;
        })
      );
    } else if (method === 'is-empty') {
      return values$.pipe(
        map(o => {
          const match = new Set<string>();
          for (const [id, value] of o) {
            if (value === undefined || value === null || value === '') {
              match.add(id);
            }
          }
          return match;
        })
      );
    } else if (
      method === '=' ||
      method === '≠' ||
      method === '>' ||
      method === '<' ||
      method === '≥' ||
      method === '≤'
    ) {
      // a cleared filter input is stored as '', which Number() turns into 0
      const filterValue = params.value?.trim() ? Number(params.value) : NaN;
      return values$.pipe(
        map(o => {
          const match = new Set<string>();
          if (Number.isNaN(filterValue)) {
            return match;
          }
          for (const [id, value] of o) {
            // a cleared or whitespace-only number is turned into 0 by Number()
            const numValue = value?.trim() ? Number(value) : NaN;
            switch (method) {
              case '=':
                if (Math.abs(numValue - filterValue) < Number.EPSILON) {
                  match.add(id);
                }
                break;
              case '≠':
                if (Math.abs(numValue - filterValue) >= Number.EPSILON) {
                  match.add(id);
                }
                break;
              case '>':
                if (numValue > filterValue) {
                  match.add(id);
                }
                break;
              case '<':
                if (numValue < filterValue) {
                  match.add(id);
                }
                break;
              case '≥':
                if (numValue >= filterValue) {
                  match.add(id);
                }
                break;
              case '≤':
                if (numValue <= filterValue) {
                  match.add(id);
                }
                break;
            }
          }
          return match;
        })
      );
    }
    throw new Error(`Unsupported method: ${method}`);
  }
}
