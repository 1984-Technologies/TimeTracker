import assert from "node:assert/strict";
import { test } from "node:test";
import { ClientConnection } from "../src/connection";
import { MAX_BUFFER_BYTES, MAX_MESSAGE_BYTES, type Settings } from "../src/protocol";
import { FakeSocket, OTHER_TOKEN, SOURCE, TOKEN } from "./helpers";

const settings: Settings = { token: TOKEN, port: 50052, collectTitles: false, revision: "first" };
const event = { kind: "window_focus_changed", window_id: null, focused: false } as const;

function fixture() {
  const sockets: FakeSocket[] = [];
  const urls: string[] = [];
  let snapshots = 0;
  let rejections = 0;
  const client = new ClientConnection(SOURCE, "firefox", {
    ready: () => { snapshots++; }, rejected: () => { rejections++; }, stateChanged: () => {},
  }, (url) => { urls.push(url); const socket = new FakeSocket(); sockets.push(socket); return socket; });
  return { client, sockets, urls, snapshots: () => snapshots, rejections: () => rejections };
}

test("authenticate before live events, preserve source/time, and never replay dropped events", (t) => {
  const f = fixture(); t.after(() => f.client.disconnect());
  f.client.configure(settings);
  const first = f.sockets[0]!;
  f.client.sendEvent(event, 10);
  first.open();
  assert.deepEqual(first.sent, [{ v: 1, type: "hello", source_id: SOURCE, browser: "firefox", token: TOKEN }]);
  f.client.sendEvent(event, 20);
  first.receive({ v: 1, type: "ready" });
  f.client.sendEvent(event, 30);
  assert.deepEqual(first.sent[1], { v: 1, type: "event", source_id: SOURCE, occurred_at_ms: 30, event });
  assert.equal(f.snapshots(), 1);
  first.end();
  f.client.sendEvent(event, 40);
  f.client.retry();
  const second = f.sockets[1]!; second.open(); second.receive({ v: 1, type: "ready" });
  assert.equal(second.sent.length, 1);
  assert.equal(second.sent[0]!.source_id, SOURCE);
  assert.equal(f.snapshots(), 2);
  assert.equal(f.urls[0], "ws://127.0.0.1:50052/browser-events");
  assert.ok(f.urls.every((url) => !url.includes(TOKEN)));
});

test("reject token, stop retries including wake, and allow explicit retry or replacement", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const f = fixture(); t.after(() => f.client.disconnect());
  f.client.configure(settings);
  const socket = f.sockets[0]!; socket.open();
  socket.receive({ v: 1, type: "error", code: "invalid_token", message: TOKEN });
  assert.equal(f.client.state, "invalid_token");
  assert.equal(f.rejections(), 1);
  f.client.wake(); t.mock.timers.tick(100_000);
  assert.equal(f.sockets.length, 1);
  f.client.retry();
  assert.equal(f.sockets.length, 2);
  f.client.configure({ ...settings, token: OTHER_TOKEN, port: 50053 });
  const replacement = f.sockets[2]!; replacement.open();
  assert.equal(replacement.sent[0]!.token, OTHER_TOKEN);
  assert.equal(replacement.sent[0]!.source_id, SOURCE);
  assert.equal(f.urls[2], "ws://127.0.0.1:50053/browser-events");
  replacement.end(1008);
  assert.equal(f.client.state, "invalid_token");
});

test("heartbeat every 20 seconds, echo ping, require matching pong, and clear timers", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const f = fixture(); t.after(() => f.client.disconnect());
  f.client.configure(settings);
  const socket = f.sockets[0]!; socket.open(); socket.receive({ v: 1, type: "ready" });
  socket.receive({ v: 1, type: "ping", id: "server-heartbeat" });
  assert.deepEqual(socket.sent.at(-1), { v: 1, type: "pong", id: "server-heartbeat" });
  t.mock.timers.tick(20_000);
  assert.deepEqual(socket.sent.at(-1), { v: 1, type: "ping", id: "heartbeat-1" });
  socket.receive({ v: 1, type: "pong", id: "heartbeat-1" });
  t.mock.timers.tick(20_000);
  assert.equal(socket.sent.at(-1)!.id, "heartbeat-2");
  t.mock.timers.tick(20_000);
  assert.equal(socket.readyState, 3);
  assert.equal(f.client.state, "client_unreachable");
  f.client.configure({ ...settings, token: undefined });
  t.mock.timers.tick(100_000);
  assert.equal(f.sockets.length, 1);
  assert.equal(f.client.state, "not_paired");
});

test("handshake timeout and bounded exponential reconnect backoff", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const f = fixture(); t.after(() => f.client.disconnect());
  f.client.configure(settings);
  t.mock.timers.tick(10_000);
  assert.equal(f.client.state, "client_unreachable");
  for (const delay of [1000, 2000, 4000, 8000, 16000, 30000, 30000]) {
    const count = f.sockets.length;
    t.mock.timers.tick(delay - 1); assert.equal(f.sockets.length, count);
    t.mock.timers.tick(1); assert.equal(f.sockets.length, count + 1);
    f.sockets.at(-1)!.end();
  }
});

test("bound UTF-8 message size and socket buffer; drop once without outbox", (t) => {
  const f = fixture(); t.after(() => f.client.disconnect());
  f.client.configure(settings);
  const socket = f.sockets[0]!; socket.open(); socket.receive({ v: 1, type: "ready" });
  socket.bufferedAmount = MAX_BUFFER_BYTES;
  f.client.sendEvent(event, 1);
  socket.bufferedAmount = 0;
  f.client.sendEvent({ kind: "active_tab_changed", window_id: 1, tab_id: 1, title: "🌍".repeat(MAX_MESSAGE_BYTES / 4) }, 2);
  assert.equal(socket.sent.length, 1);
  f.client.sendEvent(event, 3);
  assert.equal(socket.sent.length, 2);
  assert.equal(socket.sent.at(-1)!.occurred_at_ms, 3);
});

test("malformed/oversized control messages are isolated and old sockets cannot affect a new connection", (t) => {
  const f = fixture(); t.after(() => f.client.disconnect());
  for (const data of ["{", "null", "[]", '{"v":2,"type":"ready"}', new ArrayBuffer(4), "x".repeat(MAX_MESSAGE_BYTES + 1)]) {
    f.client.configure(settings);
    const socket = f.sockets.at(-1)!; socket.open(); socket.raw(data);
    assert.equal(f.client.state, "client_unreachable");
  }
  f.client.retry();
  const old = f.sockets.at(-1)!;
  const lateReady = old.onmessage!;
  f.client.retry();
  lateReady.call(old as unknown as WebSocket, { data: '{"v":1,"type":"ready"}' } as MessageEvent);
  assert.equal(f.client.state, "connecting");
});
