import type { UserQuotaStateSnapshot } from '@affine/realtime';
import { Framework } from '@toeverything/infra';
import { Subject } from 'rxjs';
import { describe, expect, test, vi } from 'vitest';

import { AuthService } from '../services/auth';
import { UserQuotaStore } from '../stores/user-quota';
import { UserQuota } from './user-quota';

const authService = {
  session: {
    ['account$']: {
      value: { id: 'user-1' },
    },
  },
} as unknown as AuthService;

function createQuotaState(
  overrides: Partial<UserQuotaStateSnapshot> = {}
): UserQuotaStateSnapshot {
  return {
    plan: 'pro',
    seatLimit: 10,
    blobLimit: 1024,
    storageQuota: 2048,
    usedStorageQuota: 512,
    historyPeriodSeconds: 30 * 24 * 60 * 60,
    copilotActionLimit: undefined,
    unlimitedCopilot: false,
    ...overrides,
  };
}

function createStore(
  overrides: Partial<UserQuotaStore>,
  eventSubject = new Subject<{ type: 'ready' } | { changed: true }>()
) {
  return {
    fetchUserQuotaState: vi.fn(),
    subscribeUserQuotaState: vi.fn(() => eventSubject),
    ...overrides,
  } as unknown as UserQuotaStore;
}

function createEntity(store: UserQuotaStore) {
  const framework = new Framework();
  framework
    .service(AuthService, authService)
    .store(UserQuotaStore, store)
    .entity(UserQuota, [AuthService, UserQuotaStore]);

  return framework.provider().createEntity(UserQuota);
}

describe('UserQuota', () => {
  test('projects user quota state', async () => {
    const store = createStore({
      fetchUserQuotaState: vi
        .fn()
        .mockResolvedValue(
          createQuotaState({ seatLimit: 9, usedStorageQuota: 512 })
        ),
    });
    const quota = createEntity(store);

    quota.revalidate();
    await vi.waitFor(() => expect(quota.used$.value).toBe(512));
    expect(quota.quota$.value?.humanReadable.historyPeriod).toBe('30 days');
    expect(quota.quota$.value?.memberLimit).toBe(9);
    expect(store.fetchUserQuotaState).toHaveBeenCalledTimes(1);
    expect(store.subscribeUserQuotaState).toHaveBeenCalledTimes(1);
    quota.dispose();
  });

  test('clears previous error on retry and recovers after subscription failure', async () => {
    const firstEvents$ = new Subject<{ type: 'ready' } | { changed: true }>();
    const secondEvents$ = new Subject<{ type: 'ready' } | { changed: true }>();
    let resolveRetry: (value: UserQuotaStateSnapshot) => void = () => {};
    const store = createStore({
      fetchUserQuotaState: vi
        .fn()
        .mockRejectedValueOnce(new Error('timeout'))
        .mockImplementationOnce(
          () =>
            new Promise<UserQuotaStateSnapshot>(resolve => {
              resolveRetry = resolve;
            })
        ),
      subscribeUserQuotaState: vi
        .fn()
        .mockReturnValueOnce(firstEvents$)
        .mockReturnValueOnce(secondEvents$),
    });
    const quota = createEntity(store);

    quota.revalidate();
    await vi.waitFor(() => expect(quota.error$.value).toBeInstanceOf(Error));
    firstEvents$.error(new Error('socket failed'));

    quota.revalidate();
    expect(quota.error$.value).toBeNull();
    expect(quota.isRevalidating$.value).toBe(true);
    expect(store.subscribeUserQuotaState).toHaveBeenCalledTimes(2);

    resolveRetry(createQuotaState({ storageQuota: 0, usedStorageQuota: 0 }));
    await vi.waitFor(() => expect(quota.percent$.value).toBe(0));
    expect(quota.maxFormatted$.value).toBe('0 B');
    expect(quota.usedFormatted$.value).toBe('0 B');
    quota.dispose();
  });
});
