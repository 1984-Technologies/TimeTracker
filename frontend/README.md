# TimeTracker frontend

React + TypeScript dashboard for the authenticated HTTP API. `npm run dev` / `npm run dev:real` use the real backend; `npm run dev:mock` uses disposable mock data. Both default to the API at `http://localhost:8239`.

For normal use, the dashboard is included in the server's Docker image. See the
[root README](../README.md) for downloads and startup instructions. The commands
below are for local development and require Node.js 22+ and npm; run them from
`frontend/`.

## Run with the mock API

```bash
npm ci
npm run dev:mock
```

This starts the mock API at `http://localhost:8239` and Vite at `http://localhost:5173` (use this origin to match the default backend CORS setting). The mock login is `admin` / `change-me-local-only`.

## Run with the Rust backend

Start only PostgreSQL and the backend from the repository root, leaving port
`5173` free for Vite:

```bash
docker compose -f compose.server.yaml up --build db backend
```

In another terminal, from `frontend/`:

```bash
npm ci
npm run dev
```

Open `http://localhost:5173`. The real API is exposed at `http://localhost:8239`;
the initial local login is `admin` / `change-me-local-only`, unless overridden.
If the full Compose stack is already running, stop it before using this setup
so its dashboard does not occupy Vite's port.

Both modes read the API origin from their corresponding environment file (`.env.mock` or
`.env.real`). Runtime code accesses it only through `src/config.ts`.

## Build

```bash
npm run build
```

Run analytics, authentication, and enrollment tests with:

```bash
npm test
npm run test:auth
```

The TypeScript definitions in `src/types.ts` mirror the structures in
`crates/backend/src/dashboard.rs`. Enum values use Serde's default externally tagged JSON shape.
The dashboard includes application activity, an activity timeline, daily work
totals, sensor status, and Embeddings / Rule-based classification. Tab and
application interval corrections update analytics; see
[browser sessions](../docs/browser-sessions.md) for classification details.

## Registration and sessions

Sign in with an administrator account. The `/devices` page accepts a pasted link or scans a QR code using `jsQR` when HTTPS/localhost and camera access are available. If scanning is unsupported or denied, use the paste field. Links must match this dashboard's origin and `/devices/register` path and contain exactly the device UUID and lowercase SHA-256 hash in the fragment. Loading/scanning a valid link preserves it in the URL through login, logout, expiry, and reload; approval always requires an explicit user choice and button click.

The `/admins` page creates administrators and changes passwords. Dashboard sign-in uses an HttpOnly cookie. Reload restores the remaining session time, up to 15 minutes after sign-in. Logout, expiry, and rejected sessions abort outstanding requests and clear private query caches. Use the same site for the frontend and API. For local development, use `localhost` for both URLs or `127.0.0.1` for both, and set `DASHBOARD_ORIGIN` to the exact browser origin. Dashboard sessions require HTTPS outside loopback. Private activity requests use the same session cancellation as the rest of the API.

Set `VITE_API_BASE_URL` for a different backend and set its `DASHBOARD_ORIGIN` to the browser origin. The development mock also supports admin/user creation, password changes, device approval/conflicts, registration checks, signed expiring test JWTs, and paginated activity. `MOCK_TOKEN_TTL_SECONDS` can shorten token expiry for local checks.
