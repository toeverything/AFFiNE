import { type ChildProcessWithoutNullStreams, spawn } from 'node:child_process';
import { mkdir, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';

import {
  BadRequestException,
  Injectable,
  Logger,
  type OnApplicationShutdown,
  ServiceUnavailableException,
} from '@nestjs/common';
import { McpAccessMode } from '@prisma/client';
import { z } from 'zod';

import type { WorkspaceMcpToolDefinition } from '../plugins/copilot/mcp/provider';
import type { PromptMessage } from '../plugins/copilot/providers/types';
import { StreamObjectSchema } from '../plugins/copilot/runtime/contracts/runtime-event-contract';

export const affineChatPrompt = 'Chat With AFFiNE AI';
const modelPrefix = 'selfhost:';
const modelsSchema = z
  .array(
    z.object({
      id: z.string().min(1).max(200),
      name: z.string().min(1).max(200).optional(),
      context: z.number().int().min(1024).max(2000000).default(32768),
      output: z.number().int().min(1).max(65536).default(4096),
    })
  )
  .min(1)
  .max(50)
  .refine(
    models => new Set(models.map(model => model.id)).size === models.length
  );

export function selfhostModelOptions(prompt: string) {
  if (prompt !== affineChatPrompt || (!env.selfhosted && !env.dev)) return;
  const rawURL = process.env.SELFHOST_AI_BASE_URL;
  if (!rawURL) return;
  const url = new URL(rawURL);
  if (
    !['http:', 'https:'].includes(url.protocol) ||
    url.username ||
    url.password ||
    url.search ||
    url.hash
  ) {
    throw new BadRequestException(
      'SELFHOST_AI_BASE_URL must be an HTTP(S) API base URL'
    );
  }
  const rawModels = process.env.SELFHOST_AI_MODELS;
  const fallback = process.env.SELFHOST_AI_MODEL;
  const models = modelsSchema
    .parse(rawModels ? JSON.parse(rawModels) : [{ id: fallback }])
    .map(model => ({ ...model, name: model.name ?? model.id }));
  if (models.some(model => model.output >= model.context))
    throw new BadRequestException(
      'AI output limit must be below the context limit'
    );
  const defaultModel = fallback ?? models[0].id;
  if (!models.some(model => model.id === defaultModel))
    throw new BadRequestException(
      'Default AI model is missing from SELFHOST_AI_MODELS'
    );
  return {
    baseURL: url.href.replace(/\/+$/, ''),
    models,
    defaultModel,
    apiKey: process.env.SELFHOST_AI_API_KEY,
  };
}

export function selfhostRouteOptions(prompt: string) {
  const config = selfhostModelOptions(prompt);
  if (!config) return;
  return {
    routeId: 'selfhost-opencode',
    defaultTargetId: modelPrefix + config.defaultModel,
    choices: config.models.map(model => ({
      id: modelPrefix + model.id,
      displayName: model.name,
      minimumTier: 'Standard',
      available: true,
    })),
  };
}

type Config = NonNullable<ReturnType<typeof selfhostModelOptions>>;
export function selectSelfhostModel(
  prompt: string,
  routeTarget?: string,
  modelId?: string,
  profileId?: string
) {
  const config = selfhostModelOptions(prompt);
  if (!config) {
    if (routeTarget?.startsWith(modelPrefix))
      throw new BadRequestException('This self-hosted model is unavailable');
    return;
  }
  if (profileId) return;
  const model = routeTarget?.startsWith(modelPrefix)
    ? routeTarget.slice(modelPrefix.length)
    : (modelId ?? config.defaultModel);
  if (!config.models.some(candidate => candidate.id === model))
    throw new BadRequestException('This self-hosted model is unavailable');
  return { config, model };
}

const workerFrame = z.discriminatedUnion('type', [
  z.object({
    type: z.literal('chunk'),
    id: z.string(),
    data: StreamObjectSchema,
  }),
  z.object({ type: z.literal('done'), id: z.string() }),
  z.object({ type: z.literal('error'), id: z.string(), message: z.string() }),
  z.object({
    type: z.literal('tool'),
    id: z.string(),
    name: z.string(),
    call: z.string(),
    args: z.record(z.unknown()),
  }),
]);
type WorkerFrame = z.infer<typeof workerFrame>;
type Worker = {
  process: ChildProcessWithoutNullStreams;
  receive?: (frame: WorkerFrame | Error) => void;
  done: Promise<void>;
};

@Injectable()
export class OpenCodeRuntime implements OnApplicationShutdown {
  private readonly logger = new Logger(OpenCodeRuntime.name);
  private worker?: Worker;
  private idle?: ReturnType<typeof setTimeout>;
  private closing?: Promise<void>;
  private queue = Promise.resolve();
  private stopped = false;
  private sequence = 0;

  private async start() {
    await this.closing;
    if (this.worker) return this.worker;
    const entry = process.env.SELFHOST_AI_WORKER;
    if (!entry)
      throw new ServiceUnavailableException(
        'Set SELFHOST_AI_WORKER to the compiled OpenCode worker'
      );
    const binary = resolve(entry);
    const directory = await mkdtemp(join(tmpdir(), 'affine-agent-'));
    await mkdir(join(directory, 'cache'));
    const child = spawn(binary, [], {
      cwd: directory,
      env: {
        PATH: '/usr/bin:/bin',
        XDG_CONFIG_HOME: join(directory, 'config'),
        XDG_CACHE_HOME: join(directory, 'cache'),
        XDG_DATA_HOME: join(directory, 'data'),
        XDG_STATE_HOME: join(directory, 'state'),
        OPENCODE_CONFIG_DIR: join(directory, 'config'),
        OPENCODE_DISABLE_PROJECT_CONFIG: '1',
        OPENCODE_DISABLE_DEFAULT_PLUGINS: '1',
        OPENCODE_DISABLE_AUTOUPDATE: '1',
      },
    });
    const worker: Worker = {
      process: child,
      done: new Promise<void>(done => {
        child.once('close', () => {
          void rm(directory, { recursive: true, force: true })
            .finally(done)
            .catch(() => {});
        });
      }),
    };
    this.worker = worker;
    const fail = (error: Error) => {
      if (this.worker === worker) this.worker = undefined;
      worker.receive?.(error);
    };
    child.on('error', fail);
    child.stdin.on('error', fail);
    child.once('close', () => fail(new Error('OpenCode worker exited')));
    child.stderr.on('data', () =>
      this.logger.debug('OpenCode emitted a diagnostic')
    );
    const lines = createInterface({ input: child.stdout });
    lines.on('line', line => {
      try {
        worker.receive?.(workerFrame.parse(JSON.parse(line)));
      } catch {
        fail(new Error('OpenCode returned an invalid response'));
        child.kill();
      }
    });
    return worker;
  }

  private async stop() {
    clearTimeout(this.idle);
    if (this.closing) return this.closing;
    const worker = this.worker;
    if (!worker) return;
    this.closing = (async () => {
      worker.process.stdin.end();
      const force = setTimeout(() => worker.process.kill('SIGKILL'), 3000);
      try {
        await worker.done;
      } finally {
        clearTimeout(force);
      }
    })();
    try {
      await this.closing;
    } finally {
      this.closing = undefined;
    }
  }

  async onApplicationShutdown() {
    this.stopped = true;
    await this.stop();
  }

  async *stream(
    selection: { config: Config; model: string },
    messages: PromptMessage[],
    getTools: (mode: McpAccessMode) => Promise<WorkspaceMcpToolDefinition[]>,
    abort?: AbortSignal
  ) {
    const signal = AbortSignal.any([
      abort ?? new AbortController().signal,
      AbortSignal.timeout(300000),
    ]);
    const latest = messages.findLastIndex(message => message.role === 'user');
    if (latest < 0) throw new BadRequestException('A user message is required');
    const instructions = messages
      .filter(message => message.role === 'system')
      .map(message => message.content)
      .join('\n\n');
    const history = messages
      .slice(0, latest)
      .flatMap(message =>
        message.role === 'user' || message.role === 'assistant'
          ? [{ role: message.role, content: message.content }]
          : []
      );
    const text = messages[latest].content;
    if (!text.trim())
      throw new BadRequestException('A text message is required');
    if (messages[latest].attachments?.length)
      throw new BadRequestException(
        'The configured model accepts text and workspace documents'
      );
    const previous = this.queue;
    let release!: () => void;
    this.queue = previous.then(
      () =>
        new Promise<void>(resolve => {
          release = resolve;
        })
    );
    await previous;
    let worker: Worker | undefined;
    let terminal = false;
    const id = String(++this.sequence);
    let notify: (() => void) | undefined;
    const inbox: (WorkerFrame | Error)[] = [];
    const send = (frame: unknown) =>
      worker?.process.stdin.write(JSON.stringify(frame) + '\n');
    const cancel = () => {
      send({ id, type: 'cancel' });
      notify?.();
    };
    try {
      signal.throwIfAborted();
      if (this.stopped)
        throw new ServiceUnavailableException('AI is shutting down');
      clearTimeout(this.idle);
      const tools = await getTools(
        process.env.SELFHOST_AI_WRITE_TOOLS === 'true'
          ? McpAccessMode.READ_WRITE
          : McpAccessMode.READ_ONLY
      );
      const toolMap = new Map(tools.map(tool => [tool.name, tool]));
      worker = await this.start();
      worker.receive = frame => {
        if (frame instanceof Error || frame.id === id) {
          inbox.push(frame);
          notify?.();
        }
      };
      signal.addEventListener('abort', cancel, { once: true });
      signal.throwIfAborted();
      send({
        id,
        type: 'run',
        ...selection,
        instructions,
        history,
        text,
        tools: tools.map(({ name, description, inputSchema }) => ({
          name,
          description,
          inputSchema,
        })),
      });
      for (;;) {
        signal.throwIfAborted();
        const frame = inbox.shift();
        if (!frame) {
          await new Promise<void>(resolve => {
            notify = resolve;
          });
          notify = undefined;
          continue;
        }
        if (frame instanceof Error) throw frame;
        if (frame.type === 'chunk') yield frame.data;
        if (frame.type === 'tool') {
          const tool = toolMap.get(frame.name);
          const result = await tool
            ?.execute(frame.args, { signal })
            .catch(error => {
              signal.throwIfAborted();
              this.logger.warn(`Workspace tool ${frame.name} failed`, error);
              return undefined;
            });
          signal.throwIfAborted();
          const toolResult = result ?? {
            isError: true,
            content: [{ type: 'text', text: 'Workspace tool is unavailable' }],
          };
          send({ id, type: 'result', call: frame.call, result: toolResult });
        }
        if (frame.type === 'done' || frame.type === 'error') {
          terminal = true;
          if (frame.type === 'error')
            throw new ServiceUnavailableException(frame.message);
          return;
        }
      }
    } finally {
      signal.removeEventListener('abort', cancel);
      if (worker) {
        worker.receive = undefined;
        if (!terminal) {
          send({ id, type: 'cancel' });
          await this.stop();
        }
      }
      const duration = Number(process.env.SELFHOST_AI_IDLE_MS ?? 300000);
      this.idle = setTimeout(
        () => {
          this.stop().catch(error =>
            this.logger.warn('Failed to stop the idle OpenCode worker', error)
          );
        },
        Number.isFinite(duration) && duration > 0 ? duration : 300000
      );
      this.idle.unref();
      release();
    }
  }
}
