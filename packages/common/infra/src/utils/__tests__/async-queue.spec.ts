import { describe, expect, test, vi } from 'vitest';

import { AsyncQueue } from '../async-queue';

describe('async-queue', () => {
  test('does not dequeue work after cancellation', async () => {
    const queue = new AsyncQueue<string>(['pending']);
    const abort = new AbortController();
    abort.abort('stopped');

    await expect(queue.next(abort.signal)).rejects.toThrow('stopped');
    expect(await queue.next()).toBe('pending');
  });

  test('preserves abort reason and handles aborts inside custom dequeue', async () => {
    const reason = new Error('stopped');
    const preAborted = new AbortController();
    preAborted.abort(reason);
    const queue = new AsyncQueue<string>(['pending']);
    await expect(queue.next(preAborted.signal)).rejects.toBe(reason);
    expect(await queue.next()).toBe('pending');

    const abort = new AbortController();
    const next = queue.next(abort.signal, () => {
      abort.abort(reason);
      return undefined;
    });
    await expect(next).rejects.toBe(reason);
  });

  test('removes its abort listener after a wait finishes', async () => {
    const queue = new AsyncQueue<string>();
    const abort = new AbortController();
    const remove = vi.spyOn(abort.signal, 'removeEventListener');
    const next = queue.next(abort.signal);

    queue.push('pending');
    expect(await next).toBe('pending');
    expect(remove).toHaveBeenCalledWith('abort', expect.any(Function));
  });

  test('push & pop', async () => {
    const queue = new AsyncQueue();
    queue.push(1, 2, 3);
    expect(queue.length).toBe(3);
    expect(await queue.next()).toBe(1);
    expect(await queue.next()).toBe(2);
    expect(await queue.next()).toBe(3);
    expect(queue.length).toBe(0);
  });

  test('await', async () => {
    const queue = new AsyncQueue<number>();
    queue.push(1, 2);
    expect(await queue.next()).toBe(1);
    expect(await queue.next()).toBe(2);

    let v = -1;

    // setup 2 pop tasks
    queue
      .next()
      .then(next => {
        v = next;
      })
      .catch(console.error);
    queue
      .next()
      .then(next => {
        v = next;
      })
      .catch(console.error);

    // Wait for 100ms
    await new Promise(resolve => setTimeout(resolve, 100));
    // v should not be changed
    expect(v).toBe(-1);

    // push 3, should trigger the first pop task
    queue.push(3);
    await vi.waitFor(() => v === 3);

    // push 4, should trigger the second pop task
    queue.push(4);
    await vi.waitFor(() => v === 4);
  });
});
