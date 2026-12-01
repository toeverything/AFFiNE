/**
 * @vitest-environment happy-dom
 */
import { ImageProxyService } from '@blocksuite/affine/shared/adapters';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

import { ChatContentStreamObjects } from '../../ai-message-content/stream-objects';
import { ToolResultCard } from '../tool-result-card';
import { WebCrawlTool } from '../web-crawl';
import { WebSearchTool } from '../web-search';

function defineOnce(name: string, ctor: CustomElementConstructor) {
  if (!customElements.get(name)) {
    customElements.define(name, ctor);
  }
}

describe('AI tool result image proxy', () => {
  beforeEach(() => {
    vi.unstubAllGlobals();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  test('uses the editor ImageProxyService URL and anonymous CORS on web tool favicons', async () => {
    defineOnce('tool-result-card', ToolResultCard);
    defineOnce('web-search-tool', WebSearchTool);
    defineOnce('web-crawl-tool', WebCrawlTool);
    defineOnce('chat-content-stream-objects', ChatContentStreamObjects);

    const imageProxyService = new ImageProxyService({} as never);
    imageProxyService.setImageProxyURL(
      'https://selfhosted.example/api/worker/image-proxy'
    );

    const stream = document.createElement(
      'chat-content-stream-objects'
    ) as ChatContentStreamObjects;
    stream.host = {
      std: {
        getOptional: (token: unknown) =>
          token === ImageProxyService ? imageProxyService : undefined,
      },
    } as never;
    stream.answer = [
      {
        type: 'tool-result',
        toolCallId: 'call_search_1',
        toolName: 'web_search_exa',
        args: { query: 'affine' },
        result: [
          {
            title: 'Example',
            url: 'https://example.com',
            content: 'Snippet',
            favicon: 'https://example.com/favicon.png',
            publishedDate: '2026-01-01',
            author: 'Author',
          },
        ],
      },
      {
        type: 'tool-result',
        toolCallId: 'call_crawl_1',
        toolName: 'web_crawl_exa',
        args: { url: 'https://example.com' },
        result: [
          {
            title: 'Example Page',
            url: 'https://example.com',
            content: 'Body',
            favicon: 'https://example.com/crawl-icon.png',
            publishedDate: '2026-01-01',
            author: 'Author',
          },
        ],
      },
    ];

    document.body.append(stream);
    await stream.updateComplete;
    const webSearch = stream.querySelector<WebSearchTool>('web-search-tool');
    const webCrawl = stream.querySelector<WebCrawlTool>('web-crawl-tool');
    expect(webSearch).toBeTruthy();
    expect(webCrawl).toBeTruthy();
    await webSearch!.updateComplete;
    await webCrawl!.updateComplete;

    const searchCard =
      webSearch!.querySelector<ToolResultCard>('tool-result-card');
    const crawlCard =
      webCrawl!.querySelector<ToolResultCard>('tool-result-card');
    expect(searchCard).toBeTruthy();
    expect(crawlCard).toBeTruthy();
    await Promise.all([searchCard!.updateComplete, crawlCard!.updateComplete]);

    const searchImgs = [...searchCard!.querySelectorAll('img')];
    const crawlImgs = [...crawlCard!.querySelectorAll('img')];
    expect(searchImgs.length).toBeGreaterThanOrEqual(1);
    expect(crawlImgs.length).toBeGreaterThanOrEqual(1);

    for (const img of searchImgs) {
      expect(img.getAttribute('src')).toBe(
        'https://selfhosted.example/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Ffavicon.png'
      );
      expect(img.getAttribute('crossorigin')).toBe('anonymous');
    }
    for (const img of crawlImgs) {
      expect(img.getAttribute('src')).toBe(
        'https://selfhosted.example/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Fcrawl-icon.png'
      );
      expect(img.getAttribute('crossorigin')).toBe('anonymous');
    }

    const searchImg = searchImgs[0];
    const searchFallback = searchImg.nextElementSibling as HTMLDivElement;
    searchImg.dispatchEvent(new Event('error'));
    expect(searchImg.style.display).toBe('none');
    expect(searchFallback.style.display).toBe('block');

    imageProxyService.setImageProxyURL(
      'https://updated-selfhosted.example/api/worker/image-proxy'
    );
    await stream.updateComplete;
    await Promise.all([webSearch!.updateComplete, webCrawl!.updateComplete]);
    await Promise.all([searchCard!.updateComplete, crawlCard!.updateComplete]);

    expect(searchImg.getAttribute('src')).toBe(
      'https://updated-selfhosted.example/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Ffavicon.png'
    );
    expect(crawlImgs[0].getAttribute('src')).toBe(
      'https://updated-selfhosted.example/api/worker/image-proxy?url=https%3A%2F%2Fexample.com%2Fcrawl-icon.png'
    );

    searchImg.dispatchEvent(new Event('load'));
    expect(searchImg.style.display).toBe('');
    expect(searchFallback.style.display).toBe('none');

    stream.remove();
  });
});
