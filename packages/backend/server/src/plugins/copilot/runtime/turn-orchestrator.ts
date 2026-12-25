import { BadRequestException, Injectable, Optional } from '@nestjs/common';
import type { McpAccessMode } from '@prisma/client';

import { BackendRuntimeEmbeddingService } from '../../../core/backend-runtime';
import {
  OpenCodeRuntime,
  selectSelfhostModel,
} from '../../../selfhost/opencode';
import type { CopilotScopeMode } from '../access';
import { type Turn } from '../core';
import { WorkspaceMcpProvider } from '../mcp/provider';
import {
  type ModelConditions,
  ModelInputType,
  type PromptParams,
  type StreamObject,
} from '../providers/types';
import { ChatSession } from '../session';
import { ChatQuerySchema } from '../types';
import { getTools } from '../utils';
import { CapabilityRuntime } from './capability-runtime';
import { ConversationHost } from './hosts/conversation-host';
import { ImageResultHost } from './hosts/image-result-host';
import { TurnPersistence } from './hosts/turn-persistence';

@Injectable()
export class TurnOrchestrator {
  constructor(
    private readonly conversations: ConversationHost,
    private readonly runtime: CapabilityRuntime,
    private readonly imageResults: ImageResultHost,
    private readonly turnPersistence: TurnPersistence,
    private readonly embeddings: BackendRuntimeEmbeddingService,
    @Optional() private readonly openCode?: OpenCodeRuntime,
    @Optional() private readonly mcp?: WorkspaceMcpProvider
  ) {}

  private buildPromptParams(latestTurn?: Turn): Record<string, unknown> {
    return this.conversations.buildLatestTurnPromptParams(latestTurn);
  }

  private async prepareChatSelection(
    userId: string,
    sessionId: string,
    query: Record<string, string | string[]>,
    selection: {
      responseMode: 'text' | 'object' | 'image';
    }
  ) {
    const prepared = await this.conversations.prepareTurn(
      userId,
      sessionId,
      query
    );
    const {
      profileId,
      modelId,
      routeTargetId,
      reasoning,
      webSearch,
      toolsConfig,
      byokLeaseId,
    } = ChatQuerySchema.parse(query);
    const promptParams = this.buildPromptParams(prepared.latestTurn);
    const scope = prepared.latestTurn?.scopeSnapshot?.retrieval;
    const selfhost =
      this.openCode && selection.responseMode !== 'image'
        ? selectSelfhostModel(
            prepared.session.config.promptName,
            routeTargetId,
            modelId,
            profileId
          )
        : undefined;
    if (
      !selfhost &&
      scope?.mode === 'required' &&
      scope.requiredDocIds.length
    ) {
      await this.embeddings.prepareSelectedDocuments(
        prepared.session.config.workspaceId,
        scope.requiredDocIds
      );
    }
    const finalMessage = prepared.session.finish({
      ...prepared.params,
      ...promptParams,
    });
    const currentDocId = prepared.session.config.docId;
    if (
      selfhost &&
      prepared.scopeMode === 'canonical' &&
      currentDocId &&
      toolsConfig?.readingDocs !== false &&
      (scope?.mode !== 'required' ||
        scope.requiredDocIds.includes(currentDocId))
    ) {
      finalMessage.push({
        role: 'system',
        content: `The current AFFiNE page has document ID ${JSON.stringify(currentDocId)}. For questions about the current page, use read_document with this ID. The page title is structuredContent.title from that tool. Markdown headings are section headings.`,
      });
    }
    return {
      prepared,
      finalMessage,
      selfhost,
      openCodeTools: async (mode: McpAccessMode) => {
        if (!this.mcp || prepared.scopeMode !== 'canonical') return [];
        const server = await this.mcp.for(
          userId,
          prepared.session.config.workspaceId,
          mode
        );
        if (scope?.mode === 'required') {
          const allowed = new Set(scope.requiredDocIds);
          return server.tools.flatMap(tool => {
            if (
              tool.name !== 'read_document' ||
              toolsConfig?.readingDocs === false
            )
              return [];
            return [
              {
                ...tool,
                execute: (
                  args: Record<string, unknown>,
                  options: { signal: AbortSignal }
                ) =>
                  typeof args.docId === 'string' && allowed.has(args.docId)
                    ? tool.execute(args, options)
                    : Promise.resolve({
                        isError: true,
                        content: [
                          {
                            type: 'text' as const,
                            text: 'Document is outside the selected sources',
                          },
                        ],
                      }),
              },
            ];
          });
        }
        const workspaceTools = this.mcp.forSelfhostChat(
          userId,
          prepared.session.config.workspaceId,
          mode
        );
        return [...server.tools, ...workspaceTools].filter(
          tool =>
            (tool.name !== 'read_document' ||
              toolsConfig?.readingDocs !== false) &&
            (!['doc_search', 'list_children', 'list_workspaces'].includes(
              tool.name
            ) ||
              toolsConfig?.searchWorkspace !== false)
        );
      },
      selection: {
        model:
          selfhost?.model ??
          (profileId && modelId ? modelId : 'route-selected'),
        conditions: { profileId, modelId },
        providerOptions: {
          ...prepared.session.config.promptConfig,
          user: prepared.session.config.userId,
          session: prepared.session.config.sessionId,
          workspace: prepared.session.config.workspaceId,
          profileId,
          byokLeaseId,
          billingUnitId: prepared.latestTurn?.id,
          builtInRouteId: prepared.session.config.promptName,
          managedTargetId: routeTargetId,
          quotaBackedRoutesAllowed: prepared.quotaBackedRoutesAllowed,
          retrievalScope: prepared.latestTurn?.scopeSnapshot?.retrieval,
          featureKind:
            selection.responseMode === 'image'
              ? 'image'
              : selection.responseMode === 'object'
                ? 'action'
                : 'chat',
          reasoning,
          webSearch,
          tools: getTools(
            prepared.session.config.promptConfig?.tools,
            toolsConfig
          ),
        },
      },
    };
  }

  async streamText(
    userId: string,
    sessionId: string,
    query: Record<string, string | string[]>,
    signal?: AbortSignal,
    wasAborted: () => boolean = () => false
  ) {
    const { prepared, finalMessage, selection, selfhost, openCodeTools } =
      await this.prepareChatSelection(userId, sessionId, query, {
        responseMode: 'text',
      });

    const stream = this.streamTextResult(
      prepared.session,
      selection.conditions,
      finalMessage,
      {
        ...selection.providerOptions,
        signal,
      },
      wasAborted,
      selfhost &&
        this.openCode?.stream(selfhost, finalMessage, openCodeTools, signal)
    );

    return {
      messageId: prepared.messageId,
      model: selection.model,
      finalMessage,
      stream,
    };
  }

  private async *streamTextResult(
    session: ChatSession,
    conditions: ModelConditions,
    finalMessage: ReturnType<ChatSession['finish']>,
    options: Record<string, unknown>,
    wasAborted: () => boolean,
    agent?: AsyncIterable<StreamObject>
  ) {
    let buffer = '';
    const native = () =>
      this.runtime.streamText(conditions, finalMessage, options);
    try {
      if (agent) {
        for await (const chunk of agent) {
          if (chunk.type !== 'text-delta') continue;
          buffer += chunk.textDelta;
          yield chunk.textDelta;
        }
      } else {
        for await (const chunk of native()) {
          buffer += chunk;
          yield chunk;
        }
      }
    } finally {
      if (buffer)
        await this.turnPersistence.persistTextResult(
          session,
          buffer,
          wasAborted()
        );
    }
  }

  async streamObject(
    userId: string,
    sessionId: string,
    query: Record<string, string | string[]>,
    signal?: AbortSignal,
    wasAborted: () => boolean = () => false
  ) {
    const { prepared, finalMessage, selection, selfhost, openCodeTools } =
      await this.prepareChatSelection(userId, sessionId, query, {
        responseMode: 'object',
      });

    return {
      messageId: prepared.messageId,
      model: selection.model,
      finalMessage,
      stream: this.streamObjectResult(
        prepared.session,
        selection.conditions,
        finalMessage,
        {
          ...selection.providerOptions,
          signal,
        },
        wasAborted,
        selfhost &&
          this.openCode?.stream(selfhost, finalMessage, openCodeTools, signal)
      ),
    };
  }

  private async *streamObjectResult(
    session: ChatSession,
    conditions: ModelConditions,
    finalMessage: ReturnType<ChatSession['finish']>,
    options: Record<string, unknown>,
    wasAborted: () => boolean,
    agent?: AsyncIterable<StreamObject>
  ): AsyncIterableIterator<StreamObject> {
    const chunks: StreamObject[] = [];
    try {
      for await (const chunk of agent ??
        this.runtime.streamObject(conditions, finalMessage, options)) {
        chunks.push(chunk);
        yield chunk;
      }
    } finally {
      if (chunks.length)
        await this.turnPersistence.persistObjectResult(
          session,
          chunks,
          wasAborted()
        );
    }
  }

  async streamImages(
    userId: string,
    sessionId: string,
    query: Record<string, string | string[]>,
    signal?: AbortSignal,
    wasAborted: () => boolean = () => false
  ) {
    const { prepared, finalMessage, selection } =
      await this.prepareChatSelection(userId, sessionId, query, {
        responseMode: 'image',
      });
    const [systemMessage] = finalMessage;
    const finalParams: PromptParams = systemMessage?.params ?? {};
    const hasAttachment =
      !!prepared.session.latestUserTurn?.attachments?.length;
    if (prepared.scopeMode !== 'canonical') {
      throw new BadRequestException(
        "Local workspaces don't support generated images."
      );
    }

    return {
      messageId: prepared.messageId,
      model: selection.model,
      finalMessage,
      stream: this.streamImageResult(
        userId,
        prepared.session,
        prepared.scopeMode,
        selection.conditions,
        hasAttachment,
        finalMessage,
        {
          ...selection.providerOptions,
          quality:
            typeof finalParams.quality === 'string'
              ? finalParams.quality
              : undefined,
          seed: this.parseNumber(finalParams.seed),
          signal,
        },
        wasAborted
      ),
    };
  }

  private async *streamImageResult(
    userId: string,
    session: ChatSession,
    scopeMode: CopilotScopeMode,
    conditions: ModelConditions,
    hasAttachment: boolean,
    finalMessage: ReturnType<ChatSession['finish']>,
    options: Record<string, unknown>,
    wasAborted: () => boolean
  ): AsyncIterableIterator<string> {
    const attachments: string[] = [];
    for await (const artifact of this.runtime.streamImageArtifacts(
      {
        ...conditions,
        inputTypes: hasAttachment
          ? [ModelInputType.Image]
          : [ModelInputType.Text],
      },
      finalMessage,
      options
    )) {
      const handled = await this.imageResults.persistNativeArtifact(
        userId,
        session.config.workspaceId,
        artifact,
        scopeMode
      );
      if (handled) {
        attachments.push(handled);
        yield handled;
      }
    }
    await this.turnPersistence.persistImageResult(
      session,
      attachments,
      wasAborted()
    );
  }

  private parseNumber(value: unknown) {
    if (!value) {
      return undefined;
    }
    const num = Number.parseInt(String(value), 10);
    return Number.isNaN(num) ? undefined : num;
  }
}
