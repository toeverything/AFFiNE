/**
 * @vitest-environment happy-dom
 */
import 'fake-indexeddb/auto';

import { getStoreManager } from '@affine/core/blocksuite/manager/store';
import { ServerService } from '@affine/core/modules/cloud/services/server';
import {
  ExportManager,
  ExportManagerExtension,
} from '@blocksuite/affine/blocks/surface';
import { ViewExtensionManager } from '@blocksuite/affine/ext-loader';
import { ImageProxyService } from '@blocksuite/affine/shared/adapters';
import {
  LinkPreviewCache,
  LinkPreviewService,
  LinkPreviewServiceIdentifier,
} from '@blocksuite/affine/shared/services';
import { BlockStdScope } from '@blocksuite/affine/std';
import { TestWorkspace } from '@blocksuite/affine/store/test';
import { Framework } from '@toeverything/infra';
import { describe, expect, test } from 'vitest';

import { AffineLinkPreviewExtension } from '../index';
import {
  resolveImageProxyEndpoint,
  resolveLinkPreviewEndpoint,
} from '../link-preview-service';

function withoutUrlCanParse<T>(fn: () => T): T {
  const original = Object.getOwnPropertyDescriptor(URL, 'canParse');
  Object.defineProperty(URL, 'canParse', {
    value: undefined,
    configurable: true,
    writable: true,
  });
  try {
    return fn();
  } finally {
    if (original) {
      Object.defineProperty(URL, 'canParse', original);
    } else {
      Reflect.deleteProperty(URL, 'canParse');
    }
  }
}

function createSelfHostedFramework(baseUrl: string) {
  const framework = new Framework();
  framework.service(ServerService, {
    server: {
      baseUrl,
    },
  } as unknown as ServerService);
  return framework.provider();
}

describe('AffineLinkPreviewExtension', () => {
  test('configures link preview, image proxy, clipboard middleware, and export manager before render', () => {
    const framework = createSelfHostedFramework('https://selfhosted.example');
    const viewManager = new ViewExtensionManager([AffineLinkPreviewExtension]);
    viewManager.configure(AffineLinkPreviewExtension, { framework });

    const collection = new TestWorkspace({ id: 'test-workspace' });
    collection.meta.initialize();
    const store = collection.createDoc('test-doc').getStore({
      extensions: getStoreManager().config.init().value.get('store'),
    });

    const std = new BlockStdScope({
      store,
      extensions: [
        LinkPreviewCache,
        LinkPreviewService,
        ExportManagerExtension,
        ...viewManager.get('page'),
      ],
    });

    expect(std.get(LinkPreviewServiceIdentifier).endpoint).toBe(
      'https://selfhosted.example/api/worker/link-preview'
    );
    expect(store.get(ImageProxyService).imageProxyURL).toBe(
      'https://selfhosted.example/api/worker/image-proxy'
    );

    expect(std.clipboard.configs.get('imageProxy')).toBe(
      'https://selfhosted.example/api/worker/image-proxy'
    );

    const exportManager = new ExportManager(std);
    expect(
      (
        exportManager as unknown as {
          _imageProxyEndpoint?: string;
          _exportOptions: { imageProxyEndpoint: string };
        }
      )._imageProxyEndpoint ??
        (
          exportManager as unknown as {
            _exportOptions: { imageProxyEndpoint: string };
          }
        )._exportOptions.imageProxyEndpoint
    ).toBe('https://selfhosted.example/api/worker/image-proxy');
  });

  test.each([
    ['', null],
    ['   ', null],
    ['/', null],
    [
      '/api/worker/image-proxy',
      'https://selfhosted.example/api/worker/image-proxy',
    ],
    [
      'https://proxy.example/api/worker/image-proxy',
      'https://proxy.example/api/worker/image-proxy',
    ],
  ])('validates configured image proxy endpoint %j', (value, expected) => {
    expect(resolveImageProxyEndpoint(value, 'https://selfhosted.example')).toBe(
      expected
    );
  });

  test.each([
    [
      'image-proxy',
      'https://selfhosted.example',
      '/api/worker/image-proxy',
      'https://selfhosted.example/api/worker/image-proxy',
    ],
    [
      'link-preview',
      'https://selfhosted.example',
      '/api/worker/link-preview',
      'https://selfhosted.example/api/worker/link-preview',
    ],
    ['image-proxy', 'not-a-valid-base', '/api/worker/image-proxy', null],
    ['link-preview', 'not-a-valid-base', '/api/worker/link-preview', null],
    ['image-proxy', 'https://selfhosted.example', '   ', null],
    ['link-preview', 'https://selfhosted.example', '/', null],
  ])(
    'resolves %s endpoint without URL.canParse (%j, %j)',
    (kind, baseUrl, value, expected) => {
      const result = withoutUrlCanParse(() =>
        kind === 'link-preview'
          ? resolveLinkPreviewEndpoint(value, baseUrl)
          : resolveImageProxyEndpoint(value, baseUrl)
      );
      expect(result).toBe(expected);
    }
  );
});
