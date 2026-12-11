import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { JSDOM } from "jsdom";

const html = readFileSync(new URL("../../crates/client/ui/index.html", import.meta.url), "utf8");
const script = readFileSync(new URL("../../crates/client/ui/app.js", import.meta.url), "utf8");
const token = "A".repeat(43);

async function ui(tray: boolean) {
  const dom = new JSDOM(html, { runScripts: "outside-only" });
  const calls: string[] = [];
  const timers = new Map<number, { callback: () => void; delay: number }>();
  let nextTimer = 0;
  const state = { status: "registered", tray_available: tray, browser_endpoint: "ws://127.0.0.1:50052/browser-events", connected_browsers: [] as string[], qr_svg: "<svg></svg>", device_id: "device", enrollment_url: "http://localhost:5173/devices/register" };
  const win = dom.window as unknown as Window & { __TAURI__: unknown };
  win.__TAURI__ = { core: { invoke: async (command: string) => {
    calls.push(command);
    if (command === "registration_snapshot") return state;
    if (command === "show_browser_pairing_token" || command === "regenerate_browser_pairing_token") return token;
  } } };
  dom.window.setTimeout = ((callback: () => void, delay: number) => {
    timers.set(++nextTimer, { callback, delay });
    return nextTimer;
  }) as typeof dom.window.setTimeout;
  dom.window.clearTimeout = (id) => { timers.delete(id ?? 0); };
  const dialog = dom.window.document.querySelector("dialog")!;
  dialog.showModal = () => { dialog.open = true; };
  dialog.close = () => { dialog.open = false; };
  dom.window.eval(script);
  await new Promise(resolve => setImmediate(resolve));
  const node = <T extends HTMLElement>(id: string) => dom.window.document.getElementById(id) as T;
  const click = async (id: string) => { node(id).click(); await new Promise(resolve => setImmediate(resolve)); };
  const runTimer = async (delay: number) => {
    const timer = Array.from(timers).find(([, timer]) => timer.delay === delay);
    assert.ok(timer, `Expected a ${delay} ms timer`);
    timers.delete(timer[0]);
    timer[1].callback();
    await new Promise(resolve => setImmediate(resolve));
  };
  return { dom, calls, state, node, click, dialog, runTimer, refresh: () => runTimer(500) };
}

test("client pairing controls mask tokens, dismiss copy feedback, and confirm replacement", async () => {
  const app = await ui(true);
  try {
    assert.equal(app.node("browser-pairing").hidden, false);
    assert.equal(app.node("status").textContent, "Device connected.");
    assert.equal(app.node<HTMLInputElement>("browser-token").value, "");
    assert.match(app.node<HTMLInputElement>("browser-token").placeholder, /^•+$/);
    await app.click("show-token");
    assert.equal(app.node<HTMLInputElement>("browser-token").value, token);
    assert.equal(app.node<HTMLInputElement>("browser-token").type, "text");
    await app.click("copy-token");
    assert.ok(app.calls.includes("copy_browser_pairing_token"));
    await app.refresh();
    assert.match(app.node("feedback").textContent!, /copied/);
    await app.runTimer(1000);
    assert.equal(app.node("feedback").textContent, "");
    await app.click("reset-token");
    assert.equal(app.dialog.open, true);
    assert.ok(!app.calls.includes("regenerate_browser_pairing_token"));
    await app.click("cancel-replace");
    assert.equal(app.dialog.open, false);
    assert.ok(!app.calls.includes("regenerate_browser_pairing_token"));
    assert.equal(app.node<HTMLInputElement>("browser-token").value, token);
    await app.click("reset-token");
    await app.click("confirm-replace");
    assert.equal(app.dialog.open, false);
    assert.ok(app.calls.includes("regenerate_browser_pairing_token"));
    assert.equal(app.node<HTMLInputElement>("browser-token").value, "");
    assert.equal(app.node<HTMLInputElement>("browser-token").type, "password");
    assert.match(app.node("feedback").textContent!, /Token replaced/);
    await app.click("close");
    assert.ok(app.calls.includes("close_client"));
  } finally { app.dom.window.close(); }
});

test("client without a tray explains that closing quits and uses the same Close action", async () => {
  const app = await ui(false);
  try {
    assert.match(app.node("status").textContent!, /Closing quits/);
    assert.equal(app.node("close").hidden, false);
    await app.click("close");
    assert.ok(app.calls.includes("close_client"));
    app.state.status = "unregistered";
    await app.refresh();
    assert.equal(app.node("browser-pairing").hidden, false);
    assert.equal(app.node("heading").textContent, "Connect this device");
    await app.click("copy-token");
    assert.ok(app.calls.includes("copy_browser_pairing_token"));
    assert.equal(app.node("enrollment").hidden, false);
  } finally { app.dom.window.close(); }
});

test("connected browser rows are refreshed and removed when sessions end", async () => {
  const app = await ui(true);
  try {
    const list = app.node("connected-browsers");
    const empty = app.node("no-browsers");
    assert.equal(list.hidden, true);
    assert.equal(empty.hidden, false);
    app.state.connected_browsers = ["Chromium", "Firefox"];
    await app.refresh();
    assert.deepEqual(Array.from(list.children, (item) => item.textContent), ["Chromium", "Firefox"]);
    assert.equal(list.hidden, false);
    assert.equal(empty.hidden, true);
    app.state.connected_browsers = [];
    await app.refresh();
    assert.equal(list.children.length, 0);
    assert.equal(list.hidden, true);
    assert.equal(empty.hidden, false);
  } finally { app.dom.window.close(); }
});
