# TimeTracker 

Nothing special. Just another time tracker written in Rust.

## Building

Install Rust and the Protobuf compiler (`protoc`), and make sure both are available in `PATH`.
The client uses Protobuf 4.34.0-release and requires the matching compiler (protoc 34.0).
Then run `cargo check --workspace --all-targets` and `cargo test --workspace`.

The client reads the gRPC server address from `GRPC_SERVER_ADDR` (default: `localhost:50051`).

The [browser extension](browser-extension/README.md) contains TypeScript collection
and a local-client pairing UI, with development builds for Chromium and Firefox.
Run `npm ci && npm run check` inside `browser-extension` to build and validate both.
The local Rust browser listener and token actions are implemented separately in
[#57](https://github.com/1984-Technologies/TimeTracker/issues/57).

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
