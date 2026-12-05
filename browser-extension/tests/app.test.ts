import assert from "node:assert/strict";
import { test } from "node:test";
import { ExtensionApp } from "../src/app";
import { loadIdentity } from "../src/storage";
import { connectionPort, pairingToken } from "../src/protocol";
import { fakeApi, FakeSocket, flush, MemoryStorage, OTHER_TOKEN, TOKEN } from "./helpers";

test("strict canonical token validation trims paste whitespace and never echoes secrets", () => {
  assert.equal(pairingToken(` \n${TOKEN}\t`), TOKEN);
  for (const token of ["", "bad-secret", TOKEN + "=", TOKEN.slice(0, -1) + "9", TOKEN.slice(1), TOKEN.replace(/A/, "+")]) {
    assert.throws(() => pairingToken(token), (error: unknown) => error instanceof Error && !error.message.includes(token || "bad-secret"));
  }
  for (const port of [0, -1, 65536, 1.5, NaN, "50052"]) assert.throws(() => connectionPort(port));
  assert.equal(connectionPort(65535), 65535);
});

test("profile/session identity survives worker restarts but separates sessions/profiles", async () => {
  const local = new MemoryStorage(); const session = new MemoryStorage();
  const one = await loadIdentity(fakeApi(local, session).api);
  assert.equal((await loadIdentity(fakeApi(local, session).api)).sourceId, one.sourceId);
  const next = await loadIdentity(fakeApi(local).api);
  assert.equal(next.sourceId.split("/")[0], one.sourceId.split("/")[0]);
  assert.notEqual(next.sourceId.split("/")[1], one.sourceId.split("/")[1]);
  const differentProfile = await loadIdentity(fakeApi().api);
  assert.notEqual(differentProfile.sourceId.split("/")[0], one.sourceId.split("/")[0]);
});

function fixture(local = new MemoryStorage(), session = new MemoryStorage()) {
  const f = fakeApi(local, session); const sockets: FakeSocket[] = [];
  new ExtensionApp(f.api, "chromium", () => { const socket = new FakeSocket(); sockets.push(socket); return socket; });
  const request = async (message: unknown) => await f.api.runtime.sendMessage(message) as Record<string, unknown>;
  return { ...f, sockets, request };
}

test("save/connect, ready snapshot, live events, replace and forget via the options API", async () => {
  const f = fixture();
  assert.equal((await f.request({ type: "status" })).state, "not_paired");
  assert.equal((await f.request({ type: "save", token: "secret", port: 50052, collectTitles: true })).ok, false);
  assert.equal(f.sockets.length, 0);
  await f.request({ type: "save", token: ` ${TOKEN}\n`, port: 50052, collectTitles: false });
  const socket = f.sockets[0]!; socket.open();
  f.api.windows.onFocusChanged.emit(1); assert.equal(socket.sent.length, 1);
  f.setWindows([{ id: 3, focused: true, tabs: [{ id: 7, active: true, windowId: 3, title: "Private by default" }] }]);
  socket.receive({ v: 1, type: "ready" }); await flush();
  const snapshot = socket.sent.slice(1);
  assert.equal(snapshot.length, 2);
  assert.equal(JSON.stringify(snapshot).includes("Private by default"), false);
  f.api.windows.onFocusChanged.emit(-1);
  assert.equal(socket.sent.at(-1)!.type, "event");
  const source = socket.sent[0]!.source_id;
  await f.request({ type: "save", token: OTHER_TOKEN, port: 50053, collectTitles: true });
  assert.equal(socket.readyState, 3);
  const replacement = f.sockets[1]!; replacement.open();
  assert.equal(replacement.sent[0]!.source_id, source);
  assert.equal(replacement.sent[0]!.token, OTHER_TOKEN);
  await f.request({ type: "forget" });
  assert.equal(replacement.readyState, 3);
  assert.equal((await f.request({ type: "status" })).state, "not_paired");
  assert.equal(JSON.stringify(f.api.storage.local.data).includes(OTHER_TOKEN), false);
});

test("restore credentials, source and auth-retry pause after worker restart", async () => {
  const local = new MemoryStorage(); const session = new MemoryStorage();
  const f = fixture(local, session);
  await f.request({ type: "save", token: TOKEN, port: 50052, collectTitles: true });
  const socket = f.sockets[0]!; socket.open();
  const source = socket.sent[0]!.source_id;
  socket.receive({ v: 1, type: "error", code: "invalid_token", message: "invalid" });
  await flush();
  const restarted = fixture(local, session);
  assert.equal((await restarted.request({ type: "status" })).state, "invalid_token");
  assert.equal(restarted.sockets.length, 0);
  const newBrowserSession = fixture(local);
  assert.equal((await newBrowserSession.request({ type: "status" })).state, "invalid_token");
  assert.equal(newBrowserSession.sockets.length, 0);
  await restarted.request({ type: "retry" });
  const retry = restarted.sockets[0]!; retry.open();
  assert.equal(retry.sent[0]!.source_id, source);
  assert.equal(retry.sent[0]!.token, TOKEN);
  retry.receive({ v: 1, type: "error", code: "invalid_token", message: "invalid" }); await flush();
  await restarted.request({ type: "save", token: OTHER_TOKEN, port: 50052, collectTitles: false });
  const replacement = restarted.sockets[1]!; replacement.open();
  assert.equal(replacement.sent[0]!.source_id, source);
  await restarted.request({ type: "forget" });
});

test("other extension pages and web pages cannot read pairing settings", async () => {
  const f = fixture(); await f.request({ type: "status" });
  let replied = false;
  for (const sender of [{ id: "other", url: f.api.runtime.getURL("options.html") }, { id: f.api.runtime.id, url: "https://example.com" }, {}]) {
    assert.deepEqual(f.api.runtime.onMessage.emit({ type: "settings" }, sender, () => { replied = true; }), [false]);
  }
  await flush(); assert.equal(replied, false);
});
