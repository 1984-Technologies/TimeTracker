# TimeTracker 

Nothing special. Just another time tracker written in Rust.

For the hosted server, see [manual deployment from GitHub Actions](docs/deployment.md).
Main builds publish versioned server/dashboard images to GHCR; the **Deploy server**
button updates the remote stack behind the existing Caddy HTTPS endpoint.

## Start the project

Three Compose configurations, with fixed ports: dashboard `5173`, API `8239`,
gRPC `50051`. Run from the repository root.

### A — Server and dashboard

```sh
docker compose -f compose.server.yaml up --build
```

Starts PostgreSQL, the server, and the dashboard. The server prints the dashboard
link and hostname to enter in the client. For remote clients, prefix the command
with `SERVER_HOST=192.168.1.20` using your server's IP/hostname.

The **Server Docker images** workflow also produces ready-to-load server and
dashboard image artifacts. See [using CI-built images](docs/server-images.md) to
start Compose with `--no-build` instead of compiling locally.

### B — Native client (recommended)

Download `timetracker-client-linux-x64` from the **Linux client** workflow or
`timetracker-client-windows-x64` from **Windows client** in GitHub Actions. Both
workflows build on pushes to `main` and this feature branch, pull requests, tags,
and manual runs.

For Linux, extract the ZIP and its tarball, then run `./timetracker-client` in your
desktop session. For Windows, extract the ZIP and open `TimeTracker.exe`. Both
default to the local server; approve the device through the dashboard after opening
the client's registration link. See the [Linux instructions](docs/linux-client.md)
and [Windows instructions](docs/windows-client.md) for runtime requirements and
remote server addresses.

Native clients use your desktop session directly, without container display,
D-Bus, or input-device mounts. Linux still needs GUI libraries and host input
permissions; a local Rust build is not required.

### Optional — Client container (Linux)

```sh
docker compose -f compose.client.yaml run --build --rm client
```

Enter the server hostname/IP at the prompt; Enter uses `localhost`. Alternatively,
set `SERVER_HOST` and use `docker compose -f compose.client.yaml up --build`.
Copy the registration link from the client window into your browser, sign in,
and approve the device under **Devices**. Collection starts after approval.

### C — Server and client together (Linux)

```sh
docker compose -f compose.both.yaml up --build
```

Starts both, configures the client for the local server, and approves it as
**Local user** automatically. Dashboard: `http://localhost:5173`.

Login defaults to `admin` / `change-me-local-only`. These configurations use a fixed
development signing key; set `JWT_SECRET` and `INITIAL_ADMIN_PASSWORD` for other uses.
Database and client identity are kept in named volumes. Ctrl+C stops the stack;
`docker compose -f <configuration>.yaml down` removes its containers.

The client containers require a Linux graphical session (KDE/Hyprland for desktop
sensors). They share the host display, session sockets, and input devices.
UID/GID default to `1000`; set
`LOCAL_UID`/`LOCAL_GID` to your user/group IDs if different. Sensor access follows
your host user's permissions. No host Rust, Node.js, Python, or launch scripts needed.

### Windows

Use the native Windows executable for desktop tracking. The **Windows client**
GitHub Actions workflow builds it on pushes to `main` and this feature branch,
pull requests, version tags, and manual runs. Download the
`timetracker-client-windows-x64` artifact from a successful run and extract it.

Start the backend with `docker compose -f compose.server.yaml up --build` in
Docker Desktop (Linux containers), then double-click `TimeTracker.exe` and approve
the device in the dashboard. No local Rust build is required. The executable
requires the [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/).
See [Windows client instructions](docs/windows-client.md) for remote servers and
the registration steps.

## Building

Install Rust and the Protobuf compiler (`protoc`), and make sure both are available in `PATH`.
CI uses protoc 34.0. Building the graphical client requires `--features desktop-ui`.
On Debian/Ubuntu, install the native build dependencies with:

```sh
sudo apt-get install build-essential pkg-config protobuf-compiler libinput-dev libudev-dev libwebkit2gtk-4.1-dev libxdo-dev
```

Then run `cargo check --workspace --all-targets` and `cargo test --workspace`.

The client reads its HTTP API from `TIMETRACKER_HTTP_URL` (default: `http://localhost:8239`),
dashboard from `TIMETRACKER_FRONTEND_URL` (default: `http://localhost:5173`), and gRPC
server from `GRPC_SERVER_ADDR` (default: `127.0.0.1:50051`). Compose configures these together.


## Roadmap
![roadmap of the project](assets/TimeTracker-Roadmap.jpg)

## Configuration (Environment Variables)

The backend service is configured via environment variables:

| Variable | Description | Example |
| :--- | :--- | :--- |
| `DATABASE_URL` | PostgreSQL connection string | `postgres://postgres:postgres@localhost:5432/timetracker` |
| `JWT_SECRET` | Required unpadded base64url secret containing at least 32 random bytes | Generate as shown below |
| `DASHBOARD_ORIGIN` | Allowed HTTP(S) dashboard origin | `http://localhost:5173` (default) |
| `GRPC_BIND_ADDR` | Socket address for gRPC Metrics Server | `0.0.0.0:50051` (or `127.0.0.1:50051`) |
| `HTTP_BIND_ADDR` | Socket address for HTTP Dashboard API | `0.0.0.0:8080` (or `127.0.0.1:8080`) |

### Example `.env` file:
```env
DATABASE_URL=postgres://postgres:postgres@localhost:5432/timetracker
GRPC_BIND_ADDR=0.0.0.0:50051
HTTP_BIND_ADDR=0.0.0.0:8080
```

The client reads `GRPC_SERVER_ADDR` for the upload server address (default:
`127.0.0.1:50051`).

The backend applies `crates/backend/schema.sql` at startup. On an existing database,
the compact daily-work signal migration adds a stored generated column and indexes;
PostgreSQL must rewrite the events table and may block writes while it does so.
Back up the database and allow a maintenance window before the first startup with
this schema. Existing events are preserved, and the migration can be rerun.

Generate and export the signing secret before starting a backend outside Compose:

```sh
export JWT_SECRET="$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=\n')"
```

Admin and device logins return 15-minute bearer tokens. Management and activity reads require
an admin token; uploads require a device token matching the batch and every event's device ID.
Use HTTPS in production. Override the development Compose signing key with `JWT_SECRET`.

## Windows desktop adapters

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
