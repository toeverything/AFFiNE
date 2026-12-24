import { readFile } from 'node:fs/promises';
import { Readable } from 'node:stream';

import { AiJobStatus } from '@prisma/client';
import test from 'ava';
import Sinon from 'sinon';

import { AccessDenied, BadRequest } from '../../base';
import { llmValidateContract } from '../../native';
import { CopilotTranscriptionProcessor } from '../../plugins/copilot/transcript/processor';
import { buildLegacyProjection } from '../../plugins/copilot/transcript/projection';
import { CopilotTranscriptionResolver } from '../../plugins/copilot/transcript/resolver';
import { CopilotTranscriptionRetryService } from '../../plugins/copilot/transcript/retry';
import { TranscriptPayloadSchema } from '../../plugins/copilot/transcript/schema';
import { CopilotTranscriptionService } from '../../plugins/copilot/transcript/service';

test('buildLegacyProjection backfills summary, actions and transcription', t => {
  const legacy = buildLegacyProjection({
    normalizedSegments: [
      {
        speaker: 'A',
        startSec: 10,
        endSec: 12,
        start: '00:00:10',
        end: '00:00:12',
        text: 'Kickoff',
      },
    ],
    summaryJson: {
      title: 'Weekly Sync',
      durationMinutes: 30,
      attendees: ['A', 'B'],
      keyPoints: ['Reviewed launch status'],
      actionItems: [
        {
          description: 'Send recap',
          owner: 'A',
          deadline: 'Friday',
        },
      ],
      decisions: ['Ship on Monday'],
      openQuestions: ['Need final QA sign-off'],
      blockers: ['Missing analytics dashboard'],
    },
  });

  t.is(legacy.title, 'Weekly Sync');
  t.true(legacy.summary?.includes('Reviewed launch status') ?? false);
  t.true(legacy.summary?.includes('## Decisions') ?? false);
  t.is(legacy.actions, '- [ ] Send recap (A · Friday)');
  t.deepEqual(legacy.transcription, [
    {
      speaker: 'A',
      start: '00:00:10',
      end: '00:00:12',
      transcription: 'Kickoff',
    },
  ]);
});

test('TranscriptPayloadSchema rejects empty payloads', t => {
  const emptyError = t.throws(() => TranscriptPayloadSchema.parse({}));
  t.truthy(emptyError);

  const unknownOnlyError = t.throws(() =>
    TranscriptPayloadSchema.parse({ foo: 'bar' })
  );
  t.truthy(unknownOnlyError);
});

function createTranscriptPromptService() {
  return {
    get: Sinon.stub().callsFake(async name => ({ name })),
    finish: Sinon.stub().callsFake((_prompt, params) => [
      {
        role: 'user',
        content: params.content,
      },
    ]),
  };
}

function createSuccessfulTranscriptBridge(
  runId: string,
  bridgeInputs: unknown[],
  signal?: AbortSignal
) {
  return {
    runStream: (input: any, executor: (input: any) => Promise<any>) =>
      (async function* () {
        const { sourceAudio, quality, infos, sliceManifest } =
          input.inputSnapshot;
        llmValidateContract('transcriptInput', {
          sourceAudio,
          quality,
          infos,
          sliceManifest,
        });
        await input.onRunCreated?.({ runId, attempt: 1 });
        const { result } = await executor({ ...input, signal });
        bridgeInputs.push(input);
        yield {
          type: 'action_done' as const,
          actionId: 'transcript.audio',
          actionVersion: 'v1',
          status: 'succeeded' as const,
          runId,
          result,
        };
      })(),
  };
}

function createCopilotTranscriptionService(...deps: unknown[]) {
  const retry = new CopilotTranscriptionRetryService(
    deps[0] as never,
    (deps[6] ?? { assertRoute: Sinon.stub().resolves() }) as never,
    (deps[7] ?? { publish: Sinon.stub() }) as never
  );
  return new CopilotTranscriptionService(
    deps[0] as never,
    deps[2] as never,
    new CopilotTranscriptionProcessor(
      deps[2] as never,
      deps[4] as never,
      retry
    ),
    deps[5] as never,
    (deps[6] ?? { assertRoute: Sinon.stub().resolves() }) as never,
    (deps[7] ?? { publish: Sinon.stub() }) as never,
    retry,
    (deps[8] ?? {
      transcriptResource: Sinon.stub().resolves('canonical'),
    }) as never
  );
}

test('queryTask hides ready transcript task result until settlement', async t => {
  const payload = TranscriptPayloadSchema.parse({
    infos: [
      {
        url: 'https://example.com/audio-0.m4a',
        mimeType: 'audio/m4a',
        index: 0,
      },
    ],
    normalizedTranscript: '00:00:05 A: Kickoff',
  });
  const service = createCopilotTranscriptionService(
    {
      copilotTranscriptTask: {
        getWithUser: Sinon.stub().resolves({
          id: 'task-1',
          status: 'ready',
          protectedResult: payload,
        }),
      },
    } as never,
    {} as never,
    {} as never,
    {} as never,
    {} as never,
    {} as never
  );

  const result = await service.queryTask('user-1', 'workspace-1', 'task-1');

  t.is(result?.status, AiJobStatus.finished);
  t.deepEqual(result?.infos, payload.infos);
  t.is(result?.transcription, undefined);
});

test('settleTask unlocks ready transcript task result idempotently', async t => {
  const payload = TranscriptPayloadSchema.parse({
    normalizedTranscript: '00:00:05 A: Kickoff',
  });
  const settle = Sinon.stub().resolves({
    id: 'task-1',
    status: 'settled',
    protectedResult: payload,
  });
  const service = createCopilotTranscriptionService(
    {
      copilotTranscriptTask: {
        getWithUser: Sinon.stub().resolves({
          id: 'task-1',
          status: 'ready',
          protectedResult: payload,
        }),
        settle,
      },
    } as never,
    {} as never,
    {} as never,
    {} as never,
    {} as never,
    {} as never
  );

  const result = await service.settleTask('user-1', 'workspace-1', 'task-1');

  t.is(result?.status, AiJobStatus.finished);
  t.is(result?.transcription?.normalizedTranscript, '00:00:05 A: Kickoff');
  Sinon.assert.calledOnceWithExactly(settle, 'task-1', 'user-1', 'workspace-1');
});

test('retryTask rejects ready transcript tasks', async t => {
  const service = createCopilotTranscriptionService(
    {
      copilotTranscriptTask: {
        getWithUser: Sinon.stub().resolves({
          id: 'task-1',
          status: 'ready',
          protectedResult: {},
        }),
      },
    } as never,
    {} as never,
    {} as never,
    {} as never,
    {} as never,
    {} as never
  );

  await t.throwsAsync(
    () => service.retryTask('user-1', 'workspace-1', 'task-1'),
    { message: /cannot be retried/ }
  );
});

test('retryTask rejects settled transcript tasks', async t => {
  const service = createCopilotTranscriptionService(
    {
      copilotTranscriptTask: {
        getWithUser: Sinon.stub().resolves({
          id: 'task-1',
          status: 'settled',
          protectedResult: {},
        }),
      },
    } as never,
    {} as never,
    {} as never,
    {} as never,
    {} as never,
    {} as never
  );

  await t.throwsAsync(
    () => service.retryTask('user-1', 'workspace-1', 'task-1'),
    { message: /cannot be retried/ }
  );
});

test('retryTask reuses a failed task as durable pending work', async t => {
  const assertRoute = Sinon.stub().resolves();
  const claimRetry = Sinon.stub();
  claimRetry.onFirstCall().resolves(true);
  claimRetry.onSecondCall().resolves(false);
  const payload = TranscriptPayloadSchema.parse({
    normalizedTranscript: '00:00:05 A: Kickoff',
    summaryJson: null,
  });
  const service = createCopilotTranscriptionService(
    {
      copilotTranscriptTask: {
        getWithUser: Sinon.stub().resolves({
          id: 'task-1',
          status: 'failed',
          actionRunId: 'run-failed',
          protectedResult: payload,
        }),
        claimRetry,
      },
    } as never,
    {} as never,
    {} as never,
    {
      resolveTranscriptionModel: Sinon.stub().resolves('gemini-3.7-flash'),
    } as never,
    {} as never,
    {} as never,
    { assertRoute } as never
  );

  const result = await service.retryTask('user-1', 'workspace-1', 'task-1');

  t.is(result?.status, AiJobStatus.pending);
  await t.throwsAsync(
    () => service.retryTask('user-1', 'workspace-1', 'task-1'),
    { message: /Only failed transcript tasks/ }
  );
  Sinon.assert.alwaysCalledWithExactly(
    assertRoute,
    'transcript.audio',
    {},
    {
      user: 'user-1',
      workspace: 'workspace-1',
      featureKind: 'transcript',
      builtInRouteId: 'Transcript audio',
    }
  );
  t.is(assertRoute.callCount, 2);

  const recovery = new CopilotTranscriptionRetryService(
    {
      copilotTranscriptTask: {
        pendingDispatches: Sinon.stub().resolves([
          {
            id: 'task-3',
            workspaceId: 'workspace-1',
            dispatchGeneration: 'generation-recovery',
            actionRunId: 'run-failed',
            protectedResult: payload,
            inputSnapshot: null,
          },
        ]),
        staleRunningDispatches: Sinon.stub().resolves([]),
      },
    } as never,
    {} as never,
    { publish: Sinon.stub() } as never
  );
  const [recovered] = await recovery.collectPendingDispatches();
  t.like(recovered, {
    taskId: 'task-3',
    generation: 'generation-recovery',
    retryOf: 'run-failed',
    scopeMode: 'canonical',
  });
});

for (const status of ['ready', 'settled']) {
  test(`submitTask allows a new task for the same blob after ${status} task`, async t => {
    const createdTasks: unknown[] = [];
    const assertRoute = Sinon.stub().resolves();
    const service = createCopilotTranscriptionService(
      {
        copilotTranscriptTask: {
          getWithUser: Sinon.stub().resolves({
            id: `task-${status}`,
            status,
          }),
          create: Sinon.stub().callsFake(async input => {
            createdTasks.push(input);
            return { id: 'task-next' };
          }),
          markRunning: Sinon.stub().resolves({ id: 'task-next' }),
        },
      } as never,
      {} as never,
      {} as never,
      {
        resolveTranscriptionModel: Sinon.stub().resolves('gemini-3.7-flash'),
      } as never,
      {} as never,
      {} as never,
      { assertRoute } as never
    );

    const result = await service.submitTask(
      'user-1',
      'workspace-1',
      'blob-1',
      []
    );

    t.is(result.id, 'task-next');
    t.is(result.status, AiJobStatus.pending);
    t.like(createdTasks[0] as Record<string, unknown>, {
      blobId: 'blob-1',
      recipeId: 'transcript.audio',
    });
    t.is(
      typeof (createdTasks[0] as Record<string, unknown>).dispatchGeneration,
      'string'
    );
    Sinon.assert.calledOnceWithExactly(
      assertRoute,
      'transcript.audio',
      {},
      {
        user: 'user-1',
        workspace: 'workspace-1',
        featureKind: 'transcript',
        builtInRouteId: 'Transcript audio',
      }
    );
  });
}

test('personal workspace audio transcription submission returns HTTP 400', async t => {
  const submitTask = Sinon.stub();
  const resolver = new CopilotTranscriptionResolver(
    {
      transcriptSubmission: Sinon.stub().resolves('personal'),
    } as never,
    { submitTask } as never
  );

  const resolverError = await t.throwsAsync(
    () =>
      resolver.submitTranscriptTask(
        { id: 'user-1' } as never,
        'local-workspace-nanoid',
        'blob-1',
        {
          createReadStream: () => Readable.from([Buffer.from('audio')]),
        } as never,
        null,
        null
      ),
    {
      instanceOf: BadRequest,
      message: "Local workspaces don't support audio transcription.",
    }
  );
  t.is(resolverError?.status, 400);
  Sinon.assert.notCalled(submitTask);
});

for (const scenario of [
  ...(
    [
      'partial',
      'partial manifestless',
      'partial mp4',
      'all blocked',
      'transport error',
      'cancelled',
    ] as const
  ).map(recovery => ({
    name: `blocked audio recovery: ${recovery}`,
    message:
      'invalid response field `gemini.promptFeedback.blockReason`: prompt blocked: OTHER',
    failures: 1,
    attempts: 1,
    failed: recovery === 'transport error' || recovery === 'cancelled',
    summary: false,
    recovery,
  })),
  {
    name: '503 recovery',
    message: 'upstream returned status 503: UNAVAILABLE',
    failures: 1,
    attempts: 2,
    failed: false,
    summary: false,
  },
  {
    name: 'empty candidates recovery',
    message:
      'invalid response field `gemini.candidates[0]`: no candidates returned',
    failures: 2,
    attempts: 3,
    failed: false,
    summary: false,
  },
  {
    name: 'empty candidates exhausted',
    message:
      'invalid response field `gemini.candidates[0]`: no candidates returned',
    failures: 3,
    attempts: 3,
    failed: true,
    summary: false,
  },
  ...[
    { mimeType: 'audio/m4a', mode: 'invalid bytes' },
    { mimeType: 'audio/mpeg', mode: 'unsupported' },
    { mimeType: 'audio/ogg', mode: 'invalid bytes' },
    { mimeType: 'audio/opus', mode: 'storage error' },
  ].map(blockedAudio => ({
    name: `prompt blocked: ${blockedAudio.mimeType} ${blockedAudio.mode}`,
    message:
      'invalid response field `gemini.promptFeedback.blockReason`: prompt blocked: SAFETY',
    failures: 3,
    attempts: 1,
    failed: true,
    summary: false,
    blockedAudio,
  })),
  {
    name: 'unsupported audio input',
    message:
      'invalid request field `messages[].content.audio`: audio input is unsupported by the OpenAI Responses encoder',
    failures: 1,
    attempts: 1,
    failed: true,
    summary: false,
  },
  {
    name: 'invalid structured output',
    message: 'structured output schema validation failed',
    failures: 3,
    attempts: 1,
    failed: true,
    summary: false,
  },
  {
    name: 'summary blocked',
    message:
      'invalid response field `gemini.promptFeedback.blockReason`: prompt blocked: BLOCKLIST',
    failures: 3,
    attempts: 1,
    failed: true,
    summary: true,
  },
  {
    name: 'summary empty candidates recovery',
    message:
      'invalid response field `gemini.candidates[0]`: no candidates returned',
    failures: 2,
    attempts: 3,
    failed: false,
    summary: true,
  },
]) {
  test.serial(
    `transcriptTask transcribes slices and handles ${scenario.name}`,
    async t => {
      const recovery = 'recovery' in scenario ? scenario.recovery : undefined;
      const blockedAudio =
        'blockedAudio' in scenario ? scenario.blockedAudio : undefined;
      const payload = TranscriptPayloadSchema.parse({
        sourceAudio: { blobId: 'blob-1', mimeType: 'audio/opus' },
        sliceManifest: [
          {
            index: 0,
            fileName: 'audio-0.opus',
            mimeType: 'audio/opus',
            startSec: 12,
            durationSec: 30,
          },
          {
            index: 1,
            fileName: 'audio-1.opus',
            mimeType: 'audio/opus',
            startSec: 42,
            durationSec: 300,
          },
        ],
        infos: [
          {
            key: 'blob-1-0',
            url: 'https://affine.fail/api/copilot/blob/user-1/workspace-1/blob-1-0',
            mimeType: 'audio/opus',
            index: 0,
          },
          {
            key: 'blob-1-1',
            url: 'https://affine.fail/api/copilot/blob/user-1/workspace-1/blob-1-1',
            mimeType: 'audio/opus',
            index: 1,
          },
        ],
      });
      for (const info of payload.infos ?? []) {
        if (info.index === 1)
          info.mimeType =
            blockedAudio?.mimeType ??
            (recovery === 'partial mp4'
              ? 'audio/m4a'
              : recovery
                ? 'Audio/Ogg; codecs=opus'
                : info.mimeType);
      }
      if (recovery === 'partial manifestless') {
        payload.sliceManifest = undefined;
        payload.infos?.push({
          key: 'blob-1-2',
          url: 'https://affine.fail/blob-1-2',
          mimeType: 'audio/opus',
          index: 2,
        });
      }
      const controller = new AbortController();
      const bridgeInputs: unknown[] = [];
      const clock = Sinon.useFakeTimers({ toFake: ['Date'] });
      t.teardown(() => clock.restore());
      const structuredCalls: {
        messages: { content?: string; attachments?: unknown[] }[];
        options: { builtInRouteId?: string };
        slot?: string;
      }[] = [];
      let failures = 0;
      let recoveryCalls = 0;
      const generateStructuredValue = Sinon.stub().callsFake(
        async (
          _conditions: unknown,
          messages: { content?: string; attachments?: unknown[] }[],
          options: { builtInRouteId?: string },
          _contract: unknown,
          _filter: unknown,
          slot?: string
        ) => {
          structuredCalls.push({ messages, options, slot });
          if (options.builtInRouteId === 'Summarize the meeting structured') {
            if (scenario.summary && failures++ < scenario.failures) {
              throw new Error(scenario.message);
            }
            return {
              value: {
                title: 'Weekly Sync',
                durationMinutes: 1,
                attendees: ['A', 'B'],
                keyPoints: ['Kickoff', 'Follow-up'],
                actionItems: [],
                decisions: [],
                openQuestions: [],
                blockers: [],
              },
            };
          }

          const attachment = messages
            .flatMap(message => message.attachments ?? [])
            .at(0) as { attachment: string };
          if (attachment.attachment.startsWith('data:audio/ogg;')) {
            recoveryCalls++;
            if (recovery === 'transport error' && recoveryCalls === 2) {
              throw new Error('upstream returned status 401');
            }
            if (recovery === 'cancelled' && recoveryCalls === 2)
              controller.abort();
            if (recovery === 'all blocked' || recoveryCalls === 2) {
              throw new Error(scenario.message);
            }
            return {
              value: [
                { a: 'B', s: 0, e: 1, t: `Recovered part ${recoveryCalls}` },
              ],
            };
          }
          if (
            !scenario.summary &&
            attachment.attachment.includes('blob-1-1') &&
            failures++ < scenario.failures
          ) {
            throw new Error(scenario.message);
          }
          if (attachment.attachment.includes('blob-1-2'))
            return { value: [{ a: 'C', s: 1, e: 2, t: 'Next slice' }] };
          return {
            value: attachment.attachment.includes('blob-1-0')
              ? [{ a: 'A', s: 5, e: 9, t: 'Kickoff' }]
              : [{ a: 'B', s: 100, e: 500, t: 'Follow-up' }],
          };
        }
      );
      const claimDispatch = Sinon.stub();
      claimDispatch.onFirstCall().resolves(true);
      claimDispatch.onSecondCall().resolves(false);
      const attachActionRun = Sinon.stub().resolves(true);
      const completeDispatch = Sinon.stub().resolves(true);
      const getSessionAttachment = Sinon.stub().callsFake(async () => {
        if (blockedAudio?.mode === 'storage error')
          throw new Error('storage unavailable');
        return {
          body: Readable.from(
            blockedAudio
              ? Buffer.from('not an Ogg stream')
              : await readFile(
                  recovery === 'partial mp4'
                    ? '../native/fixtures/transcript.m4a'
                    : '../native/fixtures/transcript.opus'
                )
          ),
        };
      });
      const service = createCopilotTranscriptionService(
        {
          copilotTranscriptTask: {
            get: Sinon.stub().resolves({
              id: 'task-1',
              userId: 'user-1',
              workspaceId: 'workspace-1',
              blobId: 'blob-1',
              status: 'pending',
              actionRunId: null,
            }),
            claimDispatch,
            attachActionRun,
            completeDispatch,
          },
        } as never,
        {} as never,
        {
          getSessionAttachment,
          presignGet: Sinon.stub().callsFake(
            async (_userId, _workspaceId, key) =>
              `https://canary.copilotcontent.affine.pro/${key}?sig=test`
          ),
        } as never,
        {} as never,
        createTranscriptPromptService() as never,
        createSuccessfulTranscriptBridge(
          'run-bridge',
          bridgeInputs,
          controller.signal
        ) as never,
        { generateStructuredValue } as never
      );

      const run = service.transcriptTask({
        taskId: 'task-1',
        payload,
        generation: 'generation-1',
        scopeMode: 'canonical',
      });
      const outcome = run.then(
        () => null,
        (error: Error) => error
      );
      await clock.tickAsync(20_000);
      const error = await outcome;
      if (recovery) {
        if (recovery === 'cancelled') {
          t.is(error?.name, 'AbortError');
          t.is(recoveryCalls, 2);
          t.is(completeDispatch.firstCall.args[5].status, 'failed');
          return;
        }
        if (recovery === 'transport error') {
          t.is(
            error?.message,
            'Transcript slice 1 part 2/3 failed after 1 attempt(s): upstream returned status 401'
          );
          t.is(recoveryCalls, 2);
          t.is(completeDispatch.firstCall.args[5].status, 'failed');
          return;
        }
        t.is(error, null);
        t.is(recoveryCalls, 3);
        const completed = completeDispatch.firstCall.args[5];
        t.is(completed.status, 'ready');
        const segments = completed.protectedResult.normalizedSegments;
        if (recovery === 'partial manifestless') {
          t.deepEqual(
            segments.map((segment: { startSec: number }) => segment.startSec),
            [5, 9, 39, 69, 72]
          );
          t.is(segments[4].text, 'Next slice');
          return;
        }
        t.deepEqual(
          segments.map((segment: { startSec: number }) => segment.startSec),
          [17, 42, 72, 102]
        );
        if (recovery === 'partial' || recovery === 'partial mp4') {
          t.is(segments[1].text, 'Recovered part 1');
          t.is(
            segments[2].text,
            '[Transcription unavailable: this audio interval was blocked by the provider.]'
          );
          t.is(segments[2].endSec, 102);
          t.is(segments[3].text, 'Recovered part 3');
        } else {
          t.true(
            segments
              .slice(1)
              .every((segment: { text: string }) =>
                segment.text.includes('[Transcription unavailable:')
              )
          );
        }
        t.true(
          structuredCalls
            .at(-1)
            ?.messages.at(-1)
            ?.content?.includes('do not infer missing content')
        );
        return;
      }
      if (scenario.failed) {
        const originalMessage = `Transcript ${scenario.summary ? 'summary' : 'slice 1'} failed after ${scenario.attempts} attempt(s): ${scenario.message}`;
        if (blockedAudio && blockedAudio.mode !== 'unsupported') {
          t.true(
            error?.message.startsWith(
              `${originalMessage}; audio recovery failed: `
            )
          );
          t.like(error?.cause, { message: originalMessage });
          t.true(
            error?.message.includes(
              blockedAudio.mode === 'storage error'
                ? 'storage unavailable'
                : 'Cannot split transcript audio:'
            )
          );
          Sinon.assert.calledOnce(getSessionAttachment);
        } else {
          t.is(error?.message, originalMessage);
          Sinon.assert.notCalled(getSessionAttachment);
        }
        t.like(completeDispatch.firstCall.args[5], {
          status: 'failed',
          errorCode: error?.message,
        });
        t.is(
          structuredCalls.length,
          scenario.attempts + (scenario.summary ? 2 : 1)
        );
        t.is(bridgeInputs.length, 0);
        return;
      }
      t.is(error, null);
      await service.transcriptTask({
        taskId: 'task-1',
        payload,
        generation: 'generation-1',
        scopeMode: 'canonical',
      });
      t.is(bridgeInputs.length, 1);

      t.like(bridgeInputs[0] as Record<string, unknown>, {
        actionId: 'transcript.audio',
        actionVersion: 'v1',
      });
      t.like((bridgeInputs[0] as { step: Record<string, unknown> }).step, {
        slot: 'transcript.audio',
        builtInRouteId: 'Transcript audio',
      });
      t.deepEqual(
        (
          bridgeInputs[0] as {
            inputSnapshot: { infos: unknown[] };
          }
        ).inputSnapshot.infos,
        [
          {
            url: 'https://canary.copilotcontent.affine.pro/blob-1-0?sig=test',
            mimeType: 'audio/opus',
            index: 0,
          },
          {
            url: 'https://canary.copilotcontent.affine.pro/blob-1-1?sig=test',
            mimeType: 'audio/opus',
            index: 1,
          },
        ]
      );
      t.is(structuredCalls.length, scenario.attempts + 2);
      const transcriptCalls = structuredCalls.filter(
        call => call.options.builtInRouteId === 'Transcript audio'
      );
      t.is(
        transcriptCalls.length,
        scenario.summary ? 2 : scenario.attempts + 1
      );
      t.true(transcriptCalls.every(call => call.slot === 'transcript.audio'));
      t.is(
        transcriptCalls.filter(call =>
          JSON.stringify(call.messages).includes('blob-1-0')
        ).length,
        1
      );
      t.is(
        transcriptCalls.filter(call =>
          JSON.stringify(call.messages).includes('blob-1-1')
        ).length,
        scenario.summary ? 1 : scenario.attempts
      );
      t.is(
        structuredCalls.at(-1)?.messages.at(-1)?.content,
        '00:00:17 A: Kickoff\n00:01:42 B: Follow-up'
      );
      t.like(completeDispatch.firstCall.args[5], {
        status: 'ready',
        errorCode: null,
      });
      Sinon.assert.calledWith(
        attachActionRun,
        'task-1',
        'user-1',
        'workspace-1',
        'generation-1',
        null,
        'run-bridge',
        false
      );
      t.is(
        completeDispatch.firstCall.args[5].protectedResult.normalizedTranscript,
        '00:00:17 A: Kickoff\n00:01:42 B: Follow-up'
      );
      t.like(
        completeDispatch.firstCall.args[5].protectedResult
          .normalizedSegments[1],
        {
          startSec: 102,
          endSec: 342,
          start: '00:01:42',
          end: '00:05:42',
        }
      );
      t.deepEqual(
        completeDispatch.firstCall.args[5].protectedResult.infos,
        payload.infos
      );
    }
  );
}

test('transcriptTask fails task when native action bridge reports an error event', async t => {
  const payload = TranscriptPayloadSchema.parse({
    normalizedTranscript: '00:00:05 A: Kickoff',
  });
  const completeDispatch = Sinon.stub().resolves(true);
  const service = createCopilotTranscriptionService(
    {
      copilotTranscriptTask: {
        get: Sinon.stub().resolves({
          id: 'task-1',
          userId: 'user-1',
          workspaceId: 'workspace-1',
          blobId: 'blob-1',
          status: 'pending',
          actionRunId: null,
        }),
        claimDispatch: Sinon.stub().resolves(true),
        attachActionRun: Sinon.stub().resolves(true),
        completeDispatch,
      },
    } as never,
    {} as never,
    {} as never,
    {} as never,
    createTranscriptPromptService() as never,
    {
      runStream: (input: any) =>
        (async function* () {
          await input.onRunCreated?.({ runId: 'run-bridge', attempt: 1 });
          yield {
            type: 'error' as const,
            actionId: 'transcript.audio',
            actionVersion: 'v1',
            status: 'failed' as const,
            runId: 'run-bridge',
            errorCode: 'native_failed',
          };
        })(),
    } as never
  );

  await t.throwsAsync(
    () =>
      service.transcriptTask({
        taskId: 'task-1',
        payload,
        generation: 'generation-1',
        scopeMode: 'canonical',
      }),
    { message: /native_failed/ }
  );
  t.like(completeDispatch.firstCall.args[5], {
    status: 'failed',
  });
});

test('transcriptTask revalidates terminal scope before claim and action-run attachment', async t => {
  const claimDispatch = Sinon.stub();
  const service = createCopilotTranscriptionService(
    {
      copilotTranscriptTask: {
        get: Sinon.stub().resolves({
          id: 'task-personal',
          userId: 'user-1',
          workspaceId: 'workspace-1',
          status: 'pending',
        }),
        claimDispatch,
      },
    } as never,
    {} as never,
    {} as never,
    {} as never,
    createTranscriptPromptService() as never,
    {} as never,
    {} as never,
    {} as never,
    { transcriptResource: Sinon.stub().resolves('canonical') } as never
  );

  const beforeClaim = await t.throwsAsync(
    () =>
      service.transcriptTask({
        taskId: 'task-personal',
        payload: TranscriptPayloadSchema.parse({
          normalizedTranscript: '00:00:05 A: Kickoff',
        }),
        generation: 'generation-1',
        scopeMode: 'personal',
      }),
    { message: /not found/i }
  );

  const attachActionRun = Sinon.stub().resolves(true);
  const completeDispatch = Sinon.stub().resolves(true);
  const terminalAccess = Sinon.stub();
  terminalAccess.onFirstCall().resolves('canonical');
  terminalAccess.rejects(new AccessDenied());
  const claimedService = createCopilotTranscriptionService(
    {
      copilotTranscriptTask: {
        get: Sinon.stub().resolves({
          id: 'task-canonical',
          userId: 'user-1',
          workspaceId: 'workspace-1',
          status: 'pending',
        }),
        claimDispatch: Sinon.stub().resolves(true),
        attachActionRun,
        completeDispatch,
      },
    } as never,
    {} as never,
    {} as never,
    {} as never,
    createTranscriptPromptService() as never,
    {
      runStream: (input: {
        onRunCreated?: (event: { runId: string }) => Promise<void>;
      }) =>
        (async function* () {
          await input.onRunCreated?.({ runId: 'run-after-claim' });
          yield { type: 'done' };
        })(),
    } as never,
    {} as never,
    {} as never,
    { transcriptResource: terminalAccess } as never
  );
  const afterClaim = await t.throwsAsync(() =>
    claimedService.transcriptTask({
      taskId: 'task-canonical',
      payload: TranscriptPayloadSchema.parse({
        normalizedTranscript: '00:00:05 A: Kickoff',
      }),
      generation: 'generation-1',
      scopeMode: 'canonical',
    })
  );

  t.snapshot({
    beforeClaim: {
      error: beforeClaim?.message,
      claimCalls: claimDispatch.callCount,
    },
    afterClaim: {
      error: afterClaim?.message,
      accessChecks: terminalAccess.callCount,
      attachCalls: attachActionRun.callCount,
      completeCalls: completeDispatch.callCount,
    },
  });
});
