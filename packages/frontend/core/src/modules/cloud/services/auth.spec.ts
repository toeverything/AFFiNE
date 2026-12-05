import { GlobalDialogService } from '@affine/core/modules/dialogs';
import { Framework, LiveData } from '@toeverything/infra';
import { describe, expect, test, vi } from 'vitest';

import { UrlService } from '../../url';
import { AuthSession } from '../entities/session';
import { AuthStore } from '../stores/auth';
import { createUnsupportedServerVersionError } from '../stores/server-config';
import { AuthService } from './auth';
import { FetchService } from './fetch';
import { ServerRealtimeService } from './realtime';
import { ServerService } from './server';

function createAuthService({
  clearSession = vi.fn().mockResolvedValue(undefined),
  serverVersion = '0.27.5',
  refreshConfig = vi.fn(),
}: {
  clearSession?: () => Promise<void>;
  serverVersion?: string | null;
  refreshConfig?: ReturnType<typeof vi.fn>;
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
    signInPassword: vi.fn().mockResolvedValue(null),
    signInMagicLink: vi.fn().mockResolvedValue(undefined),
    checkUserByEmail: vi.fn().mockResolvedValue({ methods: {} }),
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
      server: {
        id: 'test-server',
        config$: new LiveData({ type: 'cloud', version: serverVersion }),
        refreshConfig,
      },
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
    refreshConfig,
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

describe('AuthService server version gate', () => {
  test.each([
    ['a cached supported version', '0.27.5', null, false],
    ['a fresh supported beta version', null, '0.27.5-beta.5', true],
    [
      'a fresh supported canary version',
      '0.27.4',
      '2026.11.30-canary.907',
      true,
    ],
  ])(
    'signs in with %s',
    async (_name, cachedVersion, freshVersion, fetchesConfig) => {
      const refreshConfig = vi
        .fn()
        .mockResolvedValue({ version: freshVersion });
      const { service, store } = createAuthService({
        serverVersion: cachedVersion,
        refreshConfig,
      });

      await service.signInPassword({
        email: 'lin@example.com',
        password: 'password',
      });

      expect(store.signInPassword).toHaveBeenCalledOnce();
      expect(refreshConfig).toHaveBeenCalledTimes(fetchesConfig ? 1 : 0);
      if (fetchesConfig) {
        expect(refreshConfig).toHaveBeenCalledWith(expect.any(AbortSignal));
      }
    }
  );

  test.each([
    [
      'checkUserByEmail',
      (service: AuthService) => service.checkUserByEmail('lin@example.com'),
      'checkUserByEmail',
    ],
    [
      'signInPassword',
      (service: AuthService) =>
        service.signInPassword({
          email: 'lin@example.com',
          password: 'password',
        }),
      'signInPassword',
    ],
    [
      'signInMagicLink',
      (service: AuthService) =>
        service.signInMagicLink('lin@example.com', '123456', false),
      'signInMagicLink',
    ],
  ] as const)(
    'rejects %s on a server older than 0.27.5',
    async (_name, signIn, storeMethod) => {
      const refreshConfig = vi
        .fn()
        .mockRejectedValue(createUnsupportedServerVersionError('0.27.4'));
      const { service, store } = createAuthService({
        serverVersion: '0.27.4',
        refreshConfig,
      });

      await expect(signIn(service)).rejects.toMatchObject({
        name: 'UNSUPPORTED_SERVER_VERSION',
      });
      expect(store[storeMethod]).not.toHaveBeenCalled();
    }
  );
});
