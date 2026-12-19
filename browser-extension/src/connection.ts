import {
  MAX_BUFFER_BYTES, MAX_MESSAGE_BYTES,
  type BrowserEvent, type BrowserFamily, type ConnectionState, type EmbeddingState, type Settings,
} from "./protocol";

export type Socket = Pick<WebSocket,
  "readyState" | "bufferedAmount" | "send" | "close" | "onopen" | "onmessage" | "onclose" | "onerror"
>;

export interface ConnectionHooks {
  ready(): void;
  embeddingsReady?(): void;
  stateChanged(state: ConnectionState): void;
  rejected(): void;
}

export class ClientConnection {
  state: ConnectionState = "not_paired";
  private socket?: Socket;
  private settings?: Settings;
  private retryTimer?: ReturnType<typeof setTimeout>;
  private handshakeTimer?: ReturnType<typeof setTimeout>;
  private heartbeatTimer?: ReturnType<typeof setInterval>;
  private pendingPing?: string;
  private attempts = 0;
  private pingCount = 0;
  private embeddingSupport = false;
  private embeddingStatus?: EmbeddingState;

  get embeddings(): EmbeddingState {
    if (!this.settings?.embeddings) return "disabled";
    if (this.state !== "connected") return "waiting";
    return this.embeddingSupport ? this.embeddingStatus ?? "preparing" : "unsupported";
  }

  setEmbeddings(enabled: boolean): void {
    if (!this.settings) return;
    this.settings = { ...this.settings, embeddings: enabled };
    this.embeddingStatus = undefined;
    const socket = this.socket;
    if (socket && this.state === "connected" && this.embeddingSupport
      && !this.send({ v: 1, type: "embedding_settings", enabled })) {
      this.failed(socket);
    }
  }

  constructor(
    private readonly sourceId: string,
    private readonly browser: BrowserFamily,
    private readonly hooks: ConnectionHooks,
    private readonly createSocket: (url: string) => Socket = (url) => new WebSocket(url),
  ) {}

  configure(settings: Settings, blocked = false): void {
    this.disconnect();
    this.settings = settings;
    this.attempts = 0;
    if (!settings.token) this.setState("not_paired");
    else if (blocked) this.setState("invalid_token");
    else this.connect();
  }

  retry(): void {
    if (this.settings) this.configure(this.settings);
  }

  // An alarm can wake a suspended worker. Avoid bypassing a running backoff.
  wake(): void {
    if (this.settings?.token && !this.socket && !this.retryTimer && this.state !== "invalid_token") {
      this.connect();
    }
  }

  disconnect(): void {
    clearTimeout(this.retryTimer);
    this.retryTimer = undefined;
    const socket = this.socket;
    this.socket = undefined;
    this.embeddingSupport = false;
    this.embeddingStatus = undefined;
    this.clearSessionTimers();
    if (socket) {
      socket.onopen = socket.onmessage = socket.onclose = socket.onerror = null;
      socket.close();
    }
  }

  sendEvent(event: BrowserEvent, occurredAt: number): void {
    if (this.state !== "connected") return;
    this.send({ v: 1, type: "event", source_id: this.sourceId, occurred_at_ms: occurredAt, event });
  }

  private setState(state: ConnectionState): void {
    this.state = state;
    this.hooks.stateChanged(state);
  }

  private connect(): void {
    if (!this.settings?.token) return;
    this.setState("connecting");
    let socket: Socket;
    try { socket = this.createSocket(`ws://127.0.0.1:${this.settings.port}/browser-events`); }
    catch { this.scheduleRetry(); return; }
    this.socket = socket;
    this.handshakeTimer = setTimeout(() => this.failed(socket), 10_000);
    socket.onopen = () => {
      if (this.socket !== socket) return;
      if (!this.send({
        v: 1, type: "hello", source_id: this.sourceId,
        browser: this.browser, token: this.settings?.token,
      })) this.failed(socket);
    };
    socket.onmessage = (message) => {
      if (this.socket !== socket) return;
      this.receive(message.data, socket);
    };
    socket.onerror = () => this.failed(socket);
    socket.onclose = (event) => {
      // Policy rejection can also be used when the client rotates its token.
      if (event.code === 1008 && this.socket === socket) this.rejectToken();
      else this.failed(socket);
    };
  }

  private receive(data: unknown, socket: Socket): void {
    if (typeof data !== "string" || new TextEncoder().encode(data).length > MAX_MESSAGE_BYTES) {
      this.failed(socket);
      return;
    }
    let message: Record<string, unknown>;
    try {
      const parsed: unknown = JSON.parse(data);
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error();
      message = parsed as Record<string, unknown>;
      if (message.v !== 1) throw new Error();
    } catch { this.failed(socket); return; }
    if (message.type === "error") {
      // Never display/log a peer's free-form message: it may contain a secret.
      if (message.code === "invalid_token") this.rejectToken();
      else this.failed(socket);
      return;
    }
    if (message.type === "ready" && this.state === "connecting") {
      clearTimeout(this.handshakeTimer);
      this.handshakeTimer = undefined;
      this.attempts = 0;
      this.embeddingSupport = message.embeddings === true;
      this.setState("connected");
      if (this.embeddingSupport && this.settings?.embeddings) {
        this.setEmbeddings(true);
        if (this.socket !== socket) return;
      }
      this.heartbeatTimer = setInterval(() => {
        if (this.pendingPing) { this.failed(socket); return; }
        this.pendingPing = `heartbeat-${++this.pingCount}`;
        if (!this.send({ v: 1, type: "ping", id: this.pendingPing })) this.failed(socket);
      }, 20_000);
      this.hooks.ready();
      return;
    }
    if (this.state === "connected" && this.embeddingSupport && message.type === "embedding_status") {
      const status = message.status;
      if (status === "preparing" || status === "ready" || status === "error" || status === "disabled" || status === "unsupported") {
        const wasReady = this.embeddingStatus === "ready";
        this.embeddingStatus = status;
        if (status === "ready" && !wasReady && this.settings?.embeddings) this.hooks.embeddingsReady?.();
        return;
      }
    }
    if (this.state === "connected" && typeof message.id === "string" && message.id.length > 0) {
      if (message.type === "ping") {
        if (!this.send({ v: 1, type: "pong", id: message.id })) this.failed(socket);
        return;
      }
      if (message.type === "pong" && message.id === this.pendingPing) {
        this.pendingPing = undefined;
        return;
      }
    }
    this.failed(socket);
  }

  private send(message: unknown): boolean {
    const socket = this.socket;
    if (!socket || socket.readyState !== 1) return false;
    const json = JSON.stringify(message);
    const bytes = new TextEncoder().encode(json).length;
    if (bytes > MAX_MESSAGE_BYTES || socket.bufferedAmount + bytes > MAX_BUFFER_BYTES) return false;
    try { socket.send(json); return true; }
    catch { this.failed(socket); return false; }
  }

  private rejectToken(): void {
    this.disconnect();
    this.setState("invalid_token");
    this.hooks.rejected();
  }

  private failed(socket: Socket): void {
    if (this.socket !== socket) return;
    this.disconnect();
    this.scheduleRetry();
  }

  private scheduleRetry(): void {
    this.setState("client_unreachable");
    const delay = Math.min(1_000 * 2 ** Math.min(this.attempts++, 5), 30_000);
    this.retryTimer = setTimeout(() => {
      this.retryTimer = undefined;
      this.connect();
    }, delay);
  }

  private clearSessionTimers(): void {
    clearTimeout(this.handshakeTimer);
    clearInterval(this.heartbeatTimer);
    this.handshakeTimer = this.heartbeatTimer = undefined;
    this.pendingPing = undefined;
  }
}
