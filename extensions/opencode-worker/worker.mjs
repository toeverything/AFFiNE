import { createInterface } from 'node:readline';

import { Model, Plugin, Provider } from '@opencode/plugin';
import { OpenCode } from '@opencode/sdk';

const directory = process.cwd();
const providerID = Provider.ID.make('affine-selfhost');
let active;
let host;
const send = frame => process.stdout.write(JSON.stringify(frame) + '\n');
const plugin = Plugin.define({
  id: 'affine-document-agent',
  async setup(ctx) {
    await ctx.provider.transform(editor => {
      if (!active) return;
      const { config } = active;
      editor.add({
        info: {
          ...Provider.Info.empty(providerID),
          name: 'AFFiNE Self-hosted',
          activation: 'enabled',
          package: '@opencode/ai/providers/openai-compatible',
          settings: {
            baseURL: config.baseURL,
            apiKey: config.apiKey || 'selfhost',
          },
        },
        models: config.models.map(model => ({
          ...Model.Info.default(providerID, Model.ID.make(model.id)),
          name: model.name,
          capabilities: { tools: true, input: ['text'], output: ['text'] },
          limit: { context: model.context, output: model.output },
        })),
      });
    });
    await ctx.tool.transform(editor => {
      for (const tool of editor.list()) editor.remove(tool.id);
      for (const tool of active?.tools ?? []) {
        editor.add({
          name: tool.name,
          description: tool.description,
          options: { codemode: false },
          input: tool.inputSchema,
          async execute(args, context) {
            const job = active;
            if (!job) throw new Error('Tool called outside an active turn');
            const call = String(++job.sequence);
            const result = await new Promise((resolve, reject) => {
              const abort = () => {
                job.pending.delete(call);
                reject(new Error('Tool cancelled'));
              };
              context.signal.addEventListener('abort', abort, { once: true });
              job.pending.set(call, value => {
                context.signal.removeEventListener('abort', abort);
                resolve(value);
              });
              send({ id: job.id, type: 'tool', call, name: tool.name, args });
            });
            return { content: JSON.stringify(result) };
          },
        });
      }
    });
    await ctx.session.hook('context', event => {
      const allowed = new Set(active?.tools.map(tool => tool.name));
      for (const name of Object.keys(event.tools))
        if (!allowed.has(name)) delete event.tools[name];
      if (active?.instructions)
        event.system.push({ type: 'text', text: active.instructions });
    });
    await ctx.session.hook('title', event => {
      event.result = 'AFFiNE conversation';
    });
    refresh = async () => {
      await ctx.provider.reload();
      await ctx.tool.reload();
    };
  },
});
let refresh;

async function fetchModel(input, init) {
  const req = new Request(input, init);
  const job = active;
  if (
    !job ||
    req.url !== job.config.baseURL + '/chat/completions' ||
    req.method !== 'POST'
  ) {
    throw new Error('OpenCode attempted to access an unconfigured endpoint');
  }
  const payload = await req.json();
  if (payload.model !== job.model)
    throw new Error('OpenCode selected an unexpected model');
  const modelMessages = payload.messages;
  const firstUser = modelMessages.findIndex(message => message.role === 'user');
  if (firstUser >= 0 && job.history.length)
    modelMessages.splice(firstUser, 0, ...job.history);
  const headers = new Headers(req.headers);
  headers.delete('content-length');
  return fetch(req.url, {
    method: 'POST',
    headers,
    body: JSON.stringify(payload),
    redirect: 'error',
    signal: AbortSignal.any([req.signal, job.abort.signal]),
  });
}

async function turn(input) {
  const job = {
    ...input,
    abort: new AbortController(),
    pending: new Map(),
    sequence: 0,
  };
  active = job;
  let session;
  let events;
  try {
    host ??= await OpenCode.create({
      plugins: [plugin],
      fetch: fetchModel,
      models: { fetch: false, snapshot: false },
      config: { project: false, claude: false, directory },
      fs: { filewatcher: false, fff: false },
    });
    await refresh?.();
    session = await host.sessions.create({
      location: { directory },
      title: 'AFFiNE conversation',
      model: { providerID, id: Model.ID.make(job.model) },
    });
    const signal = job.abort.signal;
    events = host.events.subscribe({ signal })[Symbol.asyncIterator]();
    let next = events.next();
    await host.sessions.prompt(
      { sessionID: session.id, text: job.text },
      { signal }
    );
    const calls = new Map();
    for (;;) {
      const { value: event, done } = await next;
      if (done)
        throw new Error('OpenCode event stream ended before completion');
      if (event.data?.sessionID === session.id) {
        const data = event.data;
        switch (event.type) {
          case 'session.execution.succeeded':
            return;
          case 'session.execution.failed':
          case 'session.retry.scheduled':
            throw new Error(
              data.error?.message ?? 'The model could not complete the request'
            );
          case 'session.text.delta':
            send({
              id: job.id,
              type: 'chunk',
              data: { type: 'text-delta', textDelta: data.delta },
            });
            break;
          case 'session.reasoning.delta':
            send({
              id: job.id,
              type: 'chunk',
              data: { type: 'reasoning', textDelta: data.delta },
            });
            break;
          case 'session.tool.input.started':
            calls.set(data.id, { toolName: data.name, toolCallId: data.id });
            break;
          case 'session.tool.called': {
            const call = calls.get(data.id);
            if (!call) break;
            call.args = data.input;
            send({
              id: job.id,
              type: 'chunk',
              data: { type: 'tool-call', ...call },
            });
            break;
          }
          case 'session.tool.success':
          case 'session.tool.failed': {
            const call = calls.get(data.id);
            if (!call?.args) break;
            calls.delete(data.id);
            const content = data.content?.map(item => item.text ?? '').join('');
            let result = content ?? data.error ?? 'Tool failed';
            if (content) {
              try {
                result = JSON.parse(content);
              } catch {
                /* text tool result */
              }
            }
            send({
              id: job.id,
              type: 'chunk',
              data: { type: 'tool-result', ...call, result },
            });
            break;
          }
        }
      }
      next = events.next();
    }
  } finally {
    job.abort.abort();
    await events?.return();
    if (session) {
      await host.sessions
        .interrupt({ sessionID: session.id, resume: false })
        .catch(() => {});
      await host.sessions.remove({ sessionID: session.id });
    }
    active = undefined;
  }
}

const lines = createInterface({ input: process.stdin });
let work;
for await (const line of lines) {
  const frame = JSON.parse(line);
  if (frame.type === 'run' && !work) {
    work = turn(frame)
      .then(
        () => send({ id: frame.id, type: 'done' }),
        error =>
          send({
            id: frame.id,
            type: 'error',
            message: error instanceof Error ? error.message : 'OpenCode failed',
          })
      )
      .finally(() => {
        work = undefined;
      });
  } else if (frame.id === active?.id) {
    if (frame.type === 'cancel') active.abort.abort();
    if (frame.type === 'result') {
      const finish = active.pending.get(frame.call);
      active.pending.delete(frame.call);
      finish?.(frame.result);
    }
  }
}
active?.abort.abort();
await work;
await host?.close();
