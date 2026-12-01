import { Store } from '@toeverything/infra';
import { throwError } from 'rxjs';

import type { WorkspaceServerService } from '../../cloud';
import { mapWorkspaceMemberSnapshot } from './realtime-mappers';

export class MemberSearchStore extends Store {
  constructor(private readonly workspaceServerService: WorkspaceServerService) {
    super();
  }

  async getMembersByEmailOrName(
    workspaceId: string,
    query?: string,
    skip?: number,
    take?: number,
    signal?: AbortSignal
  ) {
    if (!this.workspaceServerService.server) {
      throw new Error('No Server');
    }
    return await this.workspaceServerService.server.realtime
      .request(
        'workspace.members.get',
        { workspaceId, skip, take, query },
        { signal, timeoutMs: 10000 }
      )
      .then(data => ({
        ...data,
        members: data.members.map(mapWorkspaceMemberSnapshot),
      }));
  }

  subscribeMembers(workspaceId: string) {
    if (!this.workspaceServerService.server) {
      return throwError(() => new Error('No Server'));
    }
    return this.workspaceServerService.server.realtime.subscribe(
      'workspace.members.changed',
      {
        workspaceId,
      }
    );
  }
}
