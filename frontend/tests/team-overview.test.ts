import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement, type ComponentType } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createServer } from "vite";
import { readClassifierPreference } from "../src/classifierPreference";
import {
  parseRangeFromParams,
  readDayBoundaryPreference,
  readTeamRangePreference,
} from "../src/rangePreference";
import { formatRelativeDelta, formatShareDeltaPp, normalizeRoleKey, roleColor } from "../src/roles";

test("role helpers produce stable colors, keys, and readable deltas", () => {
  assert.equal(normalizeRoleKey("  Backend  "), "backend");
  assert.equal(roleColor("Backend"), roleColor("  backend "));
  assert.equal(roleColor(null), "#94a3b8");
  assert.equal(formatRelativeDelta(114, 100), "+14%");
  assert.equal(formatRelativeDelta(100, 100), "on median");
  assert.equal(formatRelativeDelta(80, 100), "-20%");
  assert.equal(formatRelativeDelta(50, 0), null);
  assert.equal(formatShareDeltaPp(0.72, 0.66), "+6 pp");
  assert.equal(formatShareDeltaPp(0.5, 0.5), "on median");
});

test("classifier preference honors URL param and defaults safely on SSR", () => {
  assert.equal(readClassifierPreference(new URLSearchParams()), "embeddings");
  assert.equal(readClassifierPreference(new URLSearchParams("classifier=rules")), "rules");
  assert.equal(readClassifierPreference(new URLSearchParams("classifier=embeddings")), "embeddings");
  assert.equal(readClassifierPreference(new URLSearchParams("classifier=unknown")), "embeddings");
});

test("team range preference parses presets, validates custom dates, and defaults safely on SSR", () => {
  assert.deepEqual(readTeamRangePreference(new URLSearchParams()), { kind: "preset", preset: "7d" });
  assert.deepEqual(readTeamRangePreference(new URLSearchParams("preset=28d")), { kind: "preset", preset: "28d" });
  assert.deepEqual(readTeamRangePreference(new URLSearchParams("preset=30d")), { kind: "preset", preset: "28d" });
  assert.deepEqual(readTeamRangePreference(new URLSearchParams("preset=invalid")), { kind: "preset", preset: "7d" });
  assert.deepEqual(
    readTeamRangePreference(new URLSearchParams("start=2026-12-01T00:00:00.000Z&end=2026-12-10T00:00:00.000Z")),
    { kind: "custom", start: "2026-12-01T00:00:00.000Z", end: "2026-12-10T00:00:00.000Z" },
  );
  assert.equal(parseRangeFromParams(new URLSearchParams("start=2026-12-10T00:00:00Z&end=2026-12-01T00:00:00Z")), null);
  assert.equal(parseRangeFromParams(new URLSearchParams("start=garbage&end=2026-12-01T00:00:00Z")), null);
  assert.equal(readDayBoundaryPreference(new URLSearchParams()), "04:00");
  assert.equal(readDayBoundaryPreference(new URLSearchParams("dayStart=06:30")), "06:30");
  assert.equal(readDayBoundaryPreference(new URLSearchParams("dayStart=25:00")), "04:00");
});

test("UsersPage renders team summary, daily chart, members, and role comparison", async (t) => {
  const vite = await createServer({
    logLevel: "silent",
    optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, hmr: false, watch: null },
  });
  t.after(() => vite.close());
  const { UsersPage } = await vite.ssrLoadModule("/src/pages/UsersPage.tsx") as {
    UsersPage: ComponentType;
  };

  const client = new QueryClient();
  client.setQueryData(["users"], [
    { id: "u1", name: "Alice", role: "Backend" },
    { id: "u2", name: "Bob", role: "Backend" },
    { id: "u3", name: "Cara", role: "Frontend" },
  ]);

  const html = renderToStaticMarkup(
    createElement(
      QueryClientProvider,
      { client },
      createElement(
        MemoryRouter,
        { initialEntries: ["/"] },
        createElement(Routes, null, createElement(Route, { path: "/", element: createElement(UsersPage) })),
      ),
    ),
  );

  assert.ok(html.includes("Team activity"));
  assert.ok(html.includes("Team daily hours"));
  assert.ok(html.includes("Comparison by role"));
  assert.ok(html.includes("Alice"));
  assert.ok(html.includes("Backend (2)"));
  assert.ok(html.includes("Frontend (1)"));
  assert.ok(!html.includes("Identifier"));
  client.clear();
});
