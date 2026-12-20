import { expect } from '@playwright/test';

// waitForFunction treats the Promise returned by an async predicate as
// truthy, even when the resolved value is false. Poll the actual hits.
export async function assertIndexed(page, context, query, id, expected = true) {
  let match;
  const results = expect.poll(
    async () => {
      const hits = await page.evaluate(
        async ({ context, query }) => {
          const ctx = window[context];
          return ctx.search.query(ctx.workspaces.current, query);
        },
        { context, query }
      );
      match = hits.find(hit => hit.blockId === id);
      return hits.map(hit => hit.blockId);
    },
    { timeout: 45000, intervals: [250, 500, 1000] }
  );
  if (expected) {
    await results.toContain(id);
    console.log('DocsSearchService matched', query, match);
  } else {
    await results.not.toContain(id);
    console.log('DocsSearchService removed', query, id);
  }
}
