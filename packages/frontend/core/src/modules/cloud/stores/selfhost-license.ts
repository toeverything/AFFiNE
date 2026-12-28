import {
  activateLicenseMutation,
  deactivateLicenseMutation,
  getLicenseQuery,
  getLicenseV028Query,
  installLicenseMutation,
  type LicenseBodyFragment,
  type LicenseBodyV028Fragment,
} from '@affine/graphql';
import { Store } from '@toeverything/infra';

import type { WorkspaceServerService } from '../services/workspace-server';

export type SelfhostLicense = LicenseBodyFragment &
  Partial<
    Pick<
      LicenseBodyV028Fragment,
      'activationMode' | 'scope' | 'organization' | 'readOnly'
    >
  >;

const V028_LICENSE_FIELDS = new Set([
  'activationMode',
  'scope',
  'organization',
  'readOnly',
]);

function isSingleMissingV028LicenseFieldMessage(message: unknown): boolean {
  if (typeof message !== 'string') {
    return false;
  }
  const lower = message.toLowerCase();
  const isMissing =
    lower.includes('cannot query field') ||
    lower.includes('is not defined by type') ||
    lower.includes('unknown field');
  if (!isMissing) {
    return false;
  }
  const words = message
    .split(/\s+/)
    .map(word => word.replace(/^["'`.,?]+|["'`.,?]+$/g, ''));
  const fieldAt = words.findIndex(word => word.toLowerCase() === 'field');
  if (fieldAt === -1) {
    return false;
  }
  const namedField = words[fieldAt + 1];
  const typeOffset = words
    .slice(fieldAt)
    .findIndex(word => word.toLowerCase() === 'type');
  const namedType =
    typeOffset === -1 ? undefined : words[fieldAt + typeOffset + 1];
  return (
    typeof namedField === 'string' &&
    V028_LICENSE_FIELDS.has(namedField) &&
    namedType === 'License'
  );
}

const AUTH_ERROR_NAMES = new Set([
  'FORBIDDEN',
  'UNAUTHORIZED',
  'AUTHENTICATION_REQUIRED',
]);

function isAuthErrorLike(item: unknown): boolean {
  if (!item || typeof item !== 'object') {
    return false;
  }
  const obj = item as {
    status?: unknown;
    name?: unknown;
    type?: unknown;
    extensions?: {
      status?: unknown;
      name?: unknown;
      type?: unknown;
    };
  };
  if (
    obj.status === 401 ||
    obj.status === 403 ||
    obj.extensions?.status === 401 ||
    obj.extensions?.status === 403
  ) {
    return true;
  }
  return (
    (typeof obj.name === 'string' && AUTH_ERROR_NAMES.has(obj.name)) ||
    (typeof obj.type === 'string' && AUTH_ERROR_NAMES.has(obj.type)) ||
    (typeof obj.extensions?.name === 'string' &&
      AUTH_ERROR_NAMES.has(obj.extensions.name)) ||
    (typeof obj.extensions?.type === 'string' &&
      AUTH_ERROR_NAMES.has(obj.extensions.type))
  );
}

export function isMissingV028LicenseFieldError(error: unknown): boolean {
  if (!error || typeof error !== 'object') {
    return false;
  }
  const record = error as {
    httpStatus?: unknown;
    status?: unknown;
    name?: unknown;
    type?: unknown;
    graphqlErrors?: unknown;
    errors?: unknown;
    originError?: {
      httpStatus?: unknown;
      status?: unknown;
      graphqlErrors?: unknown;
      errors?: unknown;
    };
  };
  const httpStatus =
    typeof record.httpStatus === 'number'
      ? record.httpStatus
      : typeof record.originError?.httpStatus === 'number'
        ? record.originError.httpStatus
        : typeof record.status === 'number'
          ? record.status
          : undefined;
  if (httpStatus !== 200 && httpStatus !== 400) {
    return false;
  }
  if (isAuthErrorLike(record)) {
    return false;
  }
  const rawErrors = Array.isArray(record.graphqlErrors)
    ? record.graphqlErrors
    : Array.isArray(record.errors)
      ? record.errors
      : Array.isArray(record.originError?.graphqlErrors)
        ? record.originError.graphqlErrors
        : Array.isArray(record.originError?.errors)
          ? record.originError.errors
          : null;
  if (!rawErrors || rawErrors.length === 0) {
    return false;
  }
  return rawErrors.every(
    item =>
      item &&
      typeof item === 'object' &&
      !isAuthErrorLike(item) &&
      isSingleMissingV028LicenseFieldMessage(
        (item as { message?: unknown }).message
      )
  );
}

export class SelfhostLicenseStore extends Store {
  constructor(private readonly workspaceServerService: WorkspaceServerService) {
    super();
  }

  async getLicense(
    workspaceId: string,
    signal?: AbortSignal
  ): Promise<SelfhostLicense | null> {
    if (!this.workspaceServerService.server) {
      throw new Error('No Server');
    }
    try {
      const data = await this.workspaceServerService.server.gql({
        query: getLicenseV028Query,
        variables: {
          workspaceId: workspaceId,
        },
        context: {
          signal,
        },
      });

      return data.workspace.license;
    } catch (error) {
      if (!isMissingV028LicenseFieldError(error)) {
        throw error;
      }
      const data = await this.workspaceServerService.server.gql({
        query: getLicenseQuery,
        variables: {
          workspaceId: workspaceId,
        },
        context: {
          signal,
        },
      });

      return data.workspace.license;
    }
  }

  async activate(workspaceId: string, license: string, signal?: AbortSignal) {
    if (!this.workspaceServerService.server) {
      throw new Error('No Server');
    }
    const data = await this.workspaceServerService.server.gql({
      query: activateLicenseMutation,
      variables: {
        workspaceId: workspaceId,
        license: license,
      },
      context: {
        signal,
      },
    });

    return data.activateLicense;
  }

  async deactivate(workspaceId: string, signal?: AbortSignal) {
    if (!this.workspaceServerService.server) {
      throw new Error('No Server');
    }
    const data = await this.workspaceServerService.server.gql({
      query: deactivateLicenseMutation,
      variables: {
        workspaceId: workspaceId,
      },
      context: {
        signal,
      },
    });

    return data.deactivateLicense;
  }

  async installLicense(
    workspaceId: string,
    license: File,
    signal?: AbortSignal
  ) {
    if (!this.workspaceServerService.server) {
      throw new Error('No Server');
    }
    const data = await this.workspaceServerService.server.gql({
      query: installLicenseMutation,
      variables: {
        workspaceId: workspaceId,
        license: license,
      },
      context: {
        signal,
      },
    });

    return data.installLicense;
  }
}
