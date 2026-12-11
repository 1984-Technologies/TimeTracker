# TimeTracker 

Nothing special. Just another time tracker written in Rust.

## Building

Install Rust and the Protobuf compiler (`protoc`), and make sure both are available in `PATH`.
The client uses Protobuf 4.34.0-release and requires the matching compiler (protoc 34.0).
Then run `cargo check --workspace --all-targets` and `cargo test --workspace`.

The client reads the gRPC server address from `GRPC_SERVER_ADDR` (default: `localhost:50051`).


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

Generate and export the signing secret before starting the backend:

```sh
export JWT_SECRET="$(python3 -c 'import secrets; print(secrets.token_urlsafe(32))')"
```

Admin and device logins return 15-minute bearer tokens. Management and activity reads require
an admin token; uploads require a device token matching the batch and every event's device ID.
Use HTTPS in production. Compose also requires `JWT_SECRET`; when using sudo, pass
`--preserve-env=JWT_SECRET` so Compose can read it.


## Browser extension pairing

After device approval and login, the desktop client starts the browser listener at
`ws://127.0.0.1:50052/browser-events`. In the client window, use **Connect your browser**
→ **Show token** or **Copy token**, then paste it into the extension's settings.
The token is available before approval; collection starts after registration.
**Replace token** immediately revokes live and pending browser connections.

Set `TIMETRACKER_BROWSER_ADDR` to override the loopback address/port and use the same
port in extension settings. Keep it separate from the backend gRPC port.
`TIMETRACKER_BROWSER_ORIGINS` optionally restricts connections to a comma-separated
list of exact extension origins. By default only `chrome-extension://…` and
`moz-extension://…` origins are accepted, with a valid token always required.

The local token is stored in `~/.timetracker_browser_token` (owner-only permissions
on Unix), or `LOCALAPPDATA/TimeTracker/browser-token` on Windows. Set
`TIMETRACKER_STATE_DIR` to use a custom private state directory containing
`browser-token`. Tokens persist across restarts. When no system tray is available,
closing the client window quits collection; **Quit TimeTracker** is always available.
See [browser sessions](docs/browser-sessions.md) and
[extension installation](browser-extension/README.md).
