import {
  customImageProxyMiddleware,
  ImageProxyService,
} from '@blocksuite/affine/shared/adapters';
import {
  LinkPreviewCacheIdentifier,
  type LinkPreviewCacheProvider,
  LinkPreviewService,
  LinkPreviewServiceIdentifier,
} from '@blocksuite/affine/shared/services';
import { LifeCycleWatcher } from '@blocksuite/affine/std';
import { type ExtensionType } from '@blocksuite/affine/store';
import type { Container } from '@blocksuite/global/di';
import type { FrameworkProvider } from '@toeverything/infra';

import { ServerService } from '../../../modules/cloud/services/server';

const LINK_PREVIEW_PATH = '/api/worker/link-preview';
const IMAGE_PROXY_PATH = '/api/worker/image-proxy';

function resolveWorkerEndpoint(
  value: string,
  baseUrl: string,
  pathname: string
) {
  if (!value.trim()) return null;
  try {
    const endpoint = new URL(value, baseUrl);
    return endpoint.pathname === pathname ? endpoint.toString() : null;
  } catch {
    return null;
  }
}

export function resolveLinkPreviewEndpoint(value: string, baseUrl: string) {
  return resolveWorkerEndpoint(value, baseUrl, LINK_PREVIEW_PATH);
}

export function resolveImageProxyEndpoint(value: string, baseUrl: string) {
  return resolveWorkerEndpoint(value, baseUrl, IMAGE_PROXY_PATH);
}

class AffineLinkPreviewService extends LinkPreviewService {
  constructor(endpoint: string | null, cache: LinkPreviewCacheProvider) {
    super(cache, createAffineLinkPreviewFetch(BUILD_CONFIG.appVersion));
    this.setEndpoint(endpoint);
  }
}

export function createAffineLinkPreviewFetch(
  version: string,
  fetcher: typeof globalThis.fetch = globalThis.fetch
): typeof globalThis.fetch {
  return (input, init) => {
    const headers = new Headers(init?.headers);
    if (version) headers.set('x-affine-version', version);
    return fetcher(input, { ...init, headers });
  };
}

/**
 * Patch the link preview service, set the endpoint and cache
 * @param framework
 * @returns
 */
export function patchLinkPreviewService(
  framework: FrameworkProvider
): ExtensionType {
  const server = framework.get(ServerService).server;
  const linkPreviewUrl = resolveLinkPreviewEndpoint(
    BUILD_CONFIG.linkPreviewUrl,
    server.baseUrl
  );

  return {
    setup: (di: Container) => {
      di.override(LinkPreviewServiceIdentifier, provider => {
        return new AffineLinkPreviewService(
          linkPreviewUrl,
          provider.get(LinkPreviewCacheIdentifier)
        );
      });
    },
  };
}

export function patchImageProxyService(
  framework: FrameworkProvider
): ExtensionType {
  const server = framework.get(ServerService).server;
  const imageProxyUrl = resolveImageProxyEndpoint(
    BUILD_CONFIG.imageProxyUrl,
    server.baseUrl
  );

  class AffineImageProxyLifeCycleWatcher extends LifeCycleWatcher {
    static override key = 'affine-image-proxy';

    override created() {
      if (!imageProxyUrl) return;
      this.std.store
        .getOptional(ImageProxyService)
        ?.setImageProxyURL(imageProxyUrl);
      this.std.clipboard.use(customImageProxyMiddleware(imageProxyUrl));
    }
  }

  return AffineImageProxyLifeCycleWatcher;
}
