# Server images from GitHub Actions

The **Server Docker images** workflow builds the Rust server and the dashboard as
Linux amd64 Docker images. It runs on pushes to `main` and the Compose feature
branch, pull requests, version tags, and manual dispatches.

Download these artifacts from the same successful workflow run:

- `timetracker-server-image`
- `timetracker-dashboard-image`

Extract both downloaded ZIP files, then load their image archives:

```sh
docker load --input timetracker-server.tar.gz
docker load --input timetracker-dashboard.tar.gz
```

From a checkout of the matching commit, start the stack without rebuilding:

```sh
docker compose -f compose.server.yaml up --no-build
```

The archives provide `timetracker-server:local` and `timetracker-dashboard:local`,
which match the image names in Compose. PostgreSQL uses the standard
`postgres:16-alpine` image. Docker downloads that image if it is not already cached.

The server prints its addresses. Dashboard: `http://localhost:5173`. Default login:
`admin` / `change-me-local-only`, unless overridden in the server configuration.
Linux and Windows clients can run natively alongside this stack.

`docker compose -f compose.server.yaml up --build` remains available for local
image builds. Image archives are retained for 14 days in Actions; no container
registry credentials are needed to download these artifacts.

Pushes to `main` additionally publish both images to GHCR with commit SHA tags.
For server updates through the **Deploy server** button and the public GHCR
package setup, see [production deployment](deployment.md).
