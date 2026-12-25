# TimeTracker

TimeTracker is an ecosystem that collects desktop and browser activity and presents analytics in a web dashboard.
The project has three parts:

| Part | What it does | Where it runs |
| --- | --- | --- |
| **Server** | Rust backend, PostgreSQL, and a React dashboard. Approves devices, receives activity over gRPC, and shows users, timelines, daily work totals, and activity classifications. | One computer or a hosted server; open the dashboard in a browser. |
| **Client** | Rust/Tauri desktop app. Registers the device, collects focused applications, and keyboard/mouse activity, accepts browser events, and uploads activity to the server. | Each computer being tracked, in the signed-in user's desktop session. |
| **Browser extension** | Sends selected-tab changes, HTTP(S) hostnames, browser focus, and optionally tab titles to the paired local client. | Each browser profile being tracked, on the same computer as the client. |

Data flows from **extension → local client → server → dashboard**. Desktop sensors
also feed the client directly.

## Downloads

The [latest release](https://github.com/1984-Technologies/TimeTracker/releases/latest)
includes ready-to-use Linux and Windows clients and both browser extensions.
These links always point to the latest release:

| Component | Download |
| --- | --- |
| Linux x86-64 client | [client-linux-amd64](https://github.com/1984-Technologies/TimeTracker/releases/latest/download/client-linux-amd64) |
| Windows x64 client | [timetracker-client-windows-x64.zip](https://github.com/1984-Technologies/TimeTracker/releases/latest/download/timetracker-client-windows-x64.zip) |
| Chromium extension | [browser-extension-chromium.zip](https://github.com/1984-Technologies/TimeTracker/releases/latest/download/browser-extension-chromium.zip) |
| Firefox extension | [browser-extension-firefox.zip](https://github.com/1984-Technologies/TimeTracker/releases/latest/download/browser-extension-firefox.zip) |

## Run the server

Run from the repository root:

```sh
docker compose -f compose.server.yaml up --build
```

This starts PostgreSQL, the Rust backend, and the dashboard. Open
[http://localhost:5173](http://localhost:5173) and sign in with **admin** /
**change-me-local-only** for the local setup. The HTTP API is available on port
`8239` and gRPC uploads on port `50051`.

### Use prebuilt server images

Download `timetracker-server-image` and `timetracker-dashboard-image` from the
same successful [Server Docker images](https://github.com/1984-Technologies/TimeTracker/actions/workflows/server-images.yml)
run. Extract the artifact ZIPs and load the archives:

```sh
docker load --input timetracker-server.tar.gz
docker load --input timetracker-dashboard.tar.gz
```

From a checkout matching that workflow run's commit, start the stack:

```sh
docker compose -f compose.server.yaml up --no-build
```

### Stop the server

Press Ctrl+C to stop the foreground stack. To remove its containers:

```sh
docker compose -f compose.server.yaml down
```

Database data persists in a named volume.

The backend applies `crates/backend/schema.sql` at startup. On an existing database,
the compact daily-work signal migration adds a stored generated column and indexes;
PostgreSQL must rewrite the events table and may block writes while it does so.
Back up the database and allow a maintenance window before the first startup with
this schema. Existing events are preserved, and the migration can be rerun.

For hosted deployments with HTTPS and versioned GHCR images, see
[production deployment](docs/deployment.md). For uses beyond the local demo, set
`JWT_SECRET` and `INITIAL_ADMIN_PASSWORD` instead of the development defaults.

## Environment variables

Set variables before starting the server or client; restart the process after
changing them. Native executables read their process environment and do not load
`.env` files automatically. Compose reads `.env` for values referenced by its
configuration.

### Server

These variables configure the backend directly. The Compose column describes
`compose.server.yaml`; **required** means there is no default when running the
backend executable itself.

| Variable | Backend default | Local Compose value | Purpose |
| --- | --- | --- | --- |
| `DATABASE_URL` | Required | `postgres://postgres:postgres@db:5432/app_db` | PostgreSQL connection string. |
| `JWT_SECRET` | Required | Fixed development key | Unpadded base64url signing secret containing at least 32 random bytes. |
| `INITIAL_ADMIN_USERNAME` | Required | `admin` | Username for the first administrator. |
| `INITIAL_ADMIN_PASSWORD` | Required | `change-me-local-only` | Password for the first administrator. |
| `HTTP_BIND_ADDR` | Required | `0.0.0.0:8080` | HTTP API listener; Compose publishes it on host port `8239`. |
| `GRPC_BIND_ADDR` | Required | `0.0.0.0:50051` | gRPC upload listener. |
| `DASHBOARD_ORIGIN` | `http://localhost:5173` | `http://${SERVER_HOST:-localhost}:5173` | Exact allowed dashboard origin, including scheme and port. Remote dashboard sign-in requires HTTPS. |
| `RUST_LOG` | `info,timetracker_backend=debug` | Not passed through | Backend log filter, e.g. `info` or `timetracker_backend=debug`. |

Initial admin credentials are used only when no administrator accounts exist.
Changing these variables does not reset an existing password; use the dashboard's
**Admins** page.

For the local server stack, put overrides in a repository-root `.env`:

```dotenv
INITIAL_ADMIN_USERNAME=admin
INITIAL_ADMIN_PASSWORD=choose-a-strong-password
JWT_SECRET=<your-unpadded-base64url-secret>
```


Then use the normal `docker compose -f compose.server.yaml up --build` command.
This Compose file accepts `JWT_SECRET`, `INITIAL_ADMIN_USERNAME`,
`INITIAL_ADMIN_PASSWORD`, and `SERVER_HOST` from `.env` or the shell. Its database
URL, listener addresses, and dashboard origin are set in the Compose file;
changing other backend variables requires a Compose override or a direct backend
launch. For example, putting `HTTP_BIND_ADDR` in `.env` alone does not change the
published API port.

Production Compose additionally uses these deployment settings:

| Variable | Purpose |
| --- | --- |
| `POSTGRES_PASSWORD` | Required database password; also used in the backend connection string. |
| `PUBLIC_URL` | Public dashboard HTTPS origin; defaults to `https://shiroforbes.ru:22239` in the supplied production configuration. Sets `DASHBOARD_ORIGIN`. |
| `IMAGE_OWNER` | Required GHCR owner for the server and dashboard images. |
| `IMAGE_SHA` | Required commit SHA used in image tags (`sha-<commit>`). |
| `CADDY_NETWORK` | Required existing Docker network shared with Caddy. |

The deployment workflow stores persistent settings in `production.env` and the
image/network selection in `release.env`. See [production deployment](docs/deployment.md)
for their use. `SERVER_HOST` only controls the local stack's printed addresses
and dashboard origin; it does not configure HTTPS.

### Client

| Variable | Default | Purpose |
| --- | --- | --- |
| `TIMETRACKER_HTTP_URL` | `http://localhost:8239` | HTTP API base URL for device registration and authentication. |
| `TIMETRACKER_FRONTEND_URL` | `http://localhost:5173` | Dashboard URL used in the device approval link. Must match the dashboard you use to approve the device. |
| `GRPC_SERVER_ADDR` | `127.0.0.1:50051` | Upload endpoint; accepts `host:port` or an HTTP(S) URL. Use an `https://` URL for TLS. |
| `TIMETRACKER_STATE_DIR` | OS-dependent | Override the directory for device identity, browser pairing token, and cached model files. |
| `TIMETRACKER_BROWSER_ADDR` | `127.0.0.1:50052` | Browser-event listener; must be a loopback socket address. For the bundled extension, keep `127.0.0.1` and match the port in its settings. |
| `TIMETRACKER_BROWSER_ORIGINS` | All supported extension origins | Optional comma-separated list of exact allowed extension origins, such as `chrome-extension://<extension-id>`. Ordinary web origins remain disallowed. |
| `TIMETRACKER_EMBEDDINGS_URL` | Unset | Use an existing local embedding server instead of the managed runtime, e.g. `http://127.0.0.1:9931`. Must be an HTTP origin with a numeric loopback address, without an API path. The client adds `/v1/embeddings`; the extension's **Use local embeddings** setting still controls inference. |
| `TIMETRACKER_COLLECT_WINDOW_TITLES` | Enabled | KDE desktop adapter only: `0`, `false`, `no`, or `off` disables window-title collection. Does not control browser titles. |
| `TIMETRACKER_AUTO_APPROVE` | Disabled | `1` enables the local demo's automatic device approval. Requires `INITIAL_ADMIN_USERNAME` and `INITIAL_ADMIN_PASSWORD` for an unregistered device. |

Default identity/model storage is `$XDG_STATE_HOME/timetracker` on Linux, falling
back to `~/.local/state/timetracker`; on Windows it is `%LOCALAPPDATA%\TimeTracker`.
Without `TIMETRACKER_STATE_DIR`, the browser pairing token on Linux is stored
separately at `~/.timetracker_browser_token`. Credentials remain in the OS
credential store.

For a hosted server using the production HTTPS gateway, set all three server
addresses. Replace `tracker.example.com` with your actual hostname and port.

Linux:

```sh
TIMETRACKER_HTTP_URL=https://tracker.example.com/backend \
TIMETRACKER_FRONTEND_URL=https://tracker.example.com \
GRPC_SERVER_ADDR=https://tracker.example.com \
./client-linux-amd64
```

Windows PowerShell (from the extracted client directory):

```powershell
$env:TIMETRACKER_HTTP_URL = 'https://tracker.example.com/backend'
$env:TIMETRACKER_FRONTEND_URL = 'https://tracker.example.com'
$env:GRPC_SERVER_ADDR = 'https://tracker.example.com'
.\TimeTracker.exe
```

The central server address does not change the extension's local connection to
the desktop client. Linux desktop/session variables are inherited from your
signed-in session. If using the optional Linux client container, `SERVER_HOST`
selects its HTTP/gRPC host, and `LOCAL_UID` / `LOCAL_GID` select its user (both
default to `1000`).
