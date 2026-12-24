# Linux client

Download `timetracker-client-linux-x64` from a successful **Linux client** run in
GitHub Actions. Extract the downloaded ZIP, then unpack its tarball:

```sh
tar -xzf timetracker-client-linux-x64.tar.gz
./timetracker-client
```

The tarball preserves executable permissions and includes this README. No local
Rust or Node.js build is needed. It targets x86-64 Linux, built on Ubuntu 22.04;
older glibc versions are not supported.

## Runtime requirements

Run the app in your graphical desktop session, with an available, unlocked
Secret Service keyring. KDE/Hyprland desktop sensors use the host's session
services and input permissions directly. A container is not needed for the client.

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

For a remote server:

```sh
TIMETRACKER_HTTP_URL=http://192.168.1.20:8239 \
GRPC_SERVER_ADDR=http://192.168.1.20:50051 \
TIMETRACKER_FRONTEND_URL=http://192.168.1.20:5173 \
./timetracker-client
```

Replace the IP with your server's hostname/IP. The dashboard is at
`http://<server-host>:5173`. These HTTP examples are for local/trusted networks.
