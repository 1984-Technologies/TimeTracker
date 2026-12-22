/* global window, document */
const invoke = window.__TAURI__.core.invoke;
const element = (id) => document.getElementById(id);
let initialized = false;
let previousStatus;
let previousBrowsers = "";
let feedbackTimer;
const messages = {
  checking: () => "Checking registration…",
  unregistered: () => "Waiting for administrator approval.",
  registered: (state) => state.tray_available ? "Device connected." : "Device connected. Closing quits TimeTracker.",
  connection_error: (state) => `Registration check failed. Retrying in ${state.retry_seconds} seconds.`,
  stopping: () => "Stopping collection…",
  stopped: (state) => state.failed
    ? "Collection failed. Restart TimeTracker to try again."
    : "Collection stopped.",
};

function renderBrowsers(browsers) {
  const names = browsers.join(", ");
  if (names === previousBrowsers) return;
  previousBrowsers = names;
  const list = element("connected-browsers");
  list.replaceChildren(...browsers.map((name) => {
    const item = document.createElement("li");
    item.textContent = name;
    return item;
  }));
  list.hidden = browsers.length === 0;
  element("no-browsers").hidden = browsers.length !== 0;
}

function showFeedback(message, duration = 1000, isError = false) {
  window.clearTimeout(feedbackTimer);
  const feedback = element("feedback");
  feedback.dataset.error = String(isError);
  feedback.textContent = message;
  feedbackTimer = window.setTimeout(() => { feedback.textContent = ""; }, duration);
}

async function refresh() {
  try {
    const state = await invoke("registration_snapshot");
    if (!initialized) {
      // SVG is generated locally in Rust from the validated enrollment URL.
      element("qr").innerHTML = state.qr_svg;
      element("device").textContent = state.device_id;
      element("link").value = state.enrollment_url;
      element("browser-endpoint").textContent = state.browser_endpoint;
      initialized = true;
    }
    const enrollmentVisible = ["checking", "unregistered", "connection_error"].includes(state.status);
    if (state.status !== previousStatus || state.status === "connection_error") {
      const message = messages[state.status](state);
      if (element("status").textContent !== message) element("status").textContent = message;
      element("status").dataset.state = state.status;
      element("status").dataset.failed = String(state.failed === true);
      element("heading").textContent = enrollmentVisible ? "Connect this device" : "Desktop client";
      previousStatus = state.status;
    }
    element("enrollment").hidden = !enrollmentVisible;
    for (const id of ["open", "copy"]) element(id).disabled = !enrollmentVisible;
    element("retry").disabled = !["unregistered", "connection_error"].includes(state.status);
    renderBrowsers(state.connected_browsers);
  } catch {
    showFeedback("Could not read client status. Restart TimeTracker.", 5000, true);
  }
  window.setTimeout(refresh, 500);
}

for (const [id, command, message] of [
  ["open", "open_enrollment_link", "Opened registration in your browser."],
  ["copy", "copy_enrollment_link", "Registration link copied."],
  ["retry", "retry_registration", "Checking again…"],
  ["copy-token", "copy_browser_pairing_token", "Pairing token copied."],
]) {
  element(id).addEventListener("click", async () => {
    element(id).disabled = true;
    try {
      await invoke(command);
      showFeedback(message);
    } catch (error) {
      showFeedback(String(error), 5000, true);
    } finally {
      element(id).disabled = false;
    }
  });
}
refresh();

function showToken(token = "") {
  const input = element("browser-token");
  input.type = token ? "text" : "password";
  input.value = token;
  element("show-token").textContent = token ? "Hide" : "Show";
  element("show-token").setAttribute("aria-pressed", String(Boolean(token)));
}

const reveal = element("show-token");
const reset = element("reset-token");
const dialog = element("replace-dialog");
reveal.addEventListener("click", async () => {
  reset.disabled = true;
  reveal.disabled = true;
  try {
    showToken(element("browser-token").type === "text" ? "" : await invoke("show_browser_pairing_token"));
  } catch { showFeedback("Could not read the pairing token.", 5000, true); }
  finally { reset.disabled = false; reveal.disabled = false; }
});
reset.addEventListener("click", () => dialog.showModal());
element("cancel-replace").addEventListener("click", () => dialog.close());
element("confirm-replace").addEventListener("click", async () => {
  dialog.close();
  reset.disabled = true;
  reveal.disabled = true;
  try {
    await invoke("regenerate_browser_pairing_token");
    showToken();
    showFeedback("Token replaced. Pair your browsers again.");
  } catch (error) { showFeedback(String(error), 5000, true); }
  finally { reset.disabled = false; reveal.disabled = false; }
});

element("close").addEventListener("click", async () => {
  showToken();
  try { await invoke("close_client"); }
  catch (error) { showFeedback(String(error), 5000, true); }
});
