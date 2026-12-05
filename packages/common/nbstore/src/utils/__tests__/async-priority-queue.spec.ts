import { describe, expect, test, vi } from 'vitest';

import { AsyncPriorityQueue } from '../async-priority-queue';

describe('AsyncPriorityQueue cancellation', () => {
  test('leaves queued work available when the consumer is already stopped', async () => {
    const queue = new AsyncPriorityQueue();
    queue.push('pending');
    const abort = new AbortController();
    abort.abort('stopped');

    await expect(queue.asyncPop(undefined, abort.signal)).rejects.toThrow(
      'stopped'
    );
    expect(queue.pop()).toBe('pending');
  });

  test('removes the abort listener after a successful wait', async () => {
    const queue = new AsyncPriorityQueue();
    const abort = new AbortController();
    const remove = vi.spyOn(abort.signal, 'removeEventListener');
    const next = queue.asyncPop(undefined, abort.signal);

    queue.push('pending');
    expect(await next).toBe('pending');
    expect(remove).toHaveBeenCalledWith('abort', expect.any(Function));
  });

  test('rejects pending consumers when stopped', async () => {
    const queue = new AsyncPriorityQueue();
    const abort = new AbortController();
    const next = queue.asyncPop(undefined, abort.signal);
    abort.abort('stopped');

    await expect(next).rejects.toThrow('stopped');
    queue.push('next consumer');
    expect(await queue.asyncPop()).toBe('next consumer');
  });
});
