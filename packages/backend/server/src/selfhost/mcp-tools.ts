import z from 'zod/v3';
import { zodToJsonSchema } from 'zod-to-json-schema';

import type { WorkspaceMcpToolDefinition } from '../plugins/copilot/mcp/provider';
import type { SelfhostDocuments } from './documents';

const nodeId = z.string().trim().min(1).max(128);

export function folderTools(
  service: SelfhostDocuments,
  user: string,
  workspace: string,
  writable: boolean
) {
  function tool<T extends z.ZodTypeAny>(
    name: string,
    description: string,
    schema: T,
    run: (args: z.infer<T>, signal: AbortSignal) => Promise<unknown>
  ): WorkspaceMcpToolDefinition {
    return {
      name,
      title: description,
      description,
      inputSchema: zodToJsonSchema(schema, { target: 'jsonSchema7' }),
      async execute(args, { signal }) {
        try {
          signal.throwIfAborted();
          const data = await run(schema.parse(args), signal);
          return { content: [{ type: 'text', text: JSON.stringify(data) }] };
        } catch (error) {
          return {
            isError: true,
            content: [
              {
                type: 'text',
                text:
                  error instanceof Error
                    ? error.message
                    : 'Folder operation failed',
              },
            ],
          };
        }
      },
    };
  }
  const tools = [
    tool(
      'list_children',
      'List direct child folders and documents. Omit parentId to list root folders.',
      z
        .object({
          parentId: nodeId.nullish(),
          limit: z.number().int().min(1).max(100).default(50),
          cursor: nodeId.optional(),
        })
        .strict(),
      ({ parentId, limit, cursor }, signal) =>
        service.list(user, workspace, parentId ?? null, limit, cursor, signal)
    ),
  ];
  if (writable) {
    tools.push(
      tool(
        'create_folder',
        'Create a folder under the specified parent, or at the root.',
        z
          .object({
            parentId: nodeId.nullish(),
            name: z.string().trim().min(1).max(200),
          })
          .strict(),
        ({ parentId, name }, signal) =>
          service.createFolder(user, workspace, parentId ?? null, name, signal)
      ),
      tool(
        'link_document',
        'Add an existing document to a folder.',
        z.object({ docId: nodeId, folderId: nodeId }).strict(),
        ({ docId, folderId }, signal) =>
          service.link(user, workspace, docId, folderId, signal)
      ),
      tool(
        'move_node',
        'Move a folder or document link by its node ID.',
        z
          .object({
            nodeId,
            parentId: nodeId.nullable(),
            beforeNodeId: nodeId.optional(),
          })
          .strict(),
        ({ nodeId, parentId, beforeNodeId }, signal) =>
          service.move(user, workspace, nodeId, parentId, beforeNodeId, signal)
      ),
      tool(
        'unlink_document',
        'Remove one directory link while keeping the document.',
        z.object({ nodeId }).strict(),
        ({ nodeId }, signal) => service.unlink(user, workspace, nodeId, signal)
      )
    );
  }
  return tools;
}
