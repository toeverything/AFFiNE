import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { createInterface } from 'node:readline';
import { isDeepStrictEqual } from 'node:util';

import { Server } from 'socket.io';

const require = createRequire(import.meta.url);
const { Doc } = require('yjs');
const {
  Awareness,
  applyAwarenessUpdate,
  encodeAwarenessUpdate,
} = require('y-protocols/awareness');
const { io } = require('socket.io-client');

const docId = 'page';
const room = { spaceType: 'workspace', spaceId: 'workspace', docId };
const roomKey = ({ spaceType, spaceId, docId }) =>
  JSON.stringify([spaceType, spaceId, docId]);
const listener = createServer();
const server = new Server(listener, { transports: ['websocket'] });
server.on('connection', socket => {
  socket.on('space:join-batch', async ({ spaces, protocolVersion }, ack) => {
    await socket.join(spaces.map(roomKey));
    ack({ data: { clientId: socket.id, success: true, protocolVersion } });
  });
  socket.on('space:load-doc', (_, ack) => {
    ack({ data: { missing: 'AAA=', state: 'AA==', timestamp: 0 } });
  });
  socket.on('space:load-doc-timestamps', (_, ack) => ack({ data: {} }));
  socket.on('space:load-awarenesses', address => {
    const key = roomKey(address);
    assert(socket.rooms.has(key));
    socket.to(key).emit('space:collect-awareness', address);
  });
  socket.on('space:update-awareness', update => {
    const key = roomKey(update);
    assert(socket.rooms.has(key));
    socket.to(key).emit('space:broadcast-awareness-update', update);
  });
});
listener.listen(0, '127.0.0.1');
await once(listener, 'listening');
const origin = `http://127.0.0.1:${listener.address().port}`;
const doc = new Doc({ guid: docId });
const awareness = new Awareness(doc);
awareness.setLocalState(null);
const js = io(origin, {
  transports: ['websocket'],
  reconnection: false,
  autoConnect: false,
  ackTimeout: 5000,
});
const publish = () => {
  js.emit('space:update-awareness', {
    ...room,
    awarenessUpdate: Buffer.from(
      encodeAwarenessUpdate(awareness, [awareness.clientID])
    ).toString('base64'),
  });
};
js.on('space:collect-awareness', () => {
  if (awareness.getLocalState()) publish();
});
js.on('space:broadcast-awareness-update', ({ awarenessUpdate }) => {
  applyAwarenessUpdate(awareness, Buffer.from(awarenessUpdate, 'base64'), js);
});

let rust;
const incoming = [];
let awaitingFrame;
const commands = {
  async start() {
    const connected = once(js, 'connect', {
      signal: AbortSignal.timeout(5000),
    });
    js.connect();
    await connected;
    const ack = await js.emitWithAck('space:join-batch', {
      spaces: [room],
      clientVersion: '0.27.5',
      protocolVersion: 1,
    });
    assert(ack.data.success);
    rust = new WebSocket(
      `${origin.replace('http', 'ws')}/socket.io/?EIO=4&transport=websocket`
    );
    rust.addEventListener('message', ({ data }) => {
      if (awaitingFrame) {
        const take = awaitingFrame;
        awaitingFrame = undefined;
        take(data);
      } else {
        incoming.push(data);
      }
    });
    await once(rust, 'open', { signal: AbortSignal.timeout(5000) });
    return { origin, clientId: awareness.clientID };
  },
  send({ frame }) {
    rust.send(frame);
  },
  async frame() {
    if (incoming.length) return incoming.shift();
    const { promise, resolve, reject } = Promise.withResolvers();
    const deadline = setTimeout(
      () => reject(new Error('No Rust socket frame')),
      5000
    );
    awaitingFrame = resolve;
    return promise.finally(() => clearTimeout(deadline));
  },
  publish({ state }) {
    awareness.setLocalState(state);
    publish();
  },
  async nativeId() {
    const native = () =>
      Array.from(awareness.getStates().keys()).find(
        id => id !== awareness.clientID
      );
    if (native() !== undefined) return native();
    const { promise, resolve, reject } = Promise.withResolvers();
    const changed = () => {
      if (native() !== undefined) resolve(native());
    };
    const deadline = setTimeout(
      () => reject(new Error('No native awareness state')),
      5000
    );
    awareness.on('change', changed);
    return promise.finally(() => {
      clearTimeout(deadline);
      awareness.off('change', changed);
    });
  },
  async seen({ clientId, state }) {
    const matches = () =>
      isDeepStrictEqual(awareness.getStates().get(clientId) ?? null, state);
    if (matches()) return;
    const { promise, resolve, reject } = Promise.withResolvers();
    const changed = () => {
      if (matches()) resolve();
    };
    const deadline = setTimeout(
      () =>
        reject(
          new Error(
            `Unexpected JS awareness state: ${JSON.stringify(awareness.getStates().get(clientId))}`
          )
        ),
      5000
    );
    awareness.on('change', changed);
    return promise.finally(() => {
      clearTimeout(deadline);
      awareness.off('change', changed);
    });
  },
  disconnect() {
    js.disconnect();
  },
};

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
for await (const line of lines) {
  try {
    const { command, ...args } = JSON.parse(line);
    process.stdout.write(
      JSON.stringify({ value: (await commands[command](args)) ?? null }) + '\n'
    );
  } catch (error) {
    process.stdout.write(JSON.stringify({ error: String(error) }) + '\n');
  }
}
rust?.close();
js.disconnect();
doc.destroy();
await server.close();
