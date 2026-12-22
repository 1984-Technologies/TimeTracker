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

test("short app focus folds into the previous app and class without crossing idle", () => {
  const interval = (from: number, to: number, app: string | null, label: ActivityInterval["label"]): ActivityInterval => ({
    start: new Date(from * 1000).toISOString(), end: new Date(to * 1000).toISOString(),
    app, label, project: null,
  });
  const tracks = activityTracks([
    interval(0, 10, "editor", "deep_work"),
    interval(10, 14, "music", "distraction"),
    interval(14, 19, "docs", "deep_work"),
    interval(19, 21, null, "idle"),
    interval(21, 23, "mail", "communication"),
  ]);
  assert.deepEqual(tracks.apps.map(({ app, to }) => [app, to]), [
    ["editor", 14_000], ["docs", 19_000], [null, 21_000], ["mail", 23_000],
  ]);
  assert.deepEqual(tracks.classes.map(({ label, to }) => [label, to]), [
    ["deep_work", 19_000], ["idle", 21_000], ["communication", 23_000],
  ]);
});

test("activity shows a short correction without spreading it to the next uncorrected interval", () => {
  const interval = (start: number, end: number, app: string): ActivityInterval => ({
    start: new Date(start * 1000).toISOString(), end: new Date(end * 1000).toISOString(),
    app, project: null, label: "uncategorized", rule_label: "uncategorized",
  });
  const tracks = activityTracks([
    interval(0, 10, "editor"),
    { ...interval(10, 12, "browser"), corrected_label: "deep_work" },
    interval(12, 14, "chat"),
    { ...interval(14, 20, "editor"), label: "communication" },
  ]);
  assert.deepEqual(tracks.classes, [
    { from: 0, to: 10_000, label: "uncategorized", corrected: false },
    { from: 10_000, to: 12_000, label: "deep_work", corrected: true },
    { from: 12_000, to: 14_000, label: "uncategorized", corrected: false },
    { from: 14_000, to: 20_000, label: "communication", corrected: false },
  ]);
});

test("touching intervals share a drawing span while retaining their observation details", () => {
  const interval = (start: number, end: number, app: string, event_id: string): ActivityInterval => ({
    start: new Date(start * 1000).toISOString(), end: new Date(end * 1000).toISOString(),
    app, project: event_id, label: "deep_work", tab_observation: { device_id: "device", event_id },
  });
  const tracks = activityTracks([
    interval(0, 10, "editor", "first"),
    { ...interval(10, 20, "editor", "corrected"), corrected_label: "deep_work" },
    { ...interval(20, 22, "music", "next"), label: "distraction" },
    interval(23.5, 30, "editor", "after-gap"),
  ]);

  assert.deepEqual(tracks.apps.map(({ from, to, app }) => [from, to, app]), [
    [0, 22_000, "editor"], [23_500, 30_000, "editor"],
  ]);
  assert.deepEqual(tracks.classes.map(({ from, to, label }) => [from, to, label]), [
    [0, 20_000, "deep_work"], [20_000, 22_000, "distraction"], [23_500, 30_000, "deep_work"],
  ]);
  assert.deepEqual(tracks.details.map(({ tab_observation }) => tab_observation?.event_id), [
    "first", "corrected", "next", "after-gap",
  ]);
});

test("the plot fills sub-1.5-second gaps and folds brief spans without changing the underlying intervals", () => {
  const interval = (from: number, to: number, app: string, label: ActivityInterval["label"]): ActivityInterval => ({
    start: new Date(from).toISOString(), end: new Date(to).toISOString(), app, label, project: null,
  });
  const tracks = activityTracks([
    interval(0, 10_000, "editor", "deep_work"),
    interval(11_000, 12_000, "", "uncategorized"),
    { ...interval(12_000, 13_000, "editor", "deep_work"), corrected_label: "communication" },
    interval(13_000, 20_000, "editor", "deep_work"),
    interval(21_499, 28_000, "docs", "communication"),
    interval(29_500, 36_000, "docs", "communication"),
  ]);
  assert.deepEqual(tracks.apps.map(({ from, to, app }) => [from, to, app]), [
    [0, 21_499, "editor"], [21_499, 28_000, "docs"], [29_500, 36_000, "docs"],
  ]);
  assert.deepEqual(tracks.classes.map(({ from, to, label }) => [from, to, label]), [
    [0, 21_499, "deep_work"], [21_499, 28_000, "communication"], [29_500, 36_000, "communication"],
  ]);
  assert.equal(tracks.details[0].to, 10_000);
  assert.equal(tracks.details[1].from, 11_000);
  assert.equal(tracks.details[2].corrected_label, "communication");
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
