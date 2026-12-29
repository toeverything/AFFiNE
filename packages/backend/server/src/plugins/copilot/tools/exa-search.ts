import Exa from 'exa-js';
import { z } from 'zod';

import { Config } from '../../../base';
import { toolError } from './error';
import { defineTool } from './tool';

export const createExaSearchTool = (config: Config) => {
  return defineTool({
    description:
      'Search the web using Exa, one of the best web search APIs for AI',
    inputSchema: z.object({
      query: z.string().describe('The query to search the web for.'),
      mode: z
        .enum(['MUST', 'AUTO'])
        .describe('The mode to search the web for.'),
    }),
    execute: async ({ query, mode }) => {
      try {
        const { key, baseURL } = config.copilot.exa;
        const exa = new Exa(key, baseURL || undefined);
        const result = await exa.search(query, {
          contents: {
            summary: true,
            livecrawl: mode === 'MUST' ? 'always' : undefined,
          },
          numResults: 10,
        });
        return result.results.map(data => ({
          title: data.title,
          url: data.url,
          content: data.summary,
          favicon: data.favicon,
          publishedDate: data.publishedDate,
          author: data.author,
        }));
      } catch (e: any) {
        return toolError('Exa Search Failed', e.message);
      }
    },
  });
};
