import { extensionApi, type ExtensionApi } from "./browser";
import { connectionPort, pairingToken, type ConnectionState } from "./protocol";

const labels: Record<ConnectionState, [string, string]> = {
  not_paired: ["Not paired", "Paste a token from your local TimeTracker client to start collecting browser events."],
  connecting: ["Connecting…", "Connecting and authenticating with the local client."],
  connected: ["Connected", "Sending active-tab and browser-focus events to the local client."],
  invalid_token: ["Invalid token", "The client rejected this token. If you regenerated it, paste the replacement and choose Save and Connect. Automatic retries are paused."],
  client_unreachable: ["Client unreachable", "Check that the Rust client is running and the port matches. Retrying automatically. If you regenerated the token, paste the replacement and reconnect."],
};

interface Reply {
  ok: boolean;
  error?: string;
  state?: ConnectionState;
  hasToken?: boolean;
  settings?: { token?: string; port: number; collectTitles: boolean };
}

export async function mountOptions(doc: Document, api: ExtensionApi): Promise<() => void> {
  const form = doc.querySelector<HTMLFormElement>("#pairing")!;
  const token = doc.querySelector<HTMLInputElement>("#token")!;
  const port = doc.querySelector<HTMLInputElement>("#port")!;
  const titles = doc.querySelector<HTMLInputElement>("#titles")!;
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
    if (reply.state && Object.hasOwn(labels, reply.state)) {
      const [label, description] = labels[reply.state];
      status.textContent = label;
      status.dataset.state = reply.state;
      detail.textContent = description;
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

  reveal.addEventListener("click", () => {
    const show = token.type === "password";
    token.type = show ? "text" : "password";
    reveal.textContent = show ? "Hide" : "Show";
    reveal.setAttribute("aria-pressed", String(show));
  });
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    void action(async () => {
      const savedToken = pairingToken(token.value);
      const savedPort = connectionPort(Number(port.value));
      const reply = await send({ type: "save", token: savedToken, port: savedPort, collectTitles: titles.checked });
      render(reply);
      token.value = savedToken;
      notice.textContent = "Settings saved on this browser profile.";
    });
  });
  forget.addEventListener("click", () => { void action(async () => {
    render(await send({ type: "forget" }));
    token.value = "";
    token.type = "password";
    reveal.textContent = "Show";
    reveal.setAttribute("aria-pressed", "false");
    notice.textContent = "Pairing token forgotten. Browser event transmission has stopped.";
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
