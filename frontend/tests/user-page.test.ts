import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement, type ComponentType } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createServer } from "vite";
import { recentWorkDays } from "../src/workDays";
import { toDateTimeLocal } from "../src/lib";

test("the user page defaults to the last work day at the configured boundary", async (t) => {
  const vite = await createServer({
    logLevel: "silent", optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, hmr: false, watch: null },
  });
  t.after(() => vite.close());
  const { UserPage } = await vite.ssrLoadModule("/src/pages/UserPage.tsx") as { UserPage: ComponentType };

  for (const [search, boundary] of [["", "04:00"], ["?dayStart=06%3A30", "06:30"]]) {
    const days = recentWorkDays(new Date(), boundary);
    const day = days[days.length - 1];
    const client = new QueryClient();
    const iso = (ms: number) => new Date(ms).toISOString();
    client.setQueryData(["daily-work", "test-user", [...days.map((item) => item.start), day.end], []], days.map(() => 0));
    const html = renderToStaticMarkup(createElement(QueryClientProvider, { client },
      createElement(MemoryRouter, { initialEntries: [`/users/test-user${search}`] },
        createElement(Routes, null, createElement(Route, { path: "/users/:userId", element: createElement(UserPage) })),
      ),
    ));
    const start = toDateTimeLocal(new Date(day.start));
    const end = toDateTimeLocal(new Date(day.end));
    assert.ok(html.includes(`max="${end}"`));
    assert.ok(html.includes(`min="${start}"`));
    assert.ok(html.includes(`value="${start}"`));
    assert.ok(html.includes(`value="${end}"`));
    const bars = [...html.matchAll(/aria-pressed="(true|false)"/g)];
    assert.equal(bars.length, 28);
    assert.equal(bars.filter((bar) => bar[1] === "true").length, 1);
    assert.equal(bars.at(-1)?.[1], "true");
    assert.equal([...html.matchAll(/height:0%;min-height:0/g)].length, 28);
    assert.ok(client.getQueryCache().find({
      queryKey: ["analytics", "test-user", iso(day.start), iso(day.end), "embeddings", []],
      exact: true,
    }));
    client.clear();
  }
});


test("application activity is not shown while analytics is pending or has failed", async (t) => {
  const vite = await createServer({
    logLevel: "silent", optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, hmr: false, watch: null },
  });
  t.after(() => vite.close());
  const { UserPage } = await vite.ssrLoadModule("/src/pages/UserPage.tsx") as { UserPage: ComponentType };
  const day = recentWorkDays(new Date(), "04:00").at(-1)!;
  const start = new Date(day.start).toISOString();
  const end = new Date(day.end).toISOString();
  const client = new QueryClient({ defaultOptions: { queries: { retryOnMount: false } } });
  t.after(() => client.clear());
  client.setQueryData(["actions", "test-user", start, end], []);
  const analyticsKey = ["analytics", "test-user", start, end, "embeddings", []];
  const render = () => renderToStaticMarkup(createElement(QueryClientProvider, { client },
    createElement(MemoryRouter, { initialEntries: ["/users/test-user"] },
      createElement(Routes, null, createElement(Route, { path: "/users/:userId", element: createElement(UserPage) })),
    ),
  ));
  const pending = render();
  assert.match(pending, /Computing behavioral analytics/);
  assert.doesNotMatch(pending, /Application activity|Preparing application chart|No focused-application intervals/);
  const query = client.getQueryCache().find({ queryKey: analyticsKey, exact: true })!;
  query.setState({ status: "error", error: new Error("Analytics unavailable"), fetchStatus: "idle" });
  const failed = render();
  assert.match(failed, /Analytics unavailable/);
  assert.doesNotMatch(failed, /Application activity|Preparing application chart|No focused-application intervals/);
});
