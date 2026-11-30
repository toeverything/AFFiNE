import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { OpClient } from '../client';
import { transfer } from '../message';
import type { OpSchema } from '../types';

interface TestOps extends OpSchema {
  echo: [Uint8Array, Uint8Array];
}

describe('op client cancellation lifecycle', () => {
  let client: OpClient<TestOps>;
  let port: MessagePort;
  let peer: MessagePort;

  beforeEach(() => {
    ({ port1: port, port2: peer } = new MessageChannel());
    client = new OpClient<TestOps>(port, { timeout: 1000 });
    vi.useFakeTimers();
  });

  afterEach(() => {
    client.destroy();
    port.close();
    peer.close();
    vi.useRealTimers();
  });

  it('rejects already aborted calls before transferring their input', async () => {
    const abort = new AbortController();
    abort.abort(new Error('stopped'));
    const post = vi.spyOn(port, 'postMessage');
    const input = new Uint8Array([1, 2, 3]);

    const result = client.call(
      'echo',
      transfer(input, [input.buffer]),
      abort.signal
    );

    await expect(result).rejects.toThrow('stopped');
    expect(input.byteLength).toBe(3);
    expect(post).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
  });

  it('removes the abort listener once a call returns', async () => {
    const abort = new AbortController();
    const remove = vi.spyOn(abort.signal, 'removeEventListener');
    const result = client.call('echo', new Uint8Array([1]), abort.signal);

    port.dispatchEvent(
      new MessageEvent('message', {
        data: { type: 'return', id: 'echo:1', data: new Uint8Array([1]) },
      })
    );

    await expect(result).resolves.toEqual(new Uint8Array([1]));
    expect(remove).toHaveBeenCalledWith('abort', expect.any(Function));
    expect(vi.getTimerCount()).toBe(0);
  });

  it('cleans up pending call timers and abort listeners on destruction', async () => {
    const abort = new AbortController();
    const remove = vi.spyOn(abort.signal, 'removeEventListener');
    const result = client.call('echo', new Uint8Array([1]), abort.signal);

    client.destroy();

    await expect(result).rejects.toThrow('client destroyed');
    expect(remove).toHaveBeenCalledWith('abort', expect.any(Function));
    expect(vi.getTimerCount()).toBe(0);
  });
});
