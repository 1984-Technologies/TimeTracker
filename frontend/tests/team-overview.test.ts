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
import { toDateTimeLocal } from "../src/lib";
import { formatRelativeDelta, formatShareDeltaPp, normalizeRoleKey, roleColor } from "../src/roles";
import type { TeamOverviewReport } from "../src/types";
import { recentWorkDays } from "../src/workDays";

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

test("UsersPage authenticity card distinguishes unassessed teams from assessed teams without flags", async (t) => {
  const vite = await createServer({
    logLevel: "silent",
    optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, hmr: false, watch: null },
  });
  t.after(() => vite.close());
  const { UsersPage } = await vite.ssrLoadModule("/src/pages/UsersPage.tsx") as {
    UsersPage: ComponentType;
  };

  const workDays = recentWorkDays(new Date(), "04:00");
  const dayBoundaries = [...workDays.map((day) => day.start), workDays[workDays.length - 1].end];
  const endDay = workDays[workDays.length - 1];
  const startDay = workDays[Math.max(0, workDays.length - 7)];
  const start = new Date(Date.parse(toDateTimeLocal(new Date(startDay.start)))).toISOString();
  const end = new Date(Date.parse(toDateTimeLocal(new Date(endDay.end)))).toISOString();
  const overviewKey = ["team-overview", start, end, dayBoundaries, "embeddings"];

  const makeMember = (id: string, name: string, confidence: number | null) => ({
    id,
    name,
    role: "Backend",
    is_online: false,
    total_tracked_ms: 0,
    active_work_ms: 0,
    idle_time_ms: 0,
    deep_work_ms: 0,
    communication_ms: 0,
    distraction_ms: 0,
    uncategorized_ms: 0,
    context_switches: 0,
    median_focus_streak_ms: 0,
    longest_deep_work_streak_ms: 0,
    overall_human_confidence: confidence,
    daily_work_ms: workDays.map(() => 0),
  });

  const makeReport = (confidences: [number | null, number | null]): TeamOverviewReport => ({
    start,
    end,
    members: [
      makeMember("u1", "Alice", confidences[0]),
      makeMember("u2", "Bob", confidences[1]),
    ],
    roles: [],
    team_median: null,
    summary: {
      total_members: 2,
      active_members: 0,
      online_members: 0,
      flagged_members: 0,
      total_tracked_ms: 0,
      total_active_work_ms: 0,
      total_idle_time_ms: 0,
      total_deep_work_ms: 0,
      total_communication_ms: 0,
      total_distraction_ms: 0,
      total_uncategorized_ms: 0,
      median_active_work_ms: 0,
      median_deep_work_share: 0,
      median_focus_streak_ms: 0,
      median_switches_per_hour: null,
    },
  });

  const client = new QueryClient();
  t.after(() => client.clear());
  client.setQueryData(["users"], [
    { id: "u1", name: "Alice", role: "Backend" },
    { id: "u2", name: "Bob", role: "Backend" },
  ]);

  const render = () =>
    renderToStaticMarkup(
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

  client.setQueryData(overviewKey, makeReport([null, null]));
  const unassessedHtml = render();
  assert.ok(unassessedHtml.includes("Insufficient data"));
  assert.ok(unassessedHtml.includes("0 of 2 assessed"));
  assert.ok(!unassessedHtml.includes("All natural"));

  client.setQueryData(overviewKey, makeReport([0.95, null]));
  const partialHtml = render();
  assert.ok(partialHtml.includes("No flags"));
  assert.ok(partialHtml.includes("1 of 2 assessed"));
  assert.ok(!partialHtml.includes("All natural"));
});
