import { Store } from '@toeverything/infra';

import type { ServerRealtimeService } from '../services/realtime';

export class UserQuotaStore extends Store {
  constructor(private readonly serverRealtimeService: ServerRealtimeService) {
    super();
  }

  async fetchUserQuotaState(abortSignal?: AbortSignal) {
    const response = await this.serverRealtimeService.request(
      'user.quota-state.get',
      {},
      { signal: abortSignal, timeoutMs: 10000 }
    );
    return response.state;
  }

  subscribeUserQuotaState() {
    return this.serverRealtimeService.subscribe('user.quota-state.changed', {});
  }
}
