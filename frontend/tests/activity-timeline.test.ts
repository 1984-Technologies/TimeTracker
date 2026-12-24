import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement, type ComponentType } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";
import { activityTracks, deviceCoverage, inputRates, normalizeInputRates, prepareSamples, smoothInputRate, timelineGrid } from "../src/timeline";
import type { ActivityInterval, UserAction } from "../src/types";

test("timeline lists the exact app, project, and label for each displayed interval", async (t) => {
  const vite = await createServer({
    logLevel: "silent", optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, hmr: false, watch: null },
  });
  t.after(() => vite.close());
  const { ActivityTimeline } = await vite.ssrLoadModule("/src/components/ActivityTimeline.tsx") as {
    ActivityTimeline: ComponentType<{
      intervals: ActivityInterval[]; rangeStart: string; rangeEnd: string; zoomToActivity?: boolean; onCorrectTab?: () => Promise<void>;
    }>;
  };

  const start = "2026-01-01T10:00:00Z";
  const split = "2026-01-01T10:05:00Z";
  const end = "2026-01-01T10:07:13Z";
  const intervals: ActivityInterval[] = [
    { start, end: split, app: "rustrover", project: "TimeTracker", label: "deep_work", embedding_label: "communication" },
    { start: split, end, app: null, project: null, label: "idle" },
  ];

  const html = renderToStaticMarkup(createElement(ActivityTimeline, { intervals, rangeStart: start, rangeEnd: end }));
  assert.match(html, /<svg[^>]*aria-hidden="true"[^>]*>.*Activity timeline/);
  assert.match(html, />Reset zoom<\/button>/);
  assert.doesNotMatch(html, /·|Full range/);
  assert.match(html, /Activity type<\/dt><dd>Work<\/dd>/);
  assert.doesNotMatch(html, /Rules:|Embeddings:|>Embeddings</);
  assert.match(html, /rustrover.*TimeTracker/);
  assert.equal(activityTracks(intervals).classes.at(-1)?.label, "idle");
  assert.match(html, /aria-label="Zoom in"/);
  assert.match(html, /Timeline overview/);
  assert.match(html, /aria-label="App colors".*rustrover.*<canvas/);
  const earlier = "2026-01-01T09:58:00Z";
  const wider = renderToStaticMarkup(createElement(ActivityTimeline, {
    intervals: [{ start: earlier, end: start, app: "browser", project: null, label: "uncategorized" }, ...intervals],
    rangeStart: earlier,
    rangeEnd: end,
  }));
  const editorSwatch = /background-color:([^"]+)"><\/span>rustrover/;
  const editorColor = html.match(editorSwatch)?.[1];
  assert.ok(editorColor);
  assert.equal(wider.match(editorSwatch)?.[1], editorColor);
  assert.match(html, /aria-label="Vertical axis maxima"/);
  assert.match(html, /Device status<\/dt><dd>Unavailable<\/dd>/);
  assert.match(html, /aria-label="Activity colors".*Work.*Communication.*Distraction.*Idle/);
  assert.match(html, /aria-label="Device coverage colors".*Online.*Unavailable/);
  assert.doesNotMatch(html, /Unavailable when no included device|Hold Ctrl or Command and scroll to zoom/);
  assert.doesNotMatch(html, /Likely unavailable/);
  assert.match(html, /Start<\/dt><dd><time dateTime="2026-01-01T10:00:00.000Z"/i);
  assert.match(html, /End<\/dt><dd><time dateTime="2026-01-01T10:07:13.000Z"/i);
  assert.match(html, /Duration<\/dt><dd>7m 13s<\/dd>/);
  const focused = renderToStaticMarkup(createElement(ActivityTimeline, {
    intervals, rangeStart: "2026-01-01T04:00:00Z", rangeEnd: "2026-01-02T04:00:00Z",
    zoomToActivity: true,
  }));
  assert.match(focused, /Start<\/dt><dd><time dateTime="2026-01-01T10:00:00.000Z"/i);
  assert.match(focused, /End<\/dt><dd><time dateTime="2026-01-01T10:07:13.000Z"/i);
  assert.match(html, /aria-label="Zoom out" disabled=""/);
  assert.match(focused, /aria-label="Zoom out" class=/);
  assert.match(focused, /left:25%;width:0\.50/);

  assert.match(html, /Typing/);
  assert.match(html, /Clicks/);
  assert.match(html, /Movement/);
  const corrected = [{
    ...intervals[0], corrected_label: "distraction", tab_observation: { device_id: "device", event_id: "event" },
  }, intervals[1]] satisfies ActivityInterval[];
  const calibration = renderToStaticMarkup(createElement(ActivityTimeline, {
    intervals: corrected, rangeStart: start, rangeEnd: end, onCorrectTab: async () => {},
  }));
  assert.match(calibration, /Activity type<\/dt><dd>Distraction<\/dd>/);
  assert.match(calibration, /Manually corrected/);
  assert.match(calibration, /Edit classification/);
  assert.doesNotMatch(calibration, /Click a tab interval to correct it/);
  const idle = [{ ...intervals[0], end, is_idle: true }];
  const idleHtml = renderToStaticMarkup(createElement(ActivityTimeline, {
    intervals: idle, rangeStart: start, rangeEnd: end,
  }));
  assert.match(idleHtml, /<dd>rustrover<\/dd>/);
  assert.match(idleHtml, /Activity type<\/dt><dd>Work<\/dd>.*<dd[^>]*>Idle<\/dd>/);
  assert.deepEqual(activityTracks(idle).idle, [{ from: Date.parse(start), to: Date.parse(end) }]);
  assert.deepEqual(activityTracks(idle).classes.map(({ label }) => label), ["deep_work"]);
  assert.doesNotMatch(html, /<table/);
});

test("backend merged tracks render separately from raw observation details", () => {
  const intervals: ActivityInterval[] = [{ start: new Date(0).toISOString(), end: new Date(1000).toISOString(), app: "editor", label: "deep_work", project: null }];
  const tracks = activityTracks(intervals, {
    apps: [{ start: new Date(0).toISOString(), end: new Date(2000).toISOString(), app: "editor", hidden: false }],
    classes: [{ start: new Date(0).toISOString(), end: new Date(2000).toISOString(), label: "communication", corrected: false }],
  });
  assert.equal(tracks.apps[0].to, 2000);
  assert.equal(tracks.classes[0].label, "communication");
  assert.equal(tracks.details[0].to, 1000);
  assert.equal(tracks.details[0].label, "deep_work");
});

test("input rates preserve partial windows and combine concurrent devices", () => {
  const sample = { end: new Date(10_000).toISOString(), duration_ms: 10_000, keys: 5, moves: 40, clicks: 1 };
  const samples = prepareSamples([sample, { ...sample, keys: 0, clicks: 1 }]);
  const rates = inputRates(samples, { from: 5_000, to: 15_000 }, 2);
  assert.deepEqual(rates.map((line) => [...line]), [[30, 0], [12, 0], [480, 0]]);
});

test("device coverage carries pre-range heartbeats forward and marks gaps after expiry", () => {
  const action = (at: number, kind: UserAction["kind"], device_id = "primary"): UserAction => ({
    id: String(at), device_id, occurred_at: new Date(at).toISOString(), kind,
  });
  const heartbeats = [
    action(220_000, { SensorHeartbeat: { observation_type: "Idle" } }, "secondary"),
    action(-30_000, "Heartbeat"),
    action(50_000, { SensorHeartbeat: { observation_type: "Idle" } }),
    action(150_000, { IdleChanged: { idle: false } }),
  ];
  const range = { from: 0, to: 340_000 };
  assert.deepEqual(deviceCoverage(heartbeats, range), [
    { from: 0, to: 140_000, available: true },
    { from: 140_000, to: 220_000, available: false },
    { from: 220_000, to: 310_000, available: true },
    { from: 310_000, to: 340_000, available: false },
  ]);
  assert.deepEqual(deviceCoverage([], range), [{ ...range, available: false }]);
});


test("each input series uses its own peak and zero samples stay at zero", () => {
  const lines = [[15, 30, 0], [3, 0, 12], [0, 0, 0]].map((line) => Float64Array.from(line));
  const normalized = normalizeInputRates(lines);
  assert.deepEqual(normalized.map(({ max, values }) => [max, [...values]]), [
    [30, [0.5, 1, 0]],
    [12, [0.25, 0, 1]],
    [0, [0, 0, 0]],
  ]);
});

test("grid lines align to local clock boundaries and remain anchored while panning", () => {
  const at = (minute: number, second = 0) => new Date(2026, 0, 1, 10, minute, second).getTime();
  assert.deepEqual(timelineGrid({ from: at(3), to: at(183) }, 620), {
    step: 3_600_000, ticks: [at(60), at(120), at(180)],
  });
  assert.deepEqual(timelineGrid({ from: at(3), to: at(43) }, 620), {
    step: 600_000, ticks: [at(10), at(20), at(30), at(40)],
  });
  assert.deepEqual(timelineGrid({ from: at(7), to: at(47) }, 620), {
    step: 600_000, ticks: [at(10), at(20), at(30), at(40)],
  });
  assert.deepEqual(timelineGrid({ from: at(3, 12), to: at(6, 12) }, 620), {
    step: 60_000, ticks: [at(4), at(5), at(6)],
  });
  assert.deepEqual(timelineGrid({ from: at(3, 12), to: at(3, 42) }, 620), {
    step: 10_000, ticks: [at(3, 20), at(3, 30), at(3, 40)],
  });
});

test("input smoothing increasingly blends short spikes as the visible duration grows", () => {
  const flat = new Float64Array(101).fill(0.5);
  const threeHours = 3 * 60 * 60_000;
  assert.deepEqual(smoothInputRate(flat, threeHours), flat);

  const values = new Float64Array(101);
  values[50] = 30;
  const [normalized] = normalizeInputRates([values]);
  const close = smoothInputRate(normalized.values, 30_000);
  const tenMinutes = smoothInputRate(normalized.values, 10 * 60_000);
  const wide = smoothInputRate(normalized.values, threeHours);
  assert.deepEqual(close, normalized.values);
  assert.ok(close[50] > tenMinutes[50] && tenMinutes[50] > wide[50]);
  assert.equal(tenMinutes[52], 0);
  assert.ok(wide[52] > 0);
  assert.equal(wide[48], wide[52]);
  assert.equal(wide[53], 0);
  assert.equal(wide[0], 0);
  assert.equal(normalized.max, 30);
});
