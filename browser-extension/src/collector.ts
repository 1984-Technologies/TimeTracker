import type { BrowserWindow, ExtensionApi, Tab } from "./browser";
import { validId, type BrowserEvent } from "./protocol";

interface Selection { tabId: number; title?: string; domain?: string }

function pageDomain(url?: string): string | undefined {
  if (!url) return undefined;
  try {
    const parsed = new URL(url);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.hostname.toLowerCase().replace(/\.$/, "");
    }
  } catch { /* Browser-internal or invalid URL. */ }
  return undefined;
}

export class EventCollector {
  private readonly active = new Map<number, Selection>();
  private readonly revisions = new Map<number, number>();
  private focused: number | null = null;
  private focusRevision = 0;
  private snapshotGeneration = 0;

  constructor(
    private readonly api: ExtensionApi,
    private readonly collectTitles: () => boolean,
    private readonly emit: (event: BrowserEvent, occurredAt: number) => void,
    private readonly now: () => number = Date.now,
  ) {}

  // Register synchronously at worker evaluation, before storage initialization.
  listen(): void {
    this.api.tabs.onActivated.addListener(({ tabId, windowId }) => {
      if (!validId(windowId) || !validId(tabId)) return;
      const at = this.now();
      this.touch(windowId);
      this.active.set(windowId, { tabId });
      // Activation itself is observable even if get() fails or title arrives later.
      this.tabEvent("active_tab_changed", windowId, { tabId }, at);
      const revision = this.revisions.get(windowId);
      void this.api.tabs.get(tabId).then((tab) => {
        if (this.revisions.get(windowId) !== revision || tab.incognito) return;
        this.updateMetadata(tabId, windowId, tab.title, pageDomain(tab.url), Math.max(this.now(), at + 1));
      }).catch(() => { /* The tab may have closed before get() completed. */ });
    });
    this.api.tabs.onUpdated.addListener((tabId, change, tab) => {
      const previous = this.active.get(tab.windowId);
      if (tab.incognito || previous?.tabId !== tabId) return;
      const titleChanged = Object.hasOwn(change, "title");
      const urlChanged = Object.hasOwn(change, "url");
      if (!titleChanged && !urlChanged) return;
      this.updateMetadata(tabId, tab.windowId,
        titleChanged ? change.title : previous.title,
        urlChanged ? pageDomain(change.url) : previous.domain,
        this.now());
    });
    this.api.tabs.onRemoved.addListener((tabId, info) => {
      if (this.active.get(info.windowId)?.tabId !== tabId) return;
      this.touch(info.windowId);
      this.active.delete(info.windowId);
      if (!info.isWindowClosing) this.refreshWindow(info.windowId, this.now());
    });
    this.api.tabs.onReplaced.addListener((addedId, removedId) => {
      for (const [windowId, selection] of this.active) {
        if (selection.tabId !== removedId) continue;
        this.touch(windowId);
        const next = { tabId: addedId };
        this.active.set(windowId, next);
        const at = this.now();
        this.tabEvent("active_tab_changed", windowId, next, at);
        const revision = this.revisions.get(windowId);
        void this.api.tabs.get(addedId).then((tab) => {
          if (this.revisions.get(windowId) === revision && !tab.incognito) {
            this.updateMetadata(addedId, windowId, tab.title, pageDomain(tab.url), Math.max(this.now(), at + 1));
          }
        }).catch(() => {});
      }
    });
    this.api.tabs.onDetached.addListener((tabId, { oldWindowId }) => {
      if (this.active.get(oldWindowId)?.tabId === tabId) {
        this.touch(oldWindowId);
        this.active.delete(oldWindowId);
        this.refreshWindow(oldWindowId, this.now());
      }
    });
    this.api.tabs.onAttached.addListener((_tabId, { newWindowId }) => {
      this.refreshWindow(newWindowId, this.now());
    });
    this.api.windows.onFocusChanged.addListener((windowId) => {
      this.focusRevision++;
      this.focused = validId(windowId) ? windowId : null;
      this.focusEvent(this.now());
    });
    this.api.windows.onRemoved.addListener((windowId) => {
      this.touch(windowId);
      this.active.delete(windowId);
      if (this.focused === windowId) {
        this.focusRevision++;
        this.focused = null;
        this.focusEvent(this.now());
      }
    });
    this.api.windows.onCreated.addListener((window) => {
      if (window.incognito || !validId(window.id)) return;
      this.refreshWindow(window.id, this.now());
    });
  }

  // Reconnect sends current state only. It never queues or replays observations.
  async snapshot(stillConnected: () => boolean = () => true): Promise<void> {
    const generation = ++this.snapshotGeneration;
    const revisions = new Map(this.revisions);
    const focusRevision = this.focusRevision;
    const windows = await this.api.windows.getAll({ populate: true, windowTypes: ["normal", "popup"] });
    if (generation !== this.snapshotGeneration || !stillConnected()) return;
    const at = this.now();
    if (this.focusRevision === focusRevision) {
      this.focused = windows.find((window) => window.focused && !window.incognito && validId(window.id))?.id ?? null;
    }
    for (const window of windows) {
      if (!validId(window.id)) continue;
      if (this.revisions.get(window.id) === revisions.get(window.id)) this.readWindow(window, at);
      else {
        const current = this.active.get(window.id);
        if (current) this.tabEvent("active_tab_changed", window.id, current, at);
      }
    }
    this.focusEvent(at);
  }

  private readWindow(window: BrowserWindow, at: number): void {
    if (window.incognito || !validId(window.id)) return;
    const tab = window.tabs?.find((tab) => tab.active && !tab.incognito);
    if (!tab || !validId(tab.id)) return;
    this.touch(window.id);
    const selection = { tabId: tab.id, title: tab.title, domain: pageDomain(tab.url) };
    this.active.set(window.id, selection);
    this.tabEvent("active_tab_changed", window.id, selection, at);
  }

  private touch(windowId: number): void {
    this.revisions.set(windowId, (this.revisions.get(windowId) ?? 0) + 1);
  }

  private refreshWindow(windowId: number, at: number): void {
    if (!validId(windowId)) return;
    this.touch(windowId);
    const revision = this.revisions.get(windowId);
    void this.api.tabs.query({ active: true, windowId }).then((tabs) => {
      if (this.revisions.get(windowId) !== revision) return;
      const tab: Tab | undefined = tabs.find((tab) => !tab.incognito && validId(tab.id));
      if (!tab || !validId(tab.id)) return;
      const previous = this.active.get(windowId);
      if (previous?.tabId === tab.id) {
        this.updateMetadata(tab.id, windowId, tab.title, pageDomain(tab.url), at);
      } else {
        const selection = { tabId: tab.id, title: tab.title, domain: pageDomain(tab.url) };
        this.active.set(windowId, selection);
        this.tabEvent("active_tab_changed", windowId, selection, at);
      }
    }).catch(() => { /* Window closure races are expected. */ });
  }

  private updateMetadata(tabId: number, windowId: number, title: string | undefined, domain: string | undefined, at: number): void {
    const selection = this.active.get(windowId);
    if (!selection || selection.tabId !== tabId) return;
    const domainChanged = selection.domain !== domain;
    const titleChanged = selection.title !== title;
    if (!titleChanged && !domainChanged) return;
    this.touch(windowId);
    selection.title = title;
    selection.domain = domain;
    if (domainChanged || this.collectTitles()) {
      this.tabEvent("active_tab_title_changed", windowId, selection, at);
    }
  }

  private tabEvent(kind: "active_tab_changed" | "active_tab_title_changed", windowId: number, selection: Selection, at: number): void {
    this.emit({ kind, window_id: windowId, tab_id: selection.tabId,
      ...(selection.domain ? { domain: selection.domain } : {}),
      ...(this.collectTitles() && selection.title !== undefined ? { title: selection.title } : {}),
    }, at);
  }

  private focusEvent(at: number): void {
    this.emit(this.focused === null
      ? { kind: "window_focus_changed", window_id: null, focused: false }
      : { kind: "window_focus_changed", window_id: this.focused, focused: true }, at);
  }
}
