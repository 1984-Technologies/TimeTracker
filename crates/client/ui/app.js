/* global window, document */
const invoke = window.__TAURI__.core.invoke;
const element = (id) => document.getElementById(id);
let initialized = false;
let previousStatus;
const messages = {
  checking: () => "Checking registration…",
  unregistered: () => "Waiting for administrator approval.",
  registered: (state) => state.tray_available ? "Device connected. Closing this window keeps collection running in the tray." : "Device connected. Keep this window open while collecting; closing it quits TimeTracker.",
  connection_error: (state) => `Cannot check registration or sign in. Retrying in ${state.retry_seconds} seconds.`,
  stopping: () => "Stopping collection and sending queued events…",
  stopped: (state) => state.failed
    ? "The client stopped with an error. Quit TimeTracker, then restart to try again."
    : "Collection stopped. Quit TimeTracker to exit.",
};

async function refresh() {
  try {
    const state = await invoke("registration_snapshot");
    if (!initialized) {
      // SVG is generated locally in Rust from the validated enrollment URL.
      element("qr").innerHTML = state.qr_svg;
      element("device").textContent = state.device_id;
      element("link").value = state.enrollment_url;
      initialized = true;
    }
    if (state.status !== previousStatus || state.status === "connection_error") {
      const message = messages[state.status](state);
      if (element("status").textContent !== message) element("status").textContent = message;
      element("status").dataset.state = state.status;
      previousStatus = state.status;
    }
    const connected = state.status === "registered";
    element("main").dataset.state = state.status;
    for (const id of ["desktop", "heading"]) element(id).hidden = connected;
    element("browser-listener-status").textContent = connected
      ? "Browser collection is enabled. Paste the token into the extension to connect."
      : ["stopping", "stopped"].includes(state.status)
        ? "Collection is stopped. Restart the client to connect your browser."
        : "You can copy the token now. The browser listener starts after device approval.";
    element("browser-endpoint").textContent = state.browser_endpoint;
    const enrollmentVisible = ["checking", "unregistered", "connection_error"].includes(state.status);
    element("enrollment").hidden = !enrollmentVisible;
    element("intro").hidden = !enrollmentVisible;
    for (const id of ["open", "copy"]) element(id).disabled = !enrollmentVisible;
    element("retry").disabled = !["unregistered", "connection_error"].includes(state.status);
    element("retry").hidden = !enrollmentVisible;
  } catch {
    element("feedback").hidden = false;
    element("feedback").textContent = "Cannot read client status. Quit TimeTracker, then restart.";
  }
  window.setTimeout(refresh, 500);
}

for (const [id, command, message] of [
  ["open", "open_enrollment_link", "Opened registration in your browser."],
  ["copy", "copy_enrollment_link", "Registration link copied."],
  ["retry", "retry_registration", "Checking again…"],
]) {
  element(id).addEventListener("click", async () => {
    element(id).disabled = true;
    try {
      await invoke(command);
      element("feedback").textContent = message;
    } catch (error) {
      element("feedback").textContent = String(error);
    } finally {
      element(id).disabled = false;
    }
  });
}
refresh();

element("show-token").addEventListener("click", async () => {
  try {
    const input = element("browser-token");
    if (input.type === "text") {
      input.type = "password";
      input.value = "";
      element("show-token").textContent = "Show token";
    } else {
      input.value = await invoke("show_browser_pairing_token");
      input.type = "text";
      element("show-token").textContent = "Hide token";
    }
  } catch { element("feedback").textContent = "Could not read the pairing token."; }
});
for (const [id, command, message] of [
  ["copy-token", "copy_browser_pairing_token", "Browser pairing token copied."],
  ["reset-token", "regenerate_browser_pairing_token", "Token replaced. Copy the new token into each browser extension."],
  ["quit", "quit_client", "Stopping TimeTracker…"],
]) {
  element(id).addEventListener("click", async () => {
    element(id).disabled = true;
    try {
      await invoke(command);
      if (id === "reset-token") {
        element("browser-token").value = "";
        element("browser-token").type = "password";
        element("show-token").textContent = "Show token";
      }
      element("feedback").textContent = message;
    } catch (error) { element("feedback").textContent = String(error); }
    finally { element(id).disabled = false; }
  });
}
