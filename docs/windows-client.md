# Windows client

Download `timetracker-client-windows-x64` from a successful **Windows client**
run under the repository's **Actions** tab, then extract the ZIP.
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

## Server on another computer

Run the executable from PowerShell after setting its three server addresses:

```powershell
$env:TIMETRACKER_HTTP_URL = "http://192.168.1.20:8239"
$env:GRPC_SERVER_ADDR = "http://192.168.1.20:50051"
$env:TIMETRACKER_FRONTEND_URL = "http://192.168.1.20:5173"
.\TimeTracker.exe
```

Replace the IP with the hostname/IP printed by the server, and approve the device
through the dashboard as above. These HTTP examples are for local/trusted networks.
No administrator credentials are bundled in the executable.

`compose.client.yaml` and `compose.both.yaml` are Linux desktop configurations.
For Windows, use the native executable alongside `compose.server.yaml`.
