import assert from 'node:assert/strict';
import { getEventListeners } from 'node:events';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';

import { failWithWheelDiagnostics } from '../scripts/verify-desktop-persistence.mjs';

const target = { x: 100, y: 200, iframe: 'null', hit: 'null' };
const version = { product: 'Chrome/test' };
const snapshot = { wheelCount: 0, lastWheel: null };

function setup(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const schedule = t.mock.method(globalThis, 'setTimeout');
  const cancel = t.mock.method(globalThis, 'clearTimeout');
  const ws = Object.assign(new EventTarget(), { readyState: WebSocket.OPEN });
  const page = {
    ws,
    send: t.mock.fn(async () => version),
    evaluate: t.mock.fn(async () => snapshot),
  };
  const original = new Error('The wheel event did not reach the canvas');
  return {
    page,
    original,
    fail: () => failWithWheelDiagnostics(page, original, target),
    assertCleanup(timerCount) {
      assert.equal(getEventListeners(ws, 'close').length, 0);
      assert.equal(getEventListeners(ws, 'error').length, 0);
      assert.equal(schedule.mock.callCount(), timerCount);
      assert.equal(cancel.mock.callCount(), timerCount);
      if (timerCount) {
        assert.equal(
          cancel.mock.calls[0].arguments[0],
          schedule.mock.calls[0].result
        );
      }
    },
  };
}

for (const method of ['send', 'evaluate']) {
  void test(`wheel diagnostics stop at the deadline when ${method} stalls`, async t => {
    const { page, original, fail, assertCleanup } = setup(t);
    const stalled = Promise.withResolvers();
    page[method].mock.mockImplementation(() => stalled.promise);
    let failure;
    const result = fail().catch(error => {
      failure = error;
    });

    t.mock.timers.tick(999);
    await setImmediate();
    assert.equal(failure, undefined);
    t.mock.timers.tick(1);
    await setImmediate();

    assert.equal(failure, original);
    await result;
    assert.equal(page.ws.readyState, WebSocket.OPEN);
    assertCleanup(1);

    stalled.reject(new Error('The CDP request failed after the deadline'));
    await setImmediate();
  });
}

void test('wheel diagnostics include the browser snapshot and original cause', async t => {
  const { original, page, fail, assertCleanup } = setup(t);
  await assert.rejects(fail(), error => {
    assert.equal(error.cause, original);
    const [message, heading, json] = error.message.split('\n');
    assert.equal(message, String(original));
    assert.equal(heading, 'HTML preview wheel diagnostics');
    assert.deepEqual(JSON.parse(json), {
      product: version.product,
      x: target.x,
      y: target.y,
      ...snapshot,
    });
    return true;
  });
  assert.deepEqual(page.send.mock.calls[0].arguments, ['Browser.getVersion']);
  assertCleanup(1);
});

void test('wheel diagnostics preserve the original error when the session is already closed', async t => {
  const { original, page, fail, assertCleanup } = setup(t);
  page.ws.readyState = WebSocket.CLOSED;
  await assert.rejects(fail(), error => error === original);
  assert.equal(page.send.mock.callCount(), 0);
  assert.equal(page.evaluate.mock.callCount(), 0);
  assertCleanup(0);
});

for (const event of ['close', 'error']) {
  void test(`wheel diagnostics preserve the original error on socket ${event}`, async t => {
    const { original, page, fail, assertCleanup } = setup(t);
    const stalled = Promise.withResolvers();
    page.evaluate.mock.mockImplementation(() => stalled.promise);
    const result = fail();
    page.ws.dispatchEvent(new Event(event));
    await assert.rejects(result, error => error === original);
    assertCleanup(1);

    stalled.reject(new Error('The CDP request failed after disconnection'));
    await setImmediate();
  });
}

void test('wheel diagnostics preserve the original error when a CDP request fails', async t => {
  const { original, page, fail, assertCleanup } = setup(t);
  page.send.mock.mockImplementation(async () => {
    throw new Error('The CDP request failed');
  });
  await assert.rejects(fail(), error => error === original);
  assertCleanup(1);
});
