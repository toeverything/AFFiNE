import { UserFriendlyError } from '@affine/error';
import {
  activateLicenseMutation,
  getLicenseQuery,
  getLicenseV028Query,
  installLicenseMutation,
  LicenseActivationMode,
  LicenseScopeKind,
  SubscriptionRecurring,
  SubscriptionVariant,
} from '@affine/graphql';
import { Framework } from '@toeverything/infra';
import { afterEach, describe, expect, test, vi } from 'vitest';

import { WorkspaceService } from '../../../workspace';
import { AuthService } from '../../services/auth';
import { FetchService } from '../../services/fetch';
import { GraphQLService } from '../../services/graphql';
import { SelfhostLicenseService } from '../../services/selfhost-license';
import { ServerService } from '../../services/server';
import { WorkspaceServerService } from '../../services/workspace-server';
import {
  isMissingV028LicenseFieldError,
  SelfhostLicenseStore,
} from '../selfhost-license';

const LEGACY_LICENSE = {
  __typename: 'License' as const,
  expiredAt: null,
  installedAt: '2026-12-28T00:00:00.000Z',
  quantity: 10,
  recurring: SubscriptionRecurring.Yearly,
  validatedAt: '2026-12-28T00:00:00.000Z',
  variant: SubscriptionVariant.Onetime,
};

function jsonResponse(status: number, body: unknown) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

function createRealPipelineStore(fetchImpl: ReturnType<typeof vi.fn>) {
  vi.stubGlobal('BUILD_CONFIG', {
    appVersion: '0.28.0',
    isNative: false,
    appBuildType: 'stable',
  });
  vi.stubGlobal('fetch', fetchImpl);
  const framework = new Framework();
  framework.service(ServerService, {
    server: {
      serverMetadata: { baseUrl: 'https://selfhost.example.com' },
    },
  } as any);
  framework.service(AuthService, {
    session: { revalidate: vi.fn() },
  } as any);
  framework.service(FetchService, [ServerService]);
  framework.service(GraphQLService, [FetchService]);
  const provider = framework.provider();
  const graphqlService = provider.get(GraphQLService);

  const wsFramework = new Framework();
  wsFramework.service(WorkspaceServerService, {
    server: { gql: graphqlService.gql },
  } as any);
  wsFramework.store(SelfhostLicenseStore, [WorkspaceServerService]);
  return wsFramework.provider().get(SelfhostLicenseStore);
}

function createService(getLicense: ReturnType<typeof vi.fn>) {
  const framework = new Framework();
  framework.store(SelfhostLicenseStore, { getLicense } as any);
  framework.service(WorkspaceService, {
    workspace: { id: 'ws-1' },
  } as any);
  framework.service(SelfhostLicenseService, [
    SelfhostLicenseStore,
    WorkspaceService,
  ]);
  return framework.provider().get(SelfhostLicenseService);
}

describe('SelfhostLicenseStore 0.27.5 / 0.27.6 real FetchService -> GraphQLService pipeline', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  test('mutations only select 0.27.5 legacy fields and getLicenseV028 uses unique op name', () => {
    for (const doc of [
      activateLicenseMutation.query,
      installLicenseMutation.query,
      getLicenseQuery.query,
    ]) {
      expect(doc).not.toContain('activationMode');
      expect(doc).not.toContain('readOnly');
      expect(doc).not.toContain('organization');
      expect(doc).not.toContain('scope');
    }
    expect(getLicenseV028Query.op).toBe('getLicenseV028');
    expect(getLicenseV028Query.query).toContain('query getLicenseV028(');
    expect(getLicenseV028Query.query).toContain('activationMode');
    expect(getLicenseV028Query.query).toContain('readOnly');
  });

  for (const [label, status, message] of [
    [
      'Node 0.27.5 HTTP 400',
      400,
      'Cannot query field "activationMode" on type "License".',
    ],
    [
      'Node 0.27.5 HTTP 200',
      200,
      'Cannot query field "activationMode" on type "License".',
    ],
    [
      'Rust async-graphql 0.27.6 HTTP 200',
      200,
      'Unknown field "activationMode" on type "License".',
    ],
  ] as const) {
    test(`getLicense falls back to legacy query on pure missing-field error (${label})`, async () => {
      const fetchMock = vi
        .fn()
        .mockResolvedValueOnce(
          jsonResponse(status, {
            data: null,
            errors: [{ message }],
          })
        )
        .mockResolvedValueOnce(
          jsonResponse(200, {
            data: { workspace: { license: LEGACY_LICENSE } },
          })
        );
      const store = createRealPipelineStore(fetchMock);

      const license = await store.getLicense('ws-compat');
      expect(license).toEqual(LEGACY_LICENSE);
      expect(fetchMock).toHaveBeenCalledTimes(2);
      const firstBody = JSON.parse(String(fetchMock.mock.calls[0][1].body));
      const secondBody = JSON.parse(String(fetchMock.mock.calls[1][1].body));
      expect(firstBody.operationName).toBe('getLicenseV028');
      expect(secondBody.operationName).toBe('getLicense');
    });
  }

  for (const status of [200, 400] as const) {
    test(`getLicense does NOT fall back on HTTP ${status} mixed [missing-field, Forbidden]`, async () => {
      const fetchMock = vi.fn().mockResolvedValueOnce(
        jsonResponse(status, {
          data: null,
          errors: [
            { message: 'Unknown field "activationMode" on type "License".' },
            {
              message: 'Forbidden',
              extensions: {
                status: 403,
                code: 'FORBIDDEN',
                name: 'FORBIDDEN',
                type: 'FORBIDDEN',
                message: 'Forbidden',
              },
            },
          ],
        })
      );
      const store = createRealPipelineStore(fetchMock);

      await expect(store.getLicense('ws-mixed-1')).rejects.toThrow();
      expect(fetchMock).toHaveBeenCalledTimes(1);
    });

    test(`getLicense does NOT fall back on HTTP ${status} mixed [Forbidden, missing-field]`, async () => {
      const fetchMock = vi.fn().mockResolvedValueOnce(
        jsonResponse(status, {
          data: null,
          errors: [
            {
              message: 'Forbidden',
              extensions: {
                status: 403,
                code: 'FORBIDDEN',
                name: 'FORBIDDEN',
                type: 'FORBIDDEN',
                message: 'Forbidden',
              },
            },
            { message: 'Unknown field "activationMode" on type "License".' },
          ],
        })
      );
      const store = createRealPipelineStore(fetchMock);

      await expect(store.getLicense('ws-mixed-2')).rejects.toThrow();
      expect(fetchMock).toHaveBeenCalledTimes(1);
    });
  }

  test('isMissingV028LicenseFieldError rejects non-200/400 status and missing raw errors', () => {
    expect(
      isMissingV028LicenseFieldError({
        httpStatus: 403,
        graphqlErrors: [
          { message: 'Unknown field "activationMode" on type "License".' },
        ],
      })
    ).toBe(false);
    expect(
      isMissingV028LicenseFieldError({
        httpStatus: 400,
        message: 'Unknown field "activationMode" on type "License".',
      })
    ).toBe(false);
  });
});

describe('SelfhostLicenseService state machine', () => {
  test('tracks hasLoaded$, clears stale license when null is returned, and marks error unconfirmed', async () => {
    const v028License = {
      ...LEGACY_LICENSE,
      activationMode: LicenseActivationMode.Online,
      scope: LicenseScopeKind.Workspace,
      organization: 'Acme Corp',
      readOnly: false,
    };
    const getLicense = vi
      .fn()
      .mockResolvedValueOnce(v028License)
      .mockResolvedValueOnce(null)
      .mockRejectedValue(
        UserFriendlyError.fromAny({
          status: 403,
          name: 'FORBIDDEN',
          type: 'FORBIDDEN',
          message: 'Forbidden',
        })
      );

    const service = createService(getLicense);

    expect(service.hasLoaded$.value).toBe(false);
    expect(service.license$.value).toBeNull();

    service.revalidate();
    await vi.waitFor(() => {
      expect(service.hasLoaded$.value).toBe(true);
      expect(service.isRevalidating$.value).toBe(false);
    });
    expect(service.license$.value).toEqual(v028License);

    // Deactivation / null response must clear the previously cached license.
    service.revalidate();
    await vi.waitFor(() => {
      expect(service.license$.value).toBeNull();
      expect(service.isRevalidating$.value).toBe(false);
    });
    expect(service.hasLoaded$.value).toBe(true);

    // Query error must keep state unconfirmed (hasLoaded$ = false, error$ != null).
    service.revalidate();
    await vi.waitFor(
      () => {
        expect(service.error$.value).toBeTruthy();
        expect(service.isRevalidating$.value).toBe(false);
      },
      { timeout: 5000 }
    );
    expect(service.hasLoaded$.value).toBe(false);
  });
});
