import z from 'zod/v3';
import { zodToJsonSchema } from 'zod-to-json-schema';

import type { WorkspaceMcpToolDefinition } from '../plugins/copilot/mcp/provider';
import type { SelfhostDocuments } from './documents';

const nodeId = z.string().trim().min(1).max(128);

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

export function workspaceTools(
  service: SelfhostDocuments,
  user: string,
  workspace: string
) {
  return [
    tool(
      'list_workspaces',
      'List workspaces of which the current user is an active member, including their names and IDs.',
      z.object({}).strict(),
      () => service.listWorkspaces(user)
    ),
    tool(
      'create_workspace',
      'Create a new private AFFiNE workspace owned by the current user.',
      z.object({ name: z.string().trim().min(1).max(200) }).strict(),
      ({ name }, signal) => service.createWorkspace(user, name, signal)
    ),
    tool(
      'move_document_to_workspace',
      'Move a document from the current workspace to another workspace. Preserves the document content and attachments, then moves the source document to Trash. Omit destinationParentId to leave the document in All Docs without a folder.',
      z
        .object({
          docId: nodeId,
          destinationWorkspaceId: nodeId,
          destinationParentId: nodeId.nullish(),
        })
        .strict(),
      ({ docId, destinationWorkspaceId, destinationParentId }, signal) =>
        service.moveDocumentToWorkspace(
          user,
          workspace,
          docId,
          destinationWorkspaceId,
          destinationParentId ?? null,
          signal
        )
    ),
    tool(
      'migrate_folder_to_workspace',
      'Move a folder from the current workspace to another workspace, including nested folders, active documents and attachments. Source documents without links from other folders are moved to Trash.',
      z
        .object({
          folderId: nodeId,
          destinationWorkspaceId: nodeId,
          destinationParentId: nodeId.nullish(),
        })
        .strict(),
      ({ folderId, destinationWorkspaceId, destinationParentId }, signal) =>
        service.migrateFolder(
          user,
          workspace,
          folderId,
          destinationWorkspaceId,
          destinationParentId ?? null,
          signal
        )
    ),
  ];
}

export function folderTools(
  service: SelfhostDocuments,
  user: string,
  workspace: string,
  writable: boolean
) {
  const tools = [
    tool(
      'list_children',
      'List direct child folders and active documents. Omit parentId for the root. Follow cursor until absent, and list child folders separately when counting nested documents.',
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
