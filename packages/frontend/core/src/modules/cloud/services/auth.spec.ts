import { GlobalDialogService } from '@affine/core/modules/dialogs';
import { Framework, LiveData } from '@toeverything/infra';
import { describe, expect, test, vi } from 'vitest';

import { UrlService } from '../../url';
import { AuthSession } from '../entities/session';
import { AuthStore } from '../stores/auth';
import { AuthService } from './auth';
import { FetchService } from './fetch';
import { ServerRealtimeService } from './realtime';
import { ServerService } from './server';

function createAuthService({
  clearSession = vi.fn().mockResolvedValue(undefined),
}: {
  clearSession?: () => Promise<void>;
} = {}) {
  const cachedSession$ = new LiveData<{
    account: { id: string; label: string; email: string };
  } | null>({
    account: {
      id: 'user-1',
      label: 'Lin',
      email: 'lin@example.com',
    },
  });

  const store = {
    watchCachedAuthSession: vi.fn(() => cachedSession$.asObservable()),
    getCachedAuthSession: vi.fn(() => cachedSession$.value),
    setCachedAuthSession: vi.fn(session => {
      cachedSession$.next(session);
    }),
    fetchSession: vi.fn().mockResolvedValue({ user: null }),
    deleteAccount: vi.fn().mockResolvedValue({ success: true }),
    clearSession,
  };
  const dialogService = {
    open: vi.fn(),
  };

  const framework = new Framework();
  framework
    .service(FetchService, {} as any)
    .store(AuthStore, store as any)
    .service(UrlService, {} as any)
    .service(GlobalDialogService, dialogService as any)
    .service(ServerRealtimeService, {
      subscribe: vi.fn(() => ({ subscribe: () => ({ unsubscribe: vi.fn() }) })),
    } as any)
    .service(ServerService, {
      server: { id: 'test-server', config$: new LiveData({ type: 'cloud' }) },
    } as any)
    .entity(AuthSession, [AuthStore])
    .service(AuthService, [
      FetchService,
      AuthStore,
      UrlService,
      GlobalDialogService,
      ServerRealtimeService,
      ServerService,
    ]);

  return {
    service: framework.provider().get(AuthService),
    store,
    dialogService,
  };
}

describe('AuthService.deleteAccount', () => {
  test.each([
    [
      'clears native session after account deletion',
      vi.fn().mockResolvedValue(undefined),
      false,
    ],
    [
      'resolves and still clears cached session and opens dialog when clearSession fails',
      vi.fn().mockRejectedValue(new Error('keychain busy')),
      true,
    ],
  ])('%s', async (_name, clearSession, expectsErrorLog) => {
    const consoleErrorSpy = vi
      .spyOn(console, 'error')
      .mockImplementation(() => {});
    try {
      const { service, store, dialogService } = createAuthService({
        clearSession,
      });
      const revalidateSpy = vi.spyOn(service.session, 'revalidate');

      await expect(service.deleteAccount()).resolves.toEqual({ success: true });

      expect(store.deleteAccount).toHaveBeenCalledOnce();
      expect(clearSession).toHaveBeenCalledOnce();
      expect(store.setCachedAuthSession).toHaveBeenCalledWith(null);
      expect(revalidateSpy).toHaveBeenCalledOnce();
      expect(dialogService.open).toHaveBeenCalledWith('deleted-account', {});
      if (expectsErrorLog) {
        expect(consoleErrorSpy).toHaveBeenCalledWith(
          'Failed to clear session after account deletion',
          expect.any(Error)
        );
      } else {
        expect(consoleErrorSpy).not.toHaveBeenCalled();
      }
    } finally {
      consoleErrorSpy.mockRestore();
    }
  });
});
