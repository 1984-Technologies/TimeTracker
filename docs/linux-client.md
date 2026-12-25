# Linux client

Download `timetracker-client-linux-x64` from a successful **main** run in
[Linux client](https://github.com/1984-Technologies/TimeTracker/actions/workflows/linux-client.yml).
Sign in to GitHub and find it under **Artifacts** (retained for 30 days). Extract
the downloaded ZIP, then unpack its tarball:

```sh
tar -xzf timetracker-client-linux-x64.tar.gz
./timetracker-client
```

The tarball preserves executable permissions and includes this README. No local
Rust or Node.js build is needed. It targets x86-64 Linux, built on Ubuntu 22.04;
older glibc versions are not supported.

## Runtime requirements

Run the app in your graphical desktop session, with an available, unlocked
Secret Service keyring. Desktop sensors currently support KDE Plasma on Wayland
and Hyprland, using the host's session services and input permissions directly.
Other Linux desktop sessions do not start desktop sensors. A container is not
needed for the client.

On Debian/Ubuntu, install the runtime libraries if they are missing:

```sh
sudo apt-get install libwebkit2gtk-4.1-0 libxdo3 libinput10 libudev1 libdbus-1-3 xdg-utils
```

Keyboard/mouse collectors still require permission to read `/dev/input/event*`.
The executable does not grant itself extra device permissions. Other distributions
need the equivalent WebKitGTK 4.1, GTK 3, libinput, libudev, and D-Bus libraries.

## Connect to a server

For a server on the same computer, start it from the repository directory:

```sh
docker compose -f compose.server.yaml up --build
```

Then run `./timetracker-client`. It uses the local server by default. In the client
window, open the registration link, sign in to the dashboard, create/select a user
under **Devices**, and approve the device. Default login: `admin` /
`change-me-local-only`, unless changed on the server. Collection starts after approval.

For a hosted server using the production HTTPS gateway:

```sh
TIMETRACKER_HTTP_URL=https://tracker.example.com/backend \
GRPC_SERVER_ADDR=https://tracker.example.com \
TIMETRACKER_FRONTEND_URL=https://tracker.example.com \
./timetracker-client
```

Replace `tracker.example.com` with your actual server hostname and port, if any.
Dashboard sessions require HTTPS outside localhost/loopback; setting a LAN IP
alone does not enable remote dashboard sign-in. See the
[production deployment guide](https://github.com/1984-Technologies/TimeTracker/blob/main/docs/deployment.md)
for the HTTPS gateway setup.

## Keep collecting and connect your browser

Keep the client running to collect activity. When a system tray is available,
closing the window hides it; use **Open TimeTracker** in the tray to reopen it and
**Quit TimeTracker** to stop collection. Without a tray, closing the window exits.

To add browser activity, install the extension and pair it using **Copy token**
under **Connect your browser** in the client window. The extension talks to this
client on `127.0.0.1:50052`, even when the central server is remote. See the
[extension instructions](https://github.com/1984-Technologies/TimeTracker/blob/main/browser-extension/README.md)
for downloads, loading, pairing, and optional local embeddings.
