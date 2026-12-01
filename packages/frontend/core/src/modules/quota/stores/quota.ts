import { Store } from '@toeverything/infra';
import { throwError } from 'rxjs';

import type { WorkspaceServerService } from '../../cloud';

export class WorkspaceQuotaStore extends Store {
  constructor(private readonly workspaceServerService: WorkspaceServerService) {
    super();
  }

  async fetchWorkspaceQuotaState(workspaceId: string, signal?: AbortSignal) {
    if (!this.workspaceServerService.server) {
      throw new Error('No Server');
    }
    const response = await this.workspaceServerService.server.realtime.request(
      'workspace.quota-state.get',
      { workspaceId },
      { signal, timeoutMs: 10000 }
    );
    return response.state;
  }

  subscribeWorkspaceQuotaState(workspaceId: string) {
    if (!this.workspaceServerService.server) {
      return throwError(() => new Error('No Server'));
    }
    return this.workspaceServerService.server.realtime.subscribe(
      'workspace.quota-state.changed',
      { workspaceId }
    );
  }
}
