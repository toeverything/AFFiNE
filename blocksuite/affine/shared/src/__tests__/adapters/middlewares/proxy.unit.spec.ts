import { effect } from '@preact/signals-core';
import { describe, expect, it, vi } from 'vitest';

import {
  ImageProxyService,
  isImageProxyURL,
} from '../../../adapters/middlewares/proxy';

describe('ImageProxyService', () => {
  it('notifies signal observers when setImageProxyURL updates the endpoint', () => {
    const service = new ImageProxyService({} as never);
    const urls: string[] = [];

    const dispose = effect(() => {
      urls.push(service.buildUrl('https://example.com/icon.png'));
    });

    service.setImageProxyURL(
      'https://selfhosted.example/api/worker/image-proxy'
    );
    dispose();

    expect(urls).toHaveLength(2);
    expect(urls[1]).toBe(
      'https://selfhosted.example/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Ficon.png'
    );
  });

  it('recognizes relative image proxy URLs even when location.origin is opaque null', () => {
    const originalLocation = globalThis.location;
    vi.stubGlobal('location', { origin: 'null' });
    try {
      expect(
        isImageProxyURL(
          '/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Fa.png'
        )
      ).toBe(true);
    } finally {
      vi.stubGlobal('location', originalLocation);
    }
  });
});
