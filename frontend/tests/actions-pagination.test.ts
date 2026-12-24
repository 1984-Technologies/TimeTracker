/// <reference types="vite/client" />
import { afterEach, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";
import type { UserAction } from "../src/types";

const vite = await createServer({
  configFile: false,
  optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null },
});
const { clearSession, setSession } = await vite.ssrLoadModule("/src/session.ts") as typeof import("../src/session");
const { getUserActions } = await vite.ssrLoadModule("/src/api.ts") as typeof import("../src/api");
await vite.close();

const originalFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = originalFetch;
  clearSession();
});

function makeAction(index: number): UserAction {
  return {
    id: `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`,
    device_id: "00000000-0000-4000-8000-000000000001",
    occurred_at: new Date(1_700_000_000_000 + index * 1000).toISOString(),
    kind: "Heartbeat",
  };
}

test("getUserActions supports unpaginated mock arrays", async () => {
  setSession({ expires_in: 900 });
  const expected = [makeAction(0), makeAction(1)];
  globalThis.fetch = async () => Response.json(expected);
  const actual = await getUserActions("u1", { start: "2026-01-01T00:00:00Z", end: "2026-01-02T00:00:00Z" });
  assert.deepEqual(actual, expected);
});

test("getUserActions fetches remaining pages in bounded parallel batches and preserves order", async () => {
  setSession({ expires_in: 900 });
  const all = Array.from({ length: 5_200 }, (_, i) => makeAction(i));
  let inFlight = 0;
  let maxInFlight = 0;
  const requestedOffsets: number[] = [];

  globalThis.fetch = async (input) => {
    const url = new URL(String(input), "http://localhost");
    const offset = Number(url.searchParams.get("offset") ?? "0");
    const limit = Number(url.searchParams.get("limit") ?? "1000");
    requestedOffsets.push(offset);
    inFlight += 1;
    maxInFlight = Math.max(maxInFlight, inFlight);
    // Delay earlier pages longer than later ones to verify output ordering.
    const delayMs = offset === 1000 ? 30 : offset === 2000 ? 5 : 15;
    await new Promise((resolve) => setTimeout(resolve, delayMs));
    inFlight -= 1;
    return Response.json({
      items: all.slice(offset, offset + limit),
      total: all.length,
    });
  };

  const actual = await getUserActions("u1", { start: "2026-01-01T00:00:00Z", end: "2026-01-02T00:00:00Z" });
  assert.equal(actual.length, all.length);
  assert.deepEqual(actual.map((a) => a.id), all.map((a) => a.id));
  assert.equal(requestedOffsets[0], 0);
  assert.ok(maxInFlight > 1, "expected parallel page fetching");
  assert.ok(maxInFlight <= 4, `expected bounded concurrency <= 4, got ${maxInFlight}`);
});

test("getUserActions fetches trailing items if total grows mid-load", async () => {
  setSession({ expires_in: 900 });
  const all = Array.from({ length: 2_300 }, (_, i) => makeAction(i));
  let callCount = 0;

  globalThis.fetch = async (input) => {
    callCount += 1;
    const url = new URL(String(input), "http://localhost");
    const offset = Number(url.searchParams.get("offset") ?? "0");
    const limit = Number(url.searchParams.get("limit") ?? "1000");
    const reportedTotal = callCount === 1 ? 2_000 : all.length;
    return Response.json({
      items: all.slice(offset, offset + limit),
      total: reportedTotal,
    });
  };

  const actual = await getUserActions("u1", { start: "2026-01-01T00:00:00Z", end: "2026-01-02T00:00:00Z" });
  assert.equal(actual.length, all.length);
  assert.deepEqual(actual.map((a) => a.id), all.map((a) => a.id));
});

test("getUserActions handles empty first page cleanly", async () => {
  setSession({ expires_in: 900 });
  globalThis.fetch = async () => Response.json({ items: [], total: 0 });
  const actual = await getUserActions("u1", { start: "2026-01-01T00:00:00Z", end: "2026-01-02T00:00:00Z" });
  assert.deepEqual(actual, []);
});
