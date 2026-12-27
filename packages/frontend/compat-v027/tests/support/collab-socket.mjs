import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';

const [base, modules] = process.argv.slice(1);
const origin = new URL(base);
if (!['127.0.0.1', 'localhost', '[::1]'].includes(origin.hostname)) {
  throw new Error('Use an isolated loopback server');
}
const sockets = new Map();
let http = 0;
let ws = 0;
let received = 0;
let connections = 0;
const encode = bytes => Buffer.from(bytes).toString('base64');

async function dispatch(input) {
  switch (input.op) {
    case 'http': {
      const url = new URL(input.url);
      if (url.origin !== origin.origin)
        throw new Error('Request escaped the fixture');
      http++;
      const response = await fetch(url, {
        method: input.method,
        headers: Object.fromEntries(input.headers),
        body:
          input.body == null ? undefined : Buffer.from(input.body, 'base64'),
        credentials: 'omit',
        redirect: 'error',
        signal: AbortSignal.timeout(20000),
      });
      return {
        status: response.status,
        headers: [...response.headers],
        body: encode(await response.arrayBuffer()),
      };
    }
    case 'connect': {
      const { io } = createRequire(resolve(modules, 'package.json'))(
        'socket.io-client'
      );
      const socket = io(base, {
        transports: ['websocket'],
        forceNew: true,
        reconnection: false,
        timeout: 10000,
        auth: { token: input.token, tokenType: 'jwt' },
        extraHeaders: { 'x-affine-version': '0.27.5' },
      });
      sockets.set(input.device, { socket, events: [] });
      const { events } = sockets.get(input.device);
      socket.onAny((name, packet) => {
        received++;
        if (name.startsWith('space:broadcast-')) {
          events.push([name, packet]);
        }
      });
      await new Promise((ok, fail) => {
        socket.once('connect', ok);
        socket.once('connect_error', fail);
      });
      connections++;
      return null;
    }
    case 'disconnect': {
      sockets.get(input.device).socket.close();
      sockets.delete(input.device);
      return null;
    }
    case 'emit': {
      const { socket } = sockets.get(input.device);
      ws++;
      return await socket.timeout(15000).emitWithAck(input.event, input.body);
    }
    case 'pending':
      return sockets.get(input.device).events.splice(0);
    case 'barrier': {
      // A round trip also gives this connection a chance to receive broadcasts.
      const { socket } = sockets.get(input.device);
      ws++;
      return await socket
        .timeout(15000)
        .emitWithAck('space:load-doc-timestamps', input.body);
    }
    case 'counts':
      return { http, ws, received, connections };
    default:
      throw new Error('Unknown fixture command');
  }
}

try {
  for await (const line of createInterface({ input: process.stdin })) {
    try {
      console.log(JSON.stringify({ data: await dispatch(JSON.parse(line)) }));
    } catch (error) {
      console.log(JSON.stringify({ error: error.message }));
    }
  }
} finally {
  for (const { socket } of sockets.values()) socket.close();
}
