# Windows client

Download `timetracker-client-windows-x64` from a successful **main**
run in [Windows client](https://github.com/1984-Technologies/TimeTracker/actions/workflows/windows-client.yml).
Sign in to GitHub, find it under **Artifacts** (retained for 30 days), and extract the ZIP.
The download contains `TimeTracker.exe` and this file. It targets 64-bit Windows.

Run the app in your signed-in Windows desktop session. It needs the
[Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/),
which is usually installed on Windows 10/11. You do not need Rust, Node.js, or
Docker to run the client itself.

## Server on the same computer

In the repository directory, start the server and dashboard with Docker Desktop
using Linux containers:

```powershell
docker compose -f compose.server.yaml up --build
```

Double-click `TimeTracker.exe`. It defaults to the local server. In the client
window, open the registration link, sign in as `admin` / `change-me-local-only`
(unless changed on the server), select/create a user under **Devices**, and approve
the device. Collection starts after approval.

View metrics at <http://localhost:5173>. Keep the client running to collect
activity; **Quit TimeTracker** stops collection.

## Hosted server

Run the executable from PowerShell after setting its three server addresses:

```powershell
$env:TIMETRACKER_HTTP_URL = "https://tracker.example.com/backend"
$env:GRPC_SERVER_ADDR = "https://tracker.example.com"
$env:TIMETRACKER_FRONTEND_URL = "https://tracker.example.com"
.\TimeTracker.exe
```

Replace `tracker.example.com` with your actual server hostname and port, if any,
and approve the device through the dashboard as above. Dashboard sessions require
HTTPS outside localhost/loopback. See the
[production deployment guide](https://github.com/1984-Technologies/TimeTracker/blob/main/docs/deployment.md)
for the HTTPS gateway setup.
No administrator credentials are bundled in the executable.

`compose.client.yaml` and `compose.both.yaml` are Linux desktop configurations.
For Windows, use the native executable alongside `compose.server.yaml`.

## Keep collecting and connect your browser

Keep the client running to collect activity. When a system tray is available,
closing the window hides it; use **Open TimeTracker** in the tray to reopen it and
**Quit TimeTracker** to stop collection. Without a tray, closing the window exits.

To add browser activity, install the extension and pair it using **Copy token**
under **Connect your browser** in the client window. The extension talks to this
client on `127.0.0.1:50052`, even when the central server is remote. See the
[extension instructions](https://github.com/1984-Technologies/TimeTracker/blob/main/browser-extension/README.md)
for downloads, loading, pairing, and optional local embeddings.

## Windows desktop adapters (development)

`timetracker_client::adapters::windows::default_adapters()` returns five
`DesktopAdapter` implementations for the focused application/title, idle state,
keyboard presses, mouse clicks and mouse movement. The module and its Win32
dependency are compiled only on Windows.
The platform-wide `adapters::default_adapters()` factory selects these adapters
automatically for the client on Windows.

Run the adapters in the interactive user's Windows session. Focus is sampled
every 500 ms; `app_id` is the lowercase full executable path and `title` is
optional. Changes to the title of the same application produce new observations.
Idle is sampled every second using the session's last-input timer, with a default
threshold of 60 seconds; use `IdleAdapter::new(Duration)` to configure it.
Polling adapters publish the initial state and subsequent changes.

Input uses low-level Windows hooks on dedicated message-pump threads. Keyboard
events carry decimal Win32 virtual-key codes without translating them into text.
Mouse events carry button names (`Left`, `Right`, `Middle`, `X1`, `X2`) and screen
coordinates, including negative coordinates on multi-monitor desktops. Adapter status reports API
failures, inaccessible desktops/processes and input queue overflow. Polling
adapters recover automatically when sampling becomes available again. Hooks are
released when their adapter stops. Shutdown also interrupts a blocked output send.
Signals are limited to the accessible desktop/session; services, secure desktops
and protected processes may be unavailable. Focus polling can miss windows that
appear for less than one polling interval.

The standalone smoke example runs the adapters directly without a backend:

```powershell
cargo run -p timetracker-client --example windows_adapter_smoke -- 20
```

Switch windows, change a window title, type, click and move the mouse. The example
uses a three-second idle threshold, prints observations/statuses, then stops.

```powershell
cargo test -p timetracker-client --lib
cargo test -p timetracker-client --lib interactive_windows_session -- --ignored --nocapture
```

The second command needs an unlocked interactive Windows session. Leave the
desktop untouched while it opens a disposable window, changes its Unicode title,
waits for the idle transition, injects F24 and a mouse click into that window,
checks all five observation types and the return to active, then closes the window.
It runs the platform factory through the collection supervisor and checks that
shutdown completes. It is ignored in unattended test runs.
