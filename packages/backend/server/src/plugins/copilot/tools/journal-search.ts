import { z } from 'zod';

import type { BackendRuntimeProvider } from '../../../core/backend-runtime';
import { toolError } from './error';
import { defineTool } from './tool';
import type { CopilotChatOptions, DocSource, DocumentScope } from './types';

export const createJournalSearchTool = (
  runtime: Pick<BackendRuntimeProvider, 'searchJournals'>,
  options: CopilotChatOptions,
  scope?: DocumentScope
) =>
  defineTool({
    description:
      'Find readable journal entries by their calendar date, newest first. Omit date for recent entries. Returns one entry by default.',
    inputSchema: z
      .object({
        date: z
          .string()
          .date()
          .optional()
          .describe('Exact journal date in YYYY-MM-DD format.'),
        limit: z.number().int().min(1).max(20).optional(),
      })
      .strict(),
    execute: async ({ date, limit = 1 }) => {
      if (!options?.workspace || !options.user) {
        return toolError(
          'Journal Search Failed',
          'Missing workspace or user.',
          {
            code: 'INVALID_CONTEXT',
            retryable: false,
          }
        );
      }
      const workspaceId = options.workspace;
      const ids = scope?.allowedDocIds;
      const entries =
        ids?.length === 0
          ? []
          : await runtime.searchJournals(
              workspaceId,
              options.user,
              limit,
              date,
              ids && [...ids]
            );
      return {
        hits: entries.map(({ docId, journalDate }) => ({
          doc_id: docId,
          journal_date: journalDate,
          source: {
            type: 'document',
            workspace_id: workspaceId,
            doc_id: docId,
            title: '',
          } satisfies DocSource,
        })),
      };
    },
  });
