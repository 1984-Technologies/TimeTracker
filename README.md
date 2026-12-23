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

The client reads `GRPC_SERVER_ADDR` for the upload server address (default:
`127.0.0.1:50051`).

The backend applies `crates/backend/schema.sql` at startup. On an existing database,
the compact daily-work signal migration adds a stored generated column and indexes;
PostgreSQL must rewrite the events table and may block writes while it does so.
Back up the database and allow a maintenance window before the first startup with
this schema. Existing events are preserved, and the migration can be rerun.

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
