import { Injectable, NotFoundException, Optional } from '@nestjs/common';
import { McpAccessMode } from '@prisma/client';
import z from 'zod/v3';

import {
  DocCreateIncompleteError,
  DocReader,
  DocWriter,
} from '../../../core/doc';
import { PermissionAccess } from '../../../core/permission';
import { isOrdinaryWorkspaceDoc } from '../../../native';
import {
  mcpWriteAvailable,
  SelfhostDocuments,
} from '../../../selfhost/documents';
import { folderTools, workspaceTools } from '../../../selfhost/mcp-tools';
import { DocumentRetrievalService } from '../retrieval/document';

type McpTextContent = {
  type: 'text';
  text: string;
};

export type WorkspaceMcpToolResult = {
  content: McpTextContent[];
  structuredContent?: Record<string, unknown>;
  isError?: boolean;
};

export type WorkspaceMcpToolDefinition = {
  name: string;
  title: string;
  description: string;
  inputSchema: Record<string, unknown>;
  execute: (
    args: Record<string, unknown>,
    options: { signal: AbortSignal }
  ) => Promise<WorkspaceMcpToolResult>;
};

export type WorkspaceMcpServer = {
  name: string;
  version: string;
  tools: WorkspaceMcpToolDefinition[];
};

type ToolExecutorInput<T extends z.ZodTypeAny> = {
  name: string;
  title: string;
  description: string;
  parser: T;
  inputSchema: Record<string, unknown>;
  execute: (
    args: z.infer<T>,
    options: { signal: AbortSignal }
  ) => Promise<WorkspaceMcpToolResult>;
};

function toolText(text: string): WorkspaceMcpToolResult {
  return {
    content: [{ type: 'text', text }],
  };
}

function toolError(message: string): WorkspaceMcpToolResult {
  return {
    isError: true,
    content: [{ type: 'text', text: message }],
  };
}

function toInputError(error: z.ZodError) {
  const details = error.issues
    .map(issue => {
      const path = issue.path.join('.');
      return path ? `${path}: ${issue.message}` : issue.message;
    })
    .join('; ');
  return toolError(`Invalid arguments: ${details || 'Invalid input'}`);
}

function abortIfNeeded(
  signal: AbortSignal
): WorkspaceMcpToolResult | undefined {
  if (signal.aborted) return toolError('Request aborted.');
  return;
}

function defineTool<T extends z.ZodTypeAny>(
  config: ToolExecutorInput<T>
): WorkspaceMcpToolDefinition {
  return {
    name: config.name,
    title: config.title,
    description: config.description,
    inputSchema: config.inputSchema,
    execute: async (args, options) => {
      const aborted = abortIfNeeded(options.signal);
      if (aborted) return aborted;

      const parsed = config.parser.safeParse(args ?? {});
      if (!parsed.success) return toInputError(parsed.error);
      return await config.execute(parsed.data, options);
    },
  };
}

@Injectable()
export class WorkspaceMcpProvider {
  constructor(
    private readonly ac: PermissionAccess,
    private readonly reader: DocReader,
    private readonly writer: DocWriter,
    private readonly retrieval: DocumentRetrievalService,
    @Optional() private readonly documents?: SelfhostDocuments
  ) {}

  forSelfhostChat(userId: string, workspaceId: string, mode: McpAccessMode) {
    return this.documents && mode === McpAccessMode.READ_WRITE
      ? workspaceTools(this.documents, userId, workspaceId)
      : [];
  }

  async for(
    userId: string,
    workspaceId: string,
    accessMode: McpAccessMode = McpAccessMode.READ_ONLY
  ): Promise<WorkspaceMcpServer> {
    await this.ac.user(userId).workspace(workspaceId).assert('Workspace.Read');

    const readDocument = defineTool({
      name: 'read_document',
      title: 'Read Document',
      description:
        'Read a document by ID. Use structuredContent.title for the AFFiNE page title. The Markdown in content contains the body and its section headings.',
      parser: z.object({ docId: z.string() }),
      inputSchema: {
        type: 'object',
        properties: {
          docId: { type: 'string' },
        },
        required: ['docId'],
        additionalProperties: false,
      },
      execute: async ({ docId }, options) => {
        const notFoundError = toolError(`Doc with id ${docId} not found.`);
        if (!isOrdinaryWorkspaceDoc(workspaceId, docId)) return notFoundError;
        const storageId = await this.reader.resolveStorageDocId(
          workspaceId,
          docId
        );

        const accessible = await this.ac
          .user(userId)
          .workspace(workspaceId)
          .doc(storageId)
          .can('Doc.Read');
        if (!accessible) return notFoundError;

        const abortedAfterPermission = abortIfNeeded(options.signal);
        if (abortedAfterPermission) return abortedAfterPermission;

        const content = await this.reader.getDocMarkdown(
          workspaceId,
          storageId,
          false
        );
        if (!content) return notFoundError;

        const abortedAfterRead = abortIfNeeded(options.signal);
        if (abortedAfterRead) return abortedAfterRead;

        return {
          ...toolText(content.markdown),
          structuredContent: { doc_id: docId, title: content.title },
        };
      },
    });

    const titleSearch =
      this.documents && (env.selfhosted || env.dev)
        ? this.documents.searchTitles.bind(this.documents)
        : undefined;
    const docSearch = defineTool({
      name: 'doc_search',
      title: 'Document Search',
      description: titleSearch
        ? 'Find persisted workspace documents by AFFiNE page title. Use mode content for advanced searches through document text.'
        : 'Search persisted workspace documents and return bounded passages with Page or canvas locators. Retrieval strategy is selected by the server and never includes files, blobs, attachments, or the web.',
      parser: z.object({
        query: z.string().trim().min(1).max(2000),
        doc_ids: z.array(z.string().min(1).max(128)).max(50).optional(),
        limit: z.number().int().min(1).max(20).optional(),
        mode: z.enum(['title', 'content']).optional(),
      }),
      inputSchema: {
        type: 'object',
        properties: {
          query: { type: 'string' },
          doc_ids: {
            type: 'array',
            items: { type: 'string' },
            maxItems: 50,
          },
          limit: { type: 'integer', minimum: 1, maximum: 20 },
          ...(titleSearch && {
            mode: { type: 'string', enum: ['title', 'content'] },
          }),
        },
        required: ['query'],
        additionalProperties: false,
      },
      execute: async ({ query, doc_ids, limit, mode }, options) => {
        if (titleSearch && mode !== 'content') {
          const hits = await titleSearch(
            userId,
            workspaceId,
            query,
            doc_ids,
            limit ?? 10,
            options.signal
          );
          return toolText(JSON.stringify({ retrieval_mode: 'title', hits }));
        }
        const result = await this.retrieval
          .search(
            { user: userId, workspace: workspaceId },
            query,
            doc_ids,
            limit ?? 10,
            options.signal
          )
          .catch((error: unknown) => {
            if (
              error instanceof Error &&
              error.message === 'SEARCH_UNAVAILABLE'
            )
              return null;
            throw error;
          });
        if (!result)
          return toolError(
            'SEARCH_UNAVAILABLE: Advanced document search is unavailable. Search by title or read a document by ID.'
          );
        return toolText(
          JSON.stringify({
            retrieval_mode: result.retrievalMode,
            degraded_reason: result.degradedReason,
            hits: result.hits.map(hit => ({
              doc_id: hit.docId,
              title: hit.title,
              excerpt: hit.excerpt,
              visibility: hit.visibility,
              block_id: hit.blockId,
              element_id: hit.elementId,
              frame_id: hit.frameId,
            })),
          })
        );
      },
    });

    const tools = [readDocument, docSearch];

    const writable =
      accessMode === McpAccessMode.READ_WRITE && mcpWriteAvailable();
    if (this.documents)
      tools.push(...folderTools(this.documents, userId, workspaceId, writable));
    if (writable) {
      const createDocument = defineTool({
        name: 'create_document',
        title: 'Create Document',
        description:
          'Create a new document in the workspace with the given title and markdown content. Returns the ID of the created document. This tool not support insert or update database block and image yet.',
        parser: z.object({
          title: z.string().min(1),
          content: z.string(),
          docId: z.string().trim().min(1).optional(),
          folderId: z.string().trim().min(1).optional(),
          requestId: z.string().trim().min(1).max(200).optional(),
        }),
        inputSchema: {
          type: 'object',
          properties: {
            title: {
              type: 'string',
              description: 'The title of the new document',
            },
            content: {
              type: 'string',
              description: 'The markdown content for the document body',
            },
            docId: {
              type: 'string',
              description:
                'Optional document ID returned from a previous incomplete creation error; retries workspace registration idempotently without duplicating document content',
            },
            folderId: {
              type: 'string',
              description: 'Destination folder node ID',
            },
            requestId: {
              type: 'string',
              maxLength: 200,
              description: 'Stable ID to make retries idempotent',
            },
          },
          required: ['title', 'content'],
          additionalProperties: false,
        },
        execute: async (
          { title, content, docId, folderId, requestId },
          options
        ) => {
          let persistedId: string | undefined;
          try {
            await this.ac
              .user(userId)
              .workspace(workspaceId)
              .assert('Workspace.CreateDoc');
            const abortedBeforeWrite = abortIfNeeded(options.signal);
            if (abortedBeforeWrite) return abortedBeforeWrite;

            const sanitizedTitle = title.replace(/[\r\n]+/g, ' ').trim();
            if (!sanitizedTitle) throw new Error('Title cannot be empty');
            if (folderId) {
              if (!this.documents)
                throw new Error('Folder tools are unavailable');
              await this.documents.assertFolder(userId, workspaceId, folderId);
            }

            let result: { docId: string };
            if (docId !== undefined) {
              if (!isOrdinaryWorkspaceDoc(workspaceId, docId)) {
                return toolError('Invalid document ID.');
              }
              await this.ac
                .user(userId)
                .workspace(workspaceId)
                .doc(docId)
                .assert('Doc.Update');
              result = await this.writer.recoverDocCreation(
                workspaceId,
                docId,
                sanitizedTitle,
                userId
              );
            } else {
              const strippedContent = content.replace(
                /^[ \t]{0,3}#\s+[^\n]*#*\s*\n*/,
                ''
              );
              result =
                requestId && this.documents
                  ? await this.documents.create(
                      userId,
                      workspaceId,
                      sanitizedTitle,
                      strippedContent,
                      requestId
                    )
                  : await this.writer.createDoc(
                      workspaceId,
                      sanitizedTitle,
                      strippedContent,
                      userId
                    );
            }

            persistedId = result.docId;
            await this.documents?.assertRegistered(
              workspaceId,
              result.docId,
              userId
            );
            const link =
              folderId && this.documents
                ? await this.documents.link(
                    userId,
                    workspaceId,
                    result.docId,
                    folderId,
                    options.signal
                  )
                : undefined;
            return toolText(
              JSON.stringify({
                success: true,
                docId: result.docId,
                nodeId: link?.nodeId,
                message:
                  docId !== undefined
                    ? `Document "${title}" registration completed`
                    : `Document "${title}" created successfully`,
              })
            );
          } catch (error) {
            if (error instanceof DocCreateIncompleteError) {
              return toolError(
                JSON.stringify({
                  success: false,
                  code: 'doc_create_incomplete',
                  retryable: true,
                  docId: error.docId,
                  message: error.message,
                })
              );
            }
            if (persistedId)
              return toolError(
                JSON.stringify({
                  success: false,
                  code: 'doc_create_incomplete',
                  retryable: true,
                  docId: persistedId,
                  message:
                    error instanceof Error
                      ? error.message
                      : 'Could not finish document creation',
                })
              );
            return toolError(
              `Failed to create document: ${error instanceof Error ? error.message : 'Unknown error'}`
            );
          }
        },
      });

      const updateDocument = defineTool({
        name: 'update_document',
        title: 'Update Document',
        description:
          'Update an existing document with new markdown content (body only). Uses structural diffing to apply minimal changes, preserving document history and enabling real-time collaboration. This does NOT update the document title. This tool not support insert or update database block and image yet.',
        parser: z.object({
          docId: z.string(),
          content: z.string(),
        }),
        inputSchema: {
          type: 'object',
          properties: {
            docId: {
              type: 'string',
              description: 'The ID of the document to update',
            },
            content: {
              type: 'string',
              description:
                'The complete new markdown content for the document body (do NOT include a title H1)',
            },
          },
          required: ['docId', 'content'],
          additionalProperties: false,
        },
        execute: async ({ docId, content }, options) => {
          const notFoundError = toolError(`Doc with id ${docId} not found.`);

          const canUpdate = await this.ac
            .user(userId)
            .workspace(workspaceId)
            .doc(docId)
            .can('Doc.Update');
          if (!canUpdate) return notFoundError;
          const abortedBeforeWrite = abortIfNeeded(options.signal);
          if (abortedBeforeWrite) return abortedBeforeWrite;

          try {
            await this.writer.updateDoc(workspaceId, docId, content, userId);
            await this.documents?.assertRegistered(workspaceId, docId, userId);
            return toolText(
              JSON.stringify({
                success: true,
                docId,
                message: 'Document updated successfully',
              })
            );
          } catch (error) {
            if (error instanceof NotFoundException) {
              return notFoundError;
            }
            return toolError(
              `Failed to update document: ${error instanceof Error ? error.message : 'Unknown error'}`
            );
          }
        },
      });

      const updateDocumentMeta = defineTool({
        name: 'update_document_meta',
        title: 'Update Document Metadata',
        description: 'Update document metadata (currently title only).',
        parser: z.object({
          docId: z.string(),
          title: z.string().min(1),
        }),
        inputSchema: {
          type: 'object',
          properties: {
            docId: {
              type: 'string',
              description: 'The ID of the document to update',
            },
            title: {
              type: 'string',
              description: 'The new document title',
            },
          },
          required: ['docId', 'title'],
          additionalProperties: false,
        },
        execute: async ({ docId, title }, options) => {
          const notFoundError = toolError(`Doc with id ${docId} not found.`);
          const canUpdate = await this.ac
            .user(userId)
            .workspace(workspaceId)
            .doc(docId)
            .can('Doc.Update');
          if (!canUpdate) return notFoundError;
          const abortedBeforeWrite = abortIfNeeded(options.signal);
          if (abortedBeforeWrite) return abortedBeforeWrite;

          try {
            const sanitizedTitle = title.replace(/[\r\n]+/g, ' ').trim();
            if (!sanitizedTitle) throw new Error('Title cannot be empty');

            await this.writer.updateDocMeta(
              workspaceId,
              docId,
              { title: sanitizedTitle },
              userId
            );
            await this.documents?.assertRegistered(workspaceId, docId, userId);

            return toolText(
              JSON.stringify({
                success: true,
                docId,
                message: 'Document title updated successfully',
              })
            );
          } catch (error) {
            if (error instanceof NotFoundException) {
              return notFoundError;
            }
            return toolError(
              `Failed to update document metadata: ${error instanceof Error ? error.message : 'Unknown error'}`
            );
          }
        },
      });

      tools.push(createDocument, updateDocument, updateDocumentMeta);
    }

    return {
      name: `AFFiNE MCP Server for Workspace ${workspaceId}`,
      version: '1.0.1',
      tools,
    };
  }
}
