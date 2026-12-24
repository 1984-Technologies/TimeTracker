# Deploy to shiroforbes.ru

Every push to `main` builds native Windows/Linux x64 clients, Chromium/Firefox
extension ZIPs, and server/dashboard images. Client and extension downloads are
Actions artifacts. Main's images are also published as
`ghcr.io/1984-technologies/timetracker-{server,dashboard}:sha-COMMIT`.

Deployment is manual: **Actions → Deploy server → Run workflow**, using branch
`main`. Leave `commit` empty for the latest successful main image build, or enter
a full main commit SHA with a successful image build. CI must also have passed
for that commit. The deploy workflow must first be merged into `main` for the
button to appear.

The workflow uses its own main revision's Compose file and deployment helper with
the selected image version, so older image versions also use current deployment
fixes.

## SSH key setup

These commands assume your key is `~/.ssh/id_ed25519` on your own computer.
Substitute the actual filename if you chose a different one. Run locally:

```sh
ssh-copy-id -i ~/.ssh/id_ed25519.pub root@178.250.243.28
ssh -i ~/.ssh/id_ed25519 -o IdentitiesOnly=yes root@178.250.243.28 'echo "SSH key works"'
```

If the key was generated on the server instead, run these commands there to
authorize it, then use that private key for the GitHub secret below:

```sh
mkdir -p ~/.ssh
chmod 700 ~/.ssh
cat ~/.ssh/id_ed25519.pub >> ~/.ssh/authorized_keys
chmod 600 ~/.ssh/authorized_keys
```

Create a GitHub environment named `production` under **Repository Settings →
Environments**. Add these environment secrets:

| Secret | Value |
| --- | --- |
| `DEPLOY_SSH_KEY` | Entire private key file, including its BEGIN/END lines. This is the file without `.pub`. |
| `DEPLOY_SSH_PASSPHRASE` | Key passphrase, if one was set; otherwise omit this secret. |
| `DEPLOY_KNOWN_HOSTS` | Verified SSH host-key entry, as described below. |

Use your existing trusted SSH session to run this **on the server**:

```sh
printf '178.250.243.28 '
cat /etc/ssh/ssh_host_ed25519_key.pub
```

Copy the resulting single line into `DEPLOY_KNOWN_HOSTS`. It should start with
`178.250.243.28 ssh-ed25519`. This is the server's public identity, separate from
your deployment key. Private keys and passphrases belong in GitHub Secrets.

## Existing Caddy and Docker network

Caddy already owns public HTTPS port `22239`. The production Compose file does
not publish host ports. Its dashboard is reachable on Caddy's existing Docker
network as `timetracker-server:8080`; PostgreSQL and the backend stay on the
application's own network. No fixed subnets are added.

Find Caddy's container and network on the server:

```sh
docker ps --format 'table {{.Names}}\t{{.Image}}\t{{.Ports}}'
docker inspect CADDY_CONTAINER_NAME --format '{{json .NetworkSettings.Networks}}'
```

The verified network is `shiroforbes-3_default`; the workflow uses it by default.
If it changes, set the GitHub `production` environment **variable** `CADDY_NETWORK`
to the new shared network's name.

The other environment variables have defaults matching this server:

| Variable | Default |
| --- | --- |
| `DEPLOY_HOST` | `178.250.243.28` |
| `DEPLOY_USER` | `root` |
| `DEPLOY_PORT` | `22` |
| `DEPLOY_DIRECTORY` | `TimeTracker`, relative to the SSH user's home (`/root/TimeTracker`) |
| `CADDY_NETWORK` | `shiroforbes-3_default` |

Keep the existing `shiroforbes.ru` site and its routes. Change only the TimeTracker
block in your existing Caddyfile to:

```caddyfile
https://shiroforbes.ru:22239 {
    reverse_proxy h2c://timetracker-server:8080
}
```

The `h2c://` upstream carries gRPC over HTTP/2 between Caddy and the dashboard
gateway. Public clients use HTTPS. The gateway routes `/backend/` to the HTTP API,
`/timetracker.metrics.ClientMetricsUploader/` to gRPC, and serves the dashboard
for other requests. Validate and reload your existing Caddy configuration using
its normal deployment procedure; this workflow does not modify or restart Caddy.
For your existing Caddy container, validate and reload after editing:

```sh
docker exec shiroforbes-3-caddy-1 caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile
docker exec shiroforbes-3-caddy-1 caddy reload --config /etc/caddy/Caddyfile --adapter caddyfile
```

After loading the images, the first deployment removes the obsolete standalone
container named `timetracker-server` to free its network alias. Caddy and the
other `shiroforbes-3-*` containers are left running. The production stack uses a separate database
volume named `timetracker-production_postgres_data`; it does not migrate data
from the previous installation.

## Public images and first deployment

Merge these workflows into `main` and wait for CI and the image build to pass.
GHCR creates new packages as private initially, even for public repositories.
An organization/package administrator must open each new package under
**1984-Technologies → Packages → Package settings → Change visibility → Public**:

- `timetracker-server`
- `timetracker-dashboard`

This is a one-time step per package. Subsequent versions retain that visibility,
and the GitHub worker pulls public images without registry credentials. GitHub's built-in
workflow token handles publishing. See [GitHub's package visibility documentation](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility).

Once SSH, the shared network, and Caddy are configured, click **Run workflow**.
The worker downloads the selected server/dashboard images and PostgreSQL, then
uploads a compressed Docker image archive to the VPS over SCP and loads it from
the completed file. Upload and import have separate time limits. It copies
`compose.production.yaml` into `~/TimeTracker`, loads the images, starts the stack
with image pulling disabled, waits for container health, and checks the public API
through Caddy. The VPS needs no registry access or external DNS lookups for image
downloads. Its DNS configuration and the other applications' networks are retained.
Docker Compose must support `up --wait` (Compose v2.18+).

On the first deployment, it creates `~/TimeTracker/production.env` with mode 600
and random database/admin passwords and a JWT secret. These values persist across
deployments. To retrieve your initial administrator password, run on the server:

```sh
grep '^INITIAL_ADMIN_PASSWORD=' ~/TimeTracker/production.env
```

Dashboard: **https://shiroforbes.ru:22239**, username **admin**.

For subsequent manual Compose commands on the server:

```sh
cd ~/TimeTracker
docker compose --env-file production.env --env-file release.env -f compose.production.yaml ps
```

`release.env` records the attempted deployment's image version and network;
`previous-release.env` retains the previous selection. Database data is preserved
when replacing containers. Choosing an older image does not undo database schema
changes.

## Connect native clients

Linux:

```sh
TIMETRACKER_HTTP_URL=https://shiroforbes.ru:22239/backend \
TIMETRACKER_FRONTEND_URL=https://shiroforbes.ru:22239 \
GRPC_SERVER_ADDR=https://shiroforbes.ru:22239 \
./timetracker-client
```

Windows PowerShell:

```powershell
$env:TIMETRACKER_HTTP_URL = 'https://shiroforbes.ru:22239/backend'
$env:TIMETRACKER_FRONTEND_URL = 'https://shiroforbes.ru:22239'
$env:GRPC_SERVER_ADDR = 'https://shiroforbes.ru:22239'
.\TimeTracker.exe
```

Use clients built with this version or later, which support TLS for gRPC uploads.
Approve each device in the dashboard and pair its browser extension as described
in the client window.
