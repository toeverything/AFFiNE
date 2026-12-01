import {
  type UpdateUserSettingsInput,
  updateUserSettingsMutation,
} from '@affine/graphql';
import type { UserSettingsSnapshot } from '@affine/realtime';
import { Store } from '@toeverything/infra';

import type { GraphQLService } from '../services/graphql';
import type { ServerRealtimeService } from '../services/realtime';

export type UserSettings = UserSettingsSnapshot;

export type { UpdateUserSettingsInput };

export class UserSettingsStore extends Store {
  constructor(
    private readonly gqlService: GraphQLService,
    private readonly serverRealtimeService: ServerRealtimeService
  ) {
    super();
  }

  async getUserSettings(
    signal?: AbortSignal
  ): Promise<UserSettings | undefined> {
    const { settings } = await this.serverRealtimeService.request(
      'user.settings.get',
      {},
      { signal, timeoutMs: 10000 }
    );
    return settings;
  }

  subscribeUserSettings() {
    return this.serverRealtimeService.subscribe('user.settings.changed', {});
  }

  async updateUserSettings(settings: UpdateUserSettingsInput) {
    await this.gqlService.gql({
      query: updateUserSettingsMutation,
      variables: {
        input: settings,
      },
    });
  }
}
