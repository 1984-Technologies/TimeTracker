// Only the WebExtension API surface used by this package. Chrome 120+ and
// Firefox 128+ support these promise-based methods. Runtime replies use the
// sendResponse/return-true form supported by both browsers.
export interface Listener<Args extends unknown[]> {
  addListener(listener: (...args: Args) => unknown): void;
}

export interface Tab {
  id?: number;
  windowId: number;
  active: boolean;
  title?: string;
  url?: string;
  incognito?: boolean;
}

export interface BrowserWindow {
  id?: number;
  focused: boolean;
  incognito?: boolean;
  tabs?: Tab[];
}

export interface StorageArea {
  get(keys: string | string[]): Promise<Record<string, unknown>>;
  set(values: Record<string, unknown>): Promise<void>;
}

export interface ExtensionApi {
  storage: { local: StorageArea; session: StorageArea };
  tabs: {
    get(id: number): Promise<Tab>;
    query(query: { active: boolean; windowId: number }): Promise<Tab[]>;
    onActivated: Listener<[{ tabId: number; windowId: number }]>;
    onUpdated: Listener<[number, { title?: string; url?: string }, Tab]>;
    onRemoved: Listener<[number, { windowId: number; isWindowClosing: boolean }]>;
    onReplaced: Listener<[number, number]>;
    onAttached: Listener<[number, { newWindowId: number }]>;
    onDetached: Listener<[number, { oldWindowId: number }]>;
  };
  windows: {
    getAll(options: { populate: boolean; windowTypes: string[] }): Promise<BrowserWindow[]>;
    onFocusChanged: Listener<[number]>;
    onRemoved: Listener<[number]>;
    onCreated: Listener<[BrowserWindow]>;
  };
  runtime: {
    id: string;
    getURL(path: string): string;
    sendMessage(message: unknown): Promise<unknown>;
    openOptionsPage(): Promise<void>;
    onMessage: Listener<[unknown, { id?: string; url?: string }, (reply: unknown) => void]>;
  };
  action: { onClicked: Listener<[]> };
  alarms: {
    create(name: string, info: { periodInMinutes: number }): void | Promise<void>;
    onAlarm: Listener<[{ name: string }]>;
  };
}

export function extensionApi(): ExtensionApi {
  const scope = globalThis as typeof globalThis & {
    browser?: ExtensionApi;
    chrome?: ExtensionApi;
  };
  const api = scope.browser ?? scope.chrome;
  if (!api) throw new Error("Open this screen from the installed TimeTracker extension.");
  return api;
}
