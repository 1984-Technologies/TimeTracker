import assert from "node:assert/strict";
import { test } from "node:test";
import { EventCollector } from "../src/collector";
import type { BrowserWindow, Tab } from "../src/browser";
import type { BrowserEvent } from "../src/protocol";
import { fakeApi, flush } from "./helpers";

function fixture() {
  const f = fakeApi();
  const events: { event: BrowserEvent; at: number }[] = [];
  let titles = true;
  let time = 100;
  const collector = new EventCollector(f.api, () => titles, (event, at) => events.push({ event, at }), () => time);
  collector.listen();
  return { ...f, collector, events, titles: (value: boolean) => { titles = value; }, time: (value: number) => { time = value; } };
}

test("snapshot includes each window's selected tab, optional titles, and normalized focus", async () => {
  const f = fixture();
  f.setWindows([
    { id: 1, focused: true, tabs: [{ id: 5, active: true, windowId: 1, title: "First" }] },
    { id: 2, focused: false, tabs: [{ id: 6, active: true, windowId: 2 }] },
    { id: 3, focused: false, incognito: true, tabs: [{ id: 7, active: true, windowId: 3, title: "Private" }] },
  ]);
  await f.collector.snapshot();
  assert.deepEqual(f.events, [
    { event: { kind: "active_tab_changed", window_id: 1, tab_id: 5, title: "First" }, at: 100 },
    { event: { kind: "active_tab_changed", window_id: 2, tab_id: 6 }, at: 100 },
    { event: { kind: "window_focus_changed", window_id: 1, focused: true }, at: 100 },
  ]);
  f.titles(false); f.events.length = 0;
  await f.collector.snapshot();
  assert.equal("title" in f.events[0]!.event, false);
  f.time(200); f.api.windows.onFocusChanged.emit(-1);
  assert.deepEqual(f.events.at(-1), { event: { kind: "window_focus_changed", window_id: null, focused: false }, at: 200 });
});

test("activation without a title is immediate; late title and active-only updates preserve times", async () => {
  const f = fixture();
  f.api.tabs.onActivated.emit({ windowId: 1, tabId: 4 });
  await flush();
  assert.deepEqual(f.events[0], { event: { kind: "active_tab_changed", window_id: 1, tab_id: 4 }, at: 100 });
  const tab = { id: 4, windowId: 1, active: true, title: "Loaded" };
  f.time(300); f.api.tabs.onUpdated.emit(4, { title: "Loaded" }, tab);
  f.api.tabs.onUpdated.emit(99, { title: "Hidden" }, { ...tab, id: 99, active: false });
  f.api.tabs.onUpdated.emit(4, { title: "Loaded" }, tab);
  assert.equal(f.events.length, 2);
  assert.deepEqual(f.events[1], { event: { kind: "active_tab_title_changed", window_id: 1, tab_id: 4, title: "Loaded" }, at: 300 });
  f.titles(false);
  f.api.tabs.onUpdated.emit(4, { title: "Secret" }, { ...tab, title: "Secret" });
  assert.equal(f.events.length, 2);
});

test("a slow tab lookup cannot overwrite a newer activation or title", async () => {
  const f = fixture();
  let resolve!: (tab: Tab) => void;
  f.api.tabs.get = () => new Promise((done) => { resolve = done; });
  f.api.tabs.onActivated.emit({ windowId: 1, tabId: 4 });
  const firstResolve = resolve;
  f.api.tabs.onActivated.emit({ windowId: 1, tabId: 5 });
  firstResolve({ id: 4, active: true, windowId: 1, title: "Old" });
  f.api.tabs.onUpdated.emit(5, { title: "Newest" }, { id: 5, active: true, windowId: 1 });
  resolve({ id: 5, active: true, windowId: 1, title: "Stale lookup" });
  await flush();
  assert.equal(f.events.length, 3);
  assert.equal((f.events.at(-1)!.event as { title: string }).title, "Newest");
});

test("replacement, closure, movement, and closing a focused window leave no stale selections", async () => {
  const f = fixture();
  f.tabs.set(1, { id: 1, active: true, windowId: 2, title: "one" });
  f.api.tabs.onActivated.emit({ windowId: 2, tabId: 1 }); await flush();
  f.tabs.delete(1); f.tabs.set(3, { id: 3, active: true, windowId: 2, title: "three" });
  f.api.tabs.onReplaced.emit(3, 1); await flush();
  assert.ok(f.events.some(({ event }) => event.kind === "active_tab_changed" && event.tab_id === 3));
  f.tabs.delete(3); f.tabs.set(4, { id: 4, active: true, windowId: 2, title: "four" });
  f.api.tabs.onRemoved.emit(3, { windowId: 2, isWindowClosing: false }); await flush();
  assert.ok(f.events.some(({ event }) => event.kind === "active_tab_changed" && event.tab_id === 4));
  f.tabs.set(4, { id: 4, active: true, windowId: 9 });
  f.api.tabs.onDetached.emit(4, { oldWindowId: 2 });
  f.api.tabs.onAttached.emit(4, { newWindowId: 9 }); await flush();
  assert.ok(f.events.some(({ event }) => event.kind === "active_tab_changed" && event.window_id === 9 && event.tab_id === 4));
  f.api.windows.onFocusChanged.emit(9); f.api.windows.onRemoved.emit(9);
  assert.deepEqual(f.events.at(-1)!.event, { kind: "window_focus_changed", window_id: null, focused: false });
  const count = f.events.length;
  f.api.tabs.onUpdated.emit(4, { title: "Closed" }, { id: 4, active: true, windowId: 9 });
  assert.equal(f.events.length, count);
});

test("snapshot races preserve live focus/tab state and still seed untouched windows", async () => {
  const f = fixture();
  let resolve!: (windows: BrowserWindow[]) => void;
  f.api.windows.getAll = () => new Promise((done) => { resolve = done; });
  const pending = f.collector.snapshot();
  f.api.tabs.onActivated.emit({ windowId: 1, tabId: 10 });
  f.api.windows.onFocusChanged.emit(-1);
  resolve([
    { id: 1, focused: true, tabs: [{ id: 1, windowId: 1, active: true, title: "Stale" }] },
    { id: 2, focused: false, tabs: [{ id: 2, windowId: 2, active: true }] },
  ]);
  await pending;
  assert.ok(f.events.some(({ event }) => event.kind === "active_tab_changed" && event.tab_id === 2));
  assert.ok(!f.events.some(({ event }) => event.kind === "active_tab_changed" && event.tab_id === 1));
  assert.deepEqual(f.events.at(-1)!.event, { kind: "window_focus_changed", window_id: null, focused: false });
  const abandoned = f.collector.snapshot(() => false);
  const count = f.events.length;
  resolve([{ id: 3, focused: true }]); await abandoned;
  assert.equal(f.events.length, count);
});

test("a current snapshot invalidates tab lookups started before authentication", async () => {
  const f = fixture();
  let resolve!: (tab: Tab) => void;
  f.api.tabs.get = () => new Promise((done) => { resolve = done; });
  f.api.tabs.onActivated.emit({ windowId: 1, tabId: 4 });
  f.setWindows([{ id: 1, focused: true, tabs: [{ id: 4, active: true, windowId: 1, title: "Current" }] }]);
  await f.collector.snapshot();
  const count = f.events.length;
  resolve({ id: 4, active: true, windowId: 1, title: "Old lookup" });
  await flush();
  assert.equal(f.events.length, count);
  assert.ok(f.events.some(({ event }) => event.kind === "active_tab_changed" && event.title === "Current"));
});

test("sends hostnames on navigation and clears them for browser pages", async () => {
  const f = fixture();
  f.titles(false);
  const tab = { id: 4, windowId: 1, active: true, title: "Private title" };
  f.setWindows([{ id: 1, focused: true, tabs: [{ ...tab, url: "https://docs.rs:443/path?token=private" }] }]);
  await f.collector.snapshot();
  assert.deepEqual(f.events[0]?.event, {
    kind: "active_tab_changed", window_id: 1, tab_id: 4, domain: "docs.rs",
  });
  f.api.tabs.onUpdated.emit(4, { url: "https://github.com/owner/repo" }, tab);
  assert.deepEqual(f.events.at(-1)?.event, {
    kind: "active_tab_title_changed", window_id: 1, tab_id: 4, domain: "github.com",
  });
  f.api.tabs.onUpdated.emit(4, { url: "about:blank" }, tab);
  assert.deepEqual(f.events.at(-1)?.event, {
    kind: "active_tab_title_changed", window_id: 1, tab_id: 4,
  });
});
