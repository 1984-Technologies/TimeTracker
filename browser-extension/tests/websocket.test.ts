import assert from "node:assert/strict";
import { once } from "node:events";
import { test } from "node:test";
import { WebSocketServer, type WebSocket as ServerSocket } from "ws";
import { ClientConnection } from "../src/connection";
import { SOURCE, TOKEN } from "./helpers";

async function until(predicate: () => boolean): Promise<void> {
  const end = Date.now() + 3000;
  while (!predicate()) {
    if (Date.now() > end) throw new Error("Timed out waiting for the local test connection.");
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

test("real loopback WebSocket: hello/ready, JSON event, ping/pong, and fresh state after reconnect", async (t) => {
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0, path: "/browser-events" });
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  const received: Record<string, unknown>[][] = [];
  const peers: ServerSocket[] = [];
  server.on("connection", (peer) => {
    const messages: Record<string, unknown>[] = [];
    received.push(messages); peers.push(peer);
    peer.on("message", (data) => messages.push(JSON.parse(data.toString()) as Record<string, unknown>));
  });
  const event = { kind: "active_tab_changed", window_id: 3, tab_id: 17, title: "Rust — Ownership" } as const;
  const client = new ClientConnection(SOURCE, "chromium", {
    ready: () => client.sendEvent(event, 1796119200000),
    rejected: () => {}, stateChanged: () => {},
  });
  t.after(async () => {
    client.disconnect();
    for (const peer of peers) peer.terminate();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  });
  client.configure({ token: TOKEN, port: address.port, collectTitles: true, revision: "test" });
  client.sendEvent(event, 1);
  await until(() => received[0]?.length === 1);
  assert.deepEqual(received[0]![0], { v: 1, type: "hello", source_id: SOURCE, browser: "chromium", token: TOKEN });
  peers[0]!.send(JSON.stringify({ v: 1, type: "ready" }));
  await until(() => received[0]?.length === 2);
  assert.deepEqual(received[0]![1], { v: 1, type: "event", source_id: SOURCE, occurred_at_ms: 1796119200000, event });
  peers[0]!.send(JSON.stringify({ v: 1, type: "ping", id: "client-heartbeat" }));
  await until(() => received[0]?.length === 3);
  assert.deepEqual(received[0]![2], { v: 1, type: "pong", id: "client-heartbeat" });
  peers[0]!.close(); await until(() => client.state === "client_unreachable");
  client.sendEvent(event, 2);
  client.retry(); await until(() => received[1]?.length === 1);
  peers[1]!.send(JSON.stringify({ v: 1, type: "ready" }));
  await until(() => received[1]?.length === 2);
  assert.equal(received[1]![0]!.source_id, SOURCE);
  assert.equal(received[1]![1]!.occurred_at_ms, 1796119200000);
});
