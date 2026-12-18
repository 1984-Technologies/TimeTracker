import type { ExtensionApi, Listener, StorageArea, Tab, BrowserWindow } from "../src/browser";
import type { Socket } from "../src/connection";

export const TOKEN = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
export const OTHER_TOKEN = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
export const SOURCE = "11111111-1111-4111-8111-111111111111/22222222-2222-4222-8222-222222222222";

export class Hook<Args extends unknown[]> implements Listener<Args> {
  listeners: ((...args: Args) => unknown)[] = [];
  addListener(listener: (...args: Args) => unknown) { this.listeners.push(listener); }
  emit(...args: Args) { return this.listeners.map((listener) => listener(...args)); }
}

export class MemoryStorage implements StorageArea {
  data: Record<string, unknown> = {};
  async get(keys: string | string[]) {
    return structuredClone(Object.fromEntries((typeof keys === "string" ? [keys] : keys).map((key) => [key, this.data[key]])));
  }
  async set(values: Record<string, unknown>) { Object.assign(this.data, structuredClone(values)); }
}

export function fakeApi(local = new MemoryStorage(), session = new MemoryStorage()) {
  const tabs = new Map<number, Tab>();
  let windows: BrowserWindow[] = [];
  const api = {
    storage: { local, session },
    tabs: {
      get: async (id: number) => { const tab = tabs.get(id); if (!tab) throw new Error("closed"); return tab; },
      query: async ({ windowId }: { active: boolean; windowId: number }) => [...tabs.values()].filter((tab) => tab.windowId === windowId && tab.active),
      onActivated: new Hook<[{ tabId: number; windowId: number }]>(),
      onUpdated: new Hook<[number, { title?: string; url?: string }, Tab]>(),
      onRemoved: new Hook<[number, { windowId: number; isWindowClosing: boolean }]>(),
      onReplaced: new Hook<[number, number]>(),
      onAttached: new Hook<[number, { newWindowId: number }]>(),
      onDetached: new Hook<[number, { oldWindowId: number }]>(),
    },
    windows: {
      getAll: async (_options: { populate: boolean; windowTypes: string[] }) => windows,
      onFocusChanged: new Hook<[number]>(),
      onRemoved: new Hook<[number]>(),
      onCreated: new Hook<[BrowserWindow]>(),
    },
    runtime: {
      id: "test-extension",
      getURL: (path: string) => `chrome-extension://test-extension/${path}`,
      onMessage: new Hook<[unknown, { id?: string; url?: string }, (reply: unknown) => void]>(),
      sendMessage: async (message: unknown): Promise<unknown> => new Promise((resolve) => {
        api.runtime.onMessage.emit(message, { id: api.runtime.id, url: api.runtime.getURL("options.html") }, resolve);
      }),
      openOptionsPage: async () => {},
    },
    action: { onClicked: new Hook<[]>() },
    alarms: { create: () => {}, onAlarm: new Hook<[{ name: string }]>() },
  } satisfies ExtensionApi;
  return { api, tabs, setWindows: (value: BrowserWindow[]) => { windows = value; } };
}

export class FakeSocket implements Socket {
  readyState = 0;
  bufferedAmount = 0;
  onopen: Socket["onopen"] = null;
  onmessage: Socket["onmessage"] = null;
  onclose: Socket["onclose"] = null;
  onerror: Socket["onerror"] = null;
  sent: Record<string, unknown>[] = [];
  send(data: string) { this.sent.push(JSON.parse(data) as Record<string, unknown>); }
  close() { this.readyState = 3; }
  open() { this.readyState = 1; this.onopen?.call(this as unknown as WebSocket, {} as Event); }
  receive(message: unknown) { this.raw(JSON.stringify(message)); }
  raw(data: unknown) { this.onmessage?.call(this as unknown as WebSocket, { data } as MessageEvent); }
  end(code = 1006) { this.readyState = 3; this.onclose?.call(this as unknown as WebSocket, { code } as CloseEvent); }
}

export async function flush() { for (let i = 0; i < 30; i++) await Promise.resolve(); }
