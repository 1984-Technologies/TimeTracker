import type { ExtensionApi } from "./browser";
import { ClientConnection, type Socket } from "./connection";
import { EventCollector } from "./collector";
import { connectionPort, DEFAULT_PORT, pairingToken, type BrowserFamily, type Settings } from "./protocol";
import { loadIdentity, loadSettings } from "./storage";

export class ExtensionApp {
  private settings: Settings = { port: DEFAULT_PORT, collectTitles: false, revision: "" };
  private connection?: ClientConnection;
  private readonly collector: EventCollector;
  private readonly initialized: Promise<void>;
  private mutations: Promise<unknown> = Promise.resolve();
  private connectionEpoch = 0;
  private startupFailed = false;

  constructor(private readonly api: ExtensionApi, browser: BrowserFamily, createSocket?: (url: string) => Socket) {
    this.collector = new EventCollector(api, () => this.settings.collectTitles,
      (event, at) => this.connection?.sendEvent(event, at));
    this.collector.listen();
    api.runtime.onMessage.addListener((message, sender, reply) => {
      // Only our options page may read or change pairing credentials.
      if (sender.id !== api.runtime.id || sender.url !== api.runtime.getURL("options.html")) return false;
      void this.handle(message).then(reply).catch(() => reply({ ok: false, error: "Could not access extension-local settings. Please try again." }));
      return true;
    });
    api.action.onClicked.addListener(() => { void api.runtime.openOptionsPage().catch(() => {}); });
    api.alarms.onAlarm.addListener(({ name }) => {
      if (name === "client-reconnect") void this.initialized.then(() => this.connection?.wake());
    });
    this.initialized = this.initialize(browser, createSocket).catch(() => { this.startupFailed = true; });
  }

  private async initialize(browser: BrowserFamily, createSocket?: (url: string) => Socket): Promise<void> {
    const identity = await loadIdentity(this.api);
    this.settings = await loadSettings(this.api);
    const snapshot = () => {
      const epoch = this.connectionEpoch;
      void this.collector.snapshot(() => this.connection?.state === "connected" && this.connectionEpoch === epoch).catch(() => {});
    };
    this.connection = new ClientConnection(identity.sourceId, browser, {
      stateChanged: () => { this.connectionEpoch++; },
      ready: snapshot,
      embeddingsReady: snapshot,
      rejected: () => {
        const revision = this.settings.revision;
        // Persist rejection across worker/browser restarts without duplicating the secret.
        void this.serialize(() => this.api.storage.local.set({ blockedRevision: revision })).catch(() => {});
      },
    }, createSocket);
    this.connection.configure(this.settings, identity.blockedRevision === this.settings.revision);
    // Timers do not survive MV3 suspension. A persistent alarm wakes the worker;
    // initialization restores identities and reconnects with a fresh snapshot.
    await this.api.alarms.create("client-reconnect", { periodInMinutes: 1 });
  }

  private serialize<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.mutations.then(operation);
    this.mutations = result.catch(() => {});
    return result;
  }

  private status() {
    return {
      state: this.connection?.state ?? "not_paired",
      hasToken: !!this.settings.token,
      embeddingsEnabled: this.settings.embeddings === true,
      embeddingState: this.connection?.embeddings ?? "disabled",
      startupFailed: this.startupFailed,
    };
  }

  private async handle(value: unknown): Promise<unknown> {
    await this.initialized;
    if (this.startupFailed) return { ok: false, error: "Extension storage could not be opened. Reload the extension and try again." };
    if (!value || typeof value !== "object") return { ok: false, error: "Unknown settings action." };
    const message = value as Record<string, unknown>;
    if (message.type === "status") return { ok: true, ...this.status() };
    if (message.type === "settings") return { ok: true, ...this.status(), settings: this.settings };
    if (!["save", "forget", "retry", "embeddings"].includes(String(message.type))) return { ok: false, error: "Unknown settings action." };
    return this.serialize(async () => {
      if (message.type === "embeddings") {
        if (typeof message.enabled !== "boolean") return { ok: false, error: "Invalid embeddings setting." };
        const next = { ...this.settings, embeddings: message.enabled };
        await this.api.storage.local.set({ settings: next });
        this.settings = next;
        this.connection?.setEmbeddings(message.enabled);
      } else if (message.type === "save") {
        let token: string;
        let port: number;
        try {
          token = pairingToken(message.token);
          port = connectionPort(message.port);
          if (typeof message.collectTitles !== "boolean") throw new Error("Choose whether to collect tab titles.");
        } catch (error) {
          return { ok: false, error: error instanceof Error ? error.message : "Check your settings." };
        }
        const next: Settings = { ...this.settings, token, port, collectTitles: message.collectTitles as boolean, revision: crypto.randomUUID() };
        await this.api.storage.local.set({ settings: next, blockedRevision: "" });
        this.settings = next;
        this.connection?.configure(next);
      } else if (message.type === "forget") {
        const next = { port: this.settings.port, collectTitles: this.settings.collectTitles, revision: crypto.randomUUID() };
        await this.api.storage.local.set({ settings: next, blockedRevision: "" });
        this.settings = next;
        this.connection?.configure(next);
      } else {
        await this.api.storage.local.set({ blockedRevision: "" });
        this.connection?.retry();
      }
      return { ok: true, ...this.status() };
    });
  }
}
