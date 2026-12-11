import { extensionApi, type ExtensionApi } from "./browser";
import { connectionPort, pairingToken, type ConnectionState, type EmbeddingState } from "./protocol";

const labels: Record<ConnectionState, [string, string]> = {
  not_paired: ["Not paired", ""],
  connecting: ["Connecting…", ""],
  connected: ["Connected", ""],
  invalid_token: ["Invalid token", "Automatic retries are paused. If you regenerated the token, paste the replacement."],
  client_unreachable: ["Client unreachable", "Check that TimeTracker is running and the port matches."],
};

const embeddingLabels: Record<EmbeddingState, string> = {
  disabled: "Off",
  waiting: "Waiting for the paired TimeTracker client.",
  unsupported: "Update the TimeTracker desktop client to use local embeddings.",
  preparing: "Preparing the local model…",
  ready: "Local model ready",
  error: "Could not prepare the model. Turn embeddings off and on to retry.",
};

interface Reply {
  ok: boolean;
  error?: string;
  state?: ConnectionState;
  hasToken?: boolean;
  embeddingsEnabled?: boolean;
  embeddingState?: EmbeddingState;
  settings?: { token?: string; port: number; collectTitles: boolean };
}

export async function mountOptions(doc: Document, api: ExtensionApi): Promise<() => void> {
  const form = doc.querySelector<HTMLFormElement>("#pairing")!;
  const token = doc.querySelector<HTMLInputElement>("#token")!;
  const port = doc.querySelector<HTMLInputElement>("#port")!;
  const titles = doc.querySelector<HTMLInputElement>("#titles")!;
  const embeddings = doc.querySelector<HTMLInputElement>("#embeddings")!;
  const embeddingState = doc.querySelector<HTMLElement>("#embedding-state")!;
  const reveal = doc.querySelector<HTMLButtonElement>("#reveal")!;
  const forget = doc.querySelector<HTMLButtonElement>("#forget")!;
  const retry = doc.querySelector<HTMLButtonElement>("#retry")!;
  const error = doc.querySelector<HTMLElement>("#error")!;
  const status = doc.querySelector<HTMLElement>("#status")!;
  const detail = doc.querySelector<HTMLElement>("#status-detail")!;
  const notice = doc.querySelector<HTMLElement>("#notice")!;
  let busy = false;
  let revision = 0;
  let disposed = false;
  let poll: ReturnType<typeof setTimeout> | undefined;

  const render = (reply: Reply) => {
    if (!reply.ok) throw new Error(reply.error ?? "Could not read extension settings.");
    if (reply.state && Object.hasOwn(labels, reply.state) && status.dataset.state !== reply.state) {
      const [label, description] = labels[reply.state];
      status.textContent = label;
      status.dataset.state = reply.state;
      detail.textContent = description;
    }
    if (reply.embeddingsEnabled !== undefined) embeddings.checked = reply.embeddingsEnabled;
    if (reply.embeddingState && Object.hasOwn(embeddingLabels, reply.embeddingState)) {
      const label = embeddingLabels[reply.embeddingState];
      if (embeddingState.textContent !== label) embeddingState.textContent = label;
    }
    forget.disabled = !reply.hasToken;
    retry.disabled = !reply.hasToken;
  };
  const send = async (message: unknown) => await api.runtime.sendMessage(message) as Reply;
  const report = (cause: unknown) => {
    error.textContent = cause instanceof Error ? cause.message : "Could not reach the extension background. Reload this screen.";
  };
  const action = async (operation: () => Promise<void>) => {
    if (busy) return;
    busy = true;
    revision++;
    error.textContent = "";
    notice.textContent = "";
    form.setAttribute("aria-busy", "true");
    try { await operation(); } catch (cause) { report(cause); }
    finally { busy = false; form.removeAttribute("aria-busy"); }
  };

  const setTokenVisibility = (show: boolean) => {
    token.type = show ? "text" : "password";
    reveal.textContent = show ? "Hide" : "Show";
    reveal.setAttribute("aria-pressed", String(show));
  };
  embeddings.addEventListener("change", () => {
    const enabled = embeddings.checked;
    if (busy) {
      embeddings.checked = !enabled;
      return;
    }
    void action(async () => {
      embeddings.disabled = true;
      try { render(await send({ type: "embeddings", enabled })); }
      catch (cause) { embeddings.checked = !enabled; throw cause; }
      finally { embeddings.disabled = false; }
    });
  });
  reveal.addEventListener("click", () => setTokenVisibility(token.type === "password"));
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    void action(async () => {
      const savedToken = pairingToken(token.value);
      const savedPort = connectionPort(Number(port.value));
      const reply = await send({ type: "save", token: savedToken, port: savedPort, collectTitles: titles.checked });
      render(reply);
      token.value = savedToken;
      notice.textContent = "Settings saved.";
    });
  });
  forget.addEventListener("click", () => { void action(async () => {
    render(await send({ type: "forget" }));
    token.value = "";
    setTokenVisibility(false);
    notice.textContent = "Pairing token forgotten.";
  }); });
  retry.addEventListener("click", () => { void action(async () => render(await send({ type: "retry" }))); });

  try {
    const reply = await send({ type: "settings" });
    render(reply);
    if (reply.settings) {
      token.value = reply.settings.token ?? "";
      port.value = String(reply.settings.port);
      titles.checked = reply.settings.collectTitles;
    }
  } catch (cause) { report(cause); }

  const refresh = async () => {
    const current = revision;
    try {
      if (!busy) {
        const reply = await send({ type: "status" });
        if (!disposed && !busy && current === revision) render(reply);
      }
    } catch { /* A waking background worker can briefly be unavailable. */ }
    if (!disposed) poll = setTimeout(() => { void refresh(); }, 1_000);
  };
  poll = setTimeout(() => { void refresh(); }, 1_000);
  const dispose = () => { disposed = true; clearTimeout(poll); token.value = ""; };
  doc.defaultView?.addEventListener("pagehide", dispose, { once: true });
  return dispose;
}

if (typeof document !== "undefined") {
  void mountOptions(document, extensionApi());
}
