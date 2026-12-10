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
  const timers: (() => void)[] = [];
  const state = { status: "registered", tray_available: tray, browser_endpoint: "ws://127.0.0.1:50052/browser-events", qr_svg: "<svg></svg>", device_id: "device", enrollment_url: "http://localhost:5173/devices/register" };
  const win = dom.window as unknown as Window & { __TAURI__: unknown };
  win.__TAURI__ = { core: { invoke: async (command: string) => {
    calls.push(command);
    if (command === "registration_snapshot") return state;
    if (command === "show_browser_pairing_token" || command === "regenerate_browser_pairing_token") return token;
  } } };
  dom.window.setTimeout = ((callback: () => void) => { timers.push(callback); return 1; }) as typeof dom.window.setTimeout;
  dom.window.eval(script);
  await new Promise(resolve => setImmediate(resolve));
  const node = <T extends HTMLElement>(id: string) => dom.window.document.getElementById(id) as T;
  const click = async (id: string) => { node(id).click(); await new Promise(resolve => setImmediate(resolve)); };
  return { dom, calls, state, timers, node, click };
}

test("client pairing controls show/copy/replace tokens and preserve feedback across refresh", async () => {
  const app = await ui(true);
  try {
    assert.equal(app.node("browser-pairing").hidden, false);
    assert.match(app.node("status").textContent!, /tray/);
    assert.equal(app.node<HTMLInputElement>("browser-token").value, "");
    await app.click("show-token");
    assert.equal(app.node<HTMLInputElement>("browser-token").value, token);
    assert.equal(app.node<HTMLInputElement>("browser-token").type, "text");
    await app.click("copy-token");
    assert.ok(app.calls.includes("copy_browser_pairing_token"));
    app.timers.shift()!();
    await new Promise(resolve => setImmediate(resolve));
    assert.match(app.node("feedback").textContent!, /copied/);
    await app.click("reset-token");
    assert.equal(app.node<HTMLInputElement>("browser-token").value, "");
    assert.equal(app.node<HTMLInputElement>("browser-token").type, "password");
    assert.match(app.node("feedback").textContent!, /Token replaced/);
    await app.click("quit");
    assert.ok(app.calls.includes("quit_client"));
  } finally { app.dom.window.close(); }
});

test("client without a tray explains that closing quits and offers a quit button", async () => {
  const app = await ui(false);
  try {
    assert.match(app.node("status").textContent!, /closing it quits/);
    assert.equal(app.node("quit").hidden, false);
    await app.click("quit");
    assert.ok(app.calls.includes("quit_client"));
    app.state.status = "unregistered";
    app.timers.shift()!();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(app.node("browser-pairing").hidden, false);
    assert.match(app.node("browser-listener-status").textContent!, /starts after device approval/);
    await app.click("copy-token");
    assert.ok(app.calls.includes("copy_browser_pairing_token"));
    assert.equal(app.node("enrollment").hidden, false);
  } finally { app.dom.window.close(); }
});
