# TimeTracker 

Nothing special. Just another time tracker written in Rust.

## Building

Install Rust and the Protobuf compiler (`protoc`), and make sure both are available in `PATH`.
Then run `cargo check --workspace --all-targets` and `cargo test --workspace`.

The client reads the gRPC server address from `GRPC_SERVER_ADDR` (default: `localhost:50051`).

The browser listener, pairing flow and session protocol are described in
[Browser sessions](docs/browser-sessions.md).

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


## Local authentication demo

Start the database service and backend with
```sh
export JWT_SECRET="$(python3 -c 'import secrets; print(secrets.token_urlsafe(32))')"
sudo --preserve-env=JWT_SECRET docker compose up -d db
DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/app_db \
INITIAL_ADMIN_USERNAME=admin INITIAL_ADMIN_PASSWORD=change-me-local-only \
JWT_SECRET="$JWT_SECRET" DASHBOARD_ORIGIN=http://localhost:5173 \
HTTP_BIND_ADDR=127.0.0.1:8239 GRPC_BIND_ADDR=127.0.0.1:50051 \
cargo run -p timetracker-backend
```

`sudo` must preserve `JWT_SECRET` because Compose validates the backend configuration even
when starting only `db`. Restarting an existing PostgreSQL volume does not recreate a
manually dropped database. If needed, recreate the empty database once before starting
the backend:

```sh
sudo --preserve-env=JWT_SECRET docker compose exec -T db createdb -U postgres app_db
```

Run frontend with
```sh
npm --prefix frontend ci
npm --prefix frontend run dev:real
```
Dashboard can be accessed at `http://localhost:5173`

Run client:
```sh
cargo run -p timetracker-client --features desktop-ui
```
Admin and device logins return 15-minute bearer tokens. Management and activity reads require
an admin token; uploads require a device token matching the batch and every event's device ID.
Use HTTPS in production. Compose also requires `JWT_SECRET`; when using sudo, pass
`--preserve-env=JWT_SECRET` so Compose can read it.

## Browser collection on demo

After device approval, the client starts `ws://127.0.0.1:50052/browser-events`.
Use **Copy token** under **Connect your browser** in the client window, then paste
it into the extension's settings. See [extension installation](browser-extension/README.md).
**Replace token** disconnects paired browsers and revokes their saved credential.

`TIMETRACKER_BROWSER_ADDR` overrides the loopback address/port; match the port in
extension settings. Keep this port separate from `GRPC_SERVER_ADDR`.
`TIMETRACKER_BROWSER_ORIGINS` is an optional comma-separated list of exact installed
extension origins. By default only `chrome-extension://…` and `moz-extension://…`
origins are accepted, with a valid pairing token always required.

Browser tab, title and focus events are available in the dashboard activity list
and its event filters. Titles remain opt-in in the extension.

The local token is stored in `~/.timetracker_browser_token` (owner-only permissions
on Unix), or `LOCALAPPDATA/TimeTracker/browser-token` on Windows. Set
`TIMETRACKER_STATE_DIR` to put client state, including `browser-token`, in a custom
private directory. The listener stops all live and pending connections on shutdown.
If the desktop has no system tray, the client window stays usable and closing it
quits collection; **Quit TimeTracker** is always available in the window.

## Backend container

The included Dockerfile builds only the backend. Export `JWT_SECRET` as above and
run `docker compose up -d --build`. The database schema is initialized by the
backend; its database is created by PostgreSQL on the first volume initialization.
The default host ports are `8080` for HTTP and `50051` for gRPC. Override them using
`BACKEND_PORT` and `GRPC_PORT`; `POSTGRES_PORT` controls the database host port.
The dashboard is built/run separately and its origin must match `DASHBOARD_ORIGIN`.
