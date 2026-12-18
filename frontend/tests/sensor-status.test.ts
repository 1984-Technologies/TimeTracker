import assert from "node:assert/strict";
import { resolve } from "node:path";
import { test } from "node:test";
import { createElement, type ComponentType } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";
import type { ObservationType, UserAction } from "../src/types";

test("sensor grid shows combined input, hides its child adapters, and falls back for newer types", async (test) => {
  const vite = await createServer({
    root: resolve(import.meta.dirname, ".."), logLevel: "silent",
    optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, hmr: false, watch: null },
  });
  test.after(() => vite.close());
  const { SensorStatusGrid } = await vite.ssrLoadModule("/src/components/SensorStatusGrid.tsx") as {
    SensorStatusGrid: ComponentType<{ actions: UserAction[]; compact?: boolean }>;
  };
  const types: [string, string][] = [
    ["Idle", "Idle detection"], ["FocusedApplication", "Focused application"],
    ["Keyboard", "Keyboard"], ["MouseClick", "Mouse clicks"], ["MouseMove", "Mouse movement"],
    ["BrowserActivity", "Browser activity"], ["MouseKeyboardActivity", "Mouse and keyboard activity"],
  ];
  const actions: UserAction[] = types.map(([observation_type], index) => ({
    id: String(index), device_id: "device", occurred_at: "2026-11-28T10:00:00Z",
    kind: { AdapterStatus: { adapter_id: `adapter-${index}`, observation_type: observation_type as ObservationType, status: "Available" } },
  }));
  actions.push({
    id: "future", device_id: "device", occurred_at: "2026-11-28T10:00:00Z",
    kind: { AdapterStatus: { adapter_id: "new-adapter", observation_type: "FutureSensor", status: { Unavailable: { reason: "Waiting for input" } } } },
  } as unknown as UserAction);
  const html = renderToStaticMarkup(createElement(SensorStatusGrid, { actions }));
  for (const [type, label] of types) {
    const childAdapter = ["Keyboard", "MouseClick", "MouseMove"].includes(type);
    assert.equal(html.includes(`aria-label="${label}: online"`), !childAdapter, label);
  }
  assert(html.includes('aria-label="FutureSensor: offline"'));
  assert(html.includes("Waiting for input"));

  const otherDevice: UserAction = {
    ...actions[0], id: "other", device_id: "other-device", occurred_at: "2026-11-28T11:00:00Z",
    kind: { AdapterStatus: { adapter_id: "other-idle", observation_type: "Idle", status: { Unavailable: { reason: "Disconnected" } } } },
  };
  const allActions = [...actions, otherDevice];
  const rows = renderToStaticMarkup(createElement("div", null,
    ...["device", "other-device"].map(device => createElement(SensorStatusGrid, {
      key: device, compact: true, actions: allActions.filter(action => action.device_id === device),
    })),
  ));
  assert(rows.includes('aria-label="Idle detection: online"'));
  assert(rows.includes('aria-label="Idle detection: offline"'));
  assert(!rows.includes("Latest reported state"));
  assert.doesNotMatch(rows, /aria-label="(?:Keyboard|Mouse clicks|Mouse movement):/);
  const tooltipIds = [...rows.matchAll(/id="([^"]+)" role="tooltip"/g)].map(match => match[1]);
  assert(tooltipIds.length > 0);
  assert.equal(new Set(tooltipIds).size, tooltipIds.length);

});
