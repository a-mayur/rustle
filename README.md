# <img src="packaging/rustle.svg" width="44" valign="middle" alt=""> Rustle

Rustle is an open-source download manager written in Rust. The goal is fast, parallel,
resumable downloads with a native desktop app (Slint), a headless server for Docker and
Unraid with a web UI (Svelte), and a browser extension for Chrome and Firefox.

![Adding a download in the Rustle desktop app and watching 8 connections fetch it in parallel](docs/images/desktop-demo.gif)

## Status

**Iteration 4 (desktop app).** Rustle runs as a desktop app on Windows, macOS and Linux, as a
headless server with a web UI in Docker, and as a command-line tool. All three use the same
engine: parallel connections with dynamic splitting, retries, speed limits and crash-safe
resume.

| Iteration | Scope | Status |
|-----------|-------|--------|
| 0 | Workspace, CI, single-connection CLI download | done |
| 1 | Parallel segmented engine, resume, speed limits | done |
| 2 | Server API, login, Docker image, Unraid template | done |
| 3 | Svelte web UI | done |
| 4 | Slint desktop app | done |
| 5 | Chrome and Firefox extension | planned |
| 6 | Queues, categories, scheduling | planned |
| 7 | Hardening and 1.0 release | planned |

## Desktop app

| Windows | macOS |
|:---:|:---:|
| ![Rustle on Windows in light mode: download list, speed chart, file map and speed per connection](docs/images/desktop-windows.png) | ![Rustle with a macOS window frame in dark mode, showing the same download list and details](docs/images/desktop-macos.png) |

<sub>Recorded with a local test server. The Windows pictures show the Windows program running
under Wine. The macOS picture shows the same app running on Linux. The window frames are drawn.</sub>

Get the file for your system from [Releases](https://github.com/a-mayur/rustle/releases):

| System | File | Install |
|--------|------|---------|
| Windows 10 and 11, x64 | `rustle-desktop-<version>-windows-x64-setup.exe` | Run it. It needs no administrator. |
| macOS 11 or newer | `rustle-desktop-<version>-macos-arm64.dmg` (Apple Silicon) or `-macos-x64.dmg` (Intel) | Open it and drag Rustle to Applications. |
| Ubuntu 22.04, Debian 12, Raspberry Pi OS 12 (64-bit) or newer | `rustle-desktop-<version>-linux-x64.deb` or `-linux-arm64.deb` | `sudo apt install ./<file>` |

The app is not code-signed, so Windows and macOS warn on the first start:

- **Windows:** choose **More info > Run anyway**.
- **macOS:** clear the download flag, then open Rustle:

```bash
xattr -dr com.apple.quarantine /Applications/Rustle.app
```

How it works:

- The app downloads by itself. It needs no server and no sign-in.
- **Add URL** (`Ctrl+N`, or `Cmd+N` on macOS) checks the link first and shows its size and
  whether it supports parallel connections and resume.
- Closing the window keeps Rustle running in the tray, so downloads go on. **Quit** in the
  window or the tray menu ends it. Unfinished downloads continue at the next start.
- A notification tells you when a download finishes or fails.
- Some servers cannot resume a download. Rustle asks before it pauses one, because the part
  that is already downloaded is lost. **Pause all** leaves it running and says so.
- **Settings** holds the downloads folder, the speed limit, the number of connections, **Start
  Rustle when I sign in**, and **Watch the clipboard for download links**. Both are off until
  you turn them on. The clipboard is only read on your computer, and only web links to common
  file types open the Add dialog.
- Light and dark mode follow the system.
- GNOME shows tray icons only with the AppIndicator extension, which Ubuntu includes. Without
  it, start Rustle again to bring the window back.
- The app also serves the [API](#api) on `127.0.0.1:8760`, for the browser extension of
  iteration 5. Nothing can sign in to it yet. If another program uses that port, for example
  `rustle-server`, the app says so and downloads still work.

## Platforms

| OS | Architectures |
|----|---------------|
| Linux | x86_64, aarch64 (including Raspberry Pi 4 and 5 on 64-bit OS) |
| Windows | x86_64 |
| macOS | Apple Silicon, Intel |

On Linux, the command-line tool and the server are static and run on any distribution. The
desktop app uses the system's libraries.

## Command line

```bash
rustle get https://example.com/file.iso
```

```bash
rustle get https://example.com/download?id=42 -o file.iso -c 16 --limit 5M
```

```bash
rustle list
```

| Option | Meaning |
|--------|---------|
| `-o <file>` | Save as this file. Default: the last part of the URL path. |
| `-c <n>` | Parallel connections, 1 to 32. Default 8. |
| `--limit <rate>` | Speed limit in bytes per second, e.g. `500K`, `5M`, `1.5M` (1K = 1000). |

Exit codes: 0 success, 1 download error, 2 bad arguments.

### How a download works

1. Rustle requests byte 0 to learn the size, whether the server accepts range requests,
   and the `ETag` / `Last-Modified` validators.
2. The file is split into equal ranges, one per connection, written at their offsets
   into a pre-allocated `<file>.part`.
3. When a connection finishes its range, it takes over half of the largest range still
   running. Ranges below 512 KB are not split.
4. A dropped connection or a 5xx/408/429 response is retried up to 5 times with
   exponential backoff (0.5 s, 1 s, 2 s, ...), continuing from the last written byte. A
   connection that still fails leaves its range to the others, because some servers allow
   only a few at a time. The download fails only when no connection is left.
5. Every second, written data is flushed to disk and the range positions are saved to
   SQLite. Positions are saved only after the data they describe is on disk. A power cut can
   cost the last seconds of progress.
6. When every byte has arrived, `<file>.part` is renamed to `<file>`.

Servers without range support are downloaded over 1 connection.
At most 32 connections go to one host across all running downloads. A download that has to
wait for a free one shows "Waiting for a connection".

When a server is busy or cannot be reached, Rustle keeps the download running, shows
"Waiting for the server" and tries again every 30 seconds. `rustle get` ends with an error
instead; run it again to resume.

### Resume

Run the same `rustle get` again after a crash, `kill -9`, network loss or reboot. Rustle
resumes only when the server reports the same size and the same `ETag` or
`Last-Modified`. If the remote file changed, Rustle discards the partial data and says so.
A download from a server without range support or without validators starts over.

Rustle never overwrites an existing file, and never touches a `.part` file it did not
create.

State is stored in SQLite at `$RUSTLE_DB`, or by default:

| OS | Path |
|----|------|
| Linux | `$XDG_DATA_HOME/rustle/state.db` or `~/.local/share/rustle/state.db` |
| macOS | `~/Library/Application Support/rustle/state.db` |
| Windows | `%LOCALAPPDATA%\rustle\state.db` |

The desktop app keeps its own list in `desktop.db` in the same folder.

## Server (Docker and Unraid)

The image holds one static binary and a CA bundle: about 13 MB, on `scratch`, for
`linux/amd64` and `linux/arm64` (Raspberry Pi 4 and 5 on 64-bit OS).

Create the two folders first, owned by the user Rustle runs as. If Docker creates them, they
belong to root and Rustle stops with a "not writable" message.

```bash
sudo mkdir -p /mnt/user/appdata/rustle /mnt/user/downloads
```

```bash
sudo chown 99:100 /mnt/user/appdata/rustle /mnt/user/downloads
```

```bash
docker run -d --name rustle -p 8760:8760 -e RUSTLE_PASSWORD='choose a password' -v /mnt/user/appdata/rustle:/config -v /mnt/user/downloads:/downloads ghcr.io/a-mayur/rustle:latest
```

On Unraid, use the template in `docker/unraid/rustle.xml` instead. Unraid creates missing
folders with the right owner.

| Variable | Default | Meaning |
|----------|---------|---------|
| `RUSTLE_PASSWORD` | none | Password for the first start, at least 8 characters. Required while no password is stored, ignored afterwards. |
| `PUID` / `PGID` | `99` / `100` | User and group that own files. The container starts as root and switches to these ids before doing anything else. |
| `UMASK` | `022` | File creation mask, octal. |
| `RUSTLE_PORT` | `8760` | HTTP port. |
| `RUSTLE_BIND` | `0.0.0.0` | Listen address. |
| `RUSTLE_CONFIG` | `/config` | State: `rustle.db` (downloads, resume data, password hash, sessions, API tokens). |
| `RUSTLE_DOWNLOADS` | `/downloads` | Where files are saved. |

At start the server checks that both directories are writable by `PUID`/`PGID` and
exits with a clear message if not. Running downloads continue after a restart
(`docker restart`, reboot, crash). `docker stop` takes effect immediately; at most one
second of progress is downloaded again.

### Web UI

![Rustle web UI in dark mode: download list, live speed chart, file map and speed per connection](docs/images/web-dark.png)

| Downloads on a phone | Live details | Add a download |
|:---:|:---:|:---:|
| <img src="docs/images/web-phone-list.png" width="260" alt="Download list on a phone"> | <img src="docs/images/web-phone-details.png" width="260" alt="File map and connections on a phone"> | <img src="docs/images/web-phone-add.png" width="260" alt="Add download dialog on a phone, showing the file size"> |

Open `http://SERVER:8760/` and sign in. On Unraid, use the container's **WebUI** button.

- **Add URL** checks the link first and shows its size and whether it supports parallel
  connections and resume.
- Click a download to see its file map, the speed of each connection, and the pause,
  resume and delete buttons. The file map is shown while the download runs.
- Some servers cannot resume a download. Rustle asks before it pauses one, because the part
  that is already downloaded is lost. **Pause all** leaves it running and says so.
- **Settings** holds the speed limit, the default folder, the default number of
  connections, and the password. The speed limit applies to running downloads at once.
- Folders are always inside the downloads directory. Rustle creates them when needed.
- Light and dark mode follow the browser. The UI loads nothing from the internet.
- **Copy URL** appears only over HTTPS or on `localhost`, because browsers block the
  clipboard on plain HTTP.

Forgot the password, or prefer the command line? This sets a new one (signs out every session):

```bash
echo 'new password here' | docker exec -i rustle /rustle-server passwd
```

### Security

- Rustle serves plain HTTP. To reach it from outside your LAN, put it behind a reverse
  proxy with HTTPS (Nginx Proxy Manager, SWAG, Caddy, Traefik). When the proxy sends
  `X-Forwarded-Proto: https`, the session cookie is marked `Secure`.
- The password is stored as an argon2id hash. Session and API tokens are random 256-bit
  values; only their SHA-256 hashes are stored.
- After 10 failed sign-ins within 5 minutes, sign-in is refused for everyone until the
  window passes. Someone on your network can use this to lock you out for 5 minutes.
- API tokens can manage downloads only. They cannot create tokens, change the password or
  read or change settings.
- `RUSTLE_PASSWORD` is visible in `docker inspect`. Change the password after the first
  start, so the value in the template is no longer valid.

### API

All routes are under `/api`. Bodies are JSON. Errors return `{"error": "..."}`.
Every route except `health` and `login` needs the session cookie from `login` or an
`Authorization: Bearer <token>` header. Routes marked *session* do not accept API tokens.

| Method and path | Body | Result |
|-----------------|------|--------|
| `GET /api/health` | | `ok` (no sign-in needed) |
| `POST /api/login` | `{"password"}` | 204 and the `rustle_session` cookie, valid 30 days |
| `POST /api/logout` | | 204 (*session*) |
| `POST /api/password` | `{"current", "new"}` | 204, signs out all other sessions, new cookie (*session*) |
| `GET /api/settings` | | `{"connections", "folder", "speed_limit", "downloads_dir"}` (*session*) |
| `PUT /api/settings` | `{"connections", "folder", "speed_limit"}` | the new settings; `speed_limit` is bytes per second or `null` (*session*) |
| `GET /api/tokens` | | API tokens without their values (*session*) |
| `POST /api/tokens` | `{"name"}` | 201 `{"id", "name", "created_at", "token"}`; the token is shown only here (*session*) |
| `DELETE /api/tokens/{id}` | | 204 (*session*) |
| `POST /api/probe` | `{"url"}` | `{"total", "ranges", "resumable", "etag", "last_modified"}` |
| `GET /api/downloads` | | list of downloads |
| `POST /api/downloads` | `{"url", "file_name"?, "folder"?, "connections"?}` | 201 and the download; starts at once. `folder` and `connections` default to the settings |
| `GET /api/downloads/{id}` | | one download |
| `POST /api/downloads/{id}/pause?discard=true` | | the download, `paused`, or `done` when it finished meanwhile; progress is saved first. 409 when it cannot be resumed; `discard=true` pauses it anyway and deletes its data |
| `POST /api/downloads/{id}/resume` | | the download, `running` (from `paused` or `failed`) |
| `DELETE /api/downloads/{id}?delete_file=true` | | 204; unfinished data is always deleted, a finished file only with `delete_file=true` |
| `GET /api/events` | | WebSocket; sends `{"downloads": [...]}` when something changed, at most once a second, and a ping otherwise. Closes when the caller is signed out |

A download looks like this:

```json
{"id": 1, "url": "https://example.com/f.iso", "file_name": "f.iso", "folder": "iso/linux",
 "status": "running", "error": null, "connections": 8, "total": 209715200, "downloaded": 96468992,
 "speed": 41910367, "active_connections": 8,
 "segments": [{"start": 0, "end": 26214400, "pos": 12058624}],
 "created_at": 1797871003}
```

`status` is `running`, `paused`, `failed` (see `error`) or `done`. A `running` download with
an `error` waits for the server. Sizes are bytes, `speed` is
bytes per second averaged over the last few seconds. `folder` is relative to the downloads
directory. `segments` lists the byte ranges `[start, end)` of a running download, with bytes
before `pos` done; it is empty otherwise (one range is shown above to keep it short).

Example session with `curl`:

```bash
curl -c jar -H 'content-type: application/json' -d '{"password":"choose a password"}' http://SERVER:8760/api/login
```

```bash
curl -b jar -H 'content-type: application/json' -d '{"url":"https://example.com/f.iso"}' http://SERVER:8760/api/downloads
```

```bash
curl -b jar http://SERVER:8760/api/downloads
```

### Building the image

Every release also pushes the image to `ghcr.io/a-mayur/rustle` (see [Releases](#releases)).

To build the amd64 image locally, build the web UI first:

```bash
npm --prefix web ci && npm --prefix web run build
```

```bash
cargo build --release --target x86_64-unknown-linux-musl -p rustle-server
```

```bash
mkdir -p dist/amd64 && cp target/x86_64-unknown-linux-musl/release/rustle-server dist/amd64/
```

```bash
docker build --platform linux/amd64 -f docker/Dockerfile -t rustle-server:local .
```

## Benchmarks

Linux x86_64 container, 4 CPUs, release build, 8 connections for aria2c and Rustle.
Times are wall clock; each case ran 2-3 times.

| Case | curl (1 conn) | aria2c `-x8 -s8 -k1M` | Rustle `-c 8` |
|------|---------------|-----------------------|---------------|
| Local server, 200 MB, 10 MB/s per connection | 21.7 s | 2.81 s | 2.77 s |
| Local server, 2 GB, no cap (CPU/disk bound) | 1.97-2.10 s | 2.79-2.97 s | 1.63-1.77 s |
| cdn.kernel.org, 148 MB, through an HTTPS proxy | 5.5-5.8 s | 1.15-1.61 s (avg 1.41) | 1.09-1.61 s (avg 1.43) |

Run the local server yourself:

```bash
cargo run --release -p rustle-core --example testserver -- 209715200 18081 10000000
```

## Build from source

Requires Rust 1.89 or newer, and Node 22.12 or newer for the web UI, which `rustle-server`
embeds. Build the web UI once before any `cargo` command that covers the whole workspace:

```bash
npm --prefix web ci && npm --prefix web run build
```

```bash
cargo build --release
```

The binaries are `target/release/rustle` and `target/release/rustle-server`.

The desktop app needs Rust 1.95 or newer and does not need Node. On Debian and Ubuntu, install
`pkg-config` and `libfontconfig1-dev` first:

```bash
cargo build --release -p rustle-desktop
```

`packaging/` holds the scripts that turn it into an installer for each system.

Static Linux binary:

```bash
rustup target add x86_64-unknown-linux-musl
```

```bash
cargo build --release --target x86_64-unknown-linux-musl
```

The musl target needs `musl-tools` (Debian/Ubuntu) or the equivalent package.

To work on the web UI with live reload, run `rustle-server` on port 8760 and then:

```bash
npm --prefix web run dev
```

## Releases

The pipeline in `.github/workflows/ci.yml` runs only when you push a version tag. The tag
sets the version, so there is no file to edit first:

```bash
git tag v0.0.4
```

```bash
git push origin v0.0.4
```

It checks, tests and builds every platform, then installs and starts the desktop app on Windows,
macOS (Apple Silicon) and Linux. Only when all of that passes does it create the GitHub release
`v0.0.4` with these files:

| File | Contents |
|------|----------|
| `rustle-desktop-0.0.4-windows-x64-setup.exe` | desktop app, installer |
| `rustle-desktop-0.0.4-macos-arm64.dmg`, `rustle-desktop-0.0.4-macos-x64.dmg` | desktop app, for Apple Silicon and Intel |
| `rustle-desktop-0.0.4-linux-x64.deb`, `rustle-desktop-0.0.4-linux-arm64.deb` | desktop app, Debian package |
| `rustle-0.0.4-windows-x64.exe` | command-line client |
| `rustle-server-0.0.4-windows-x64.exe` | server with web UI |
| `rustle-0.0.4-macos-arm64.dmg`, `rustle-0.0.4-macos-x64.dmg` | command-line client and server |
| `rustle-0.0.4-linux-x64.tar.gz`, `rustle-0.0.4-linux-arm64.tar.gz` | command-line client and server, static |

The run also keeps a `screenshot-windows-x64` and a `screenshot-macos-arm64` file with the
desktop app on a real Windows and a real Mac. They are not part of the release.

It also starts the Docker image once to check it, and then pushes it to
`ghcr.io/a-mayur/rustle` as `:0.0.4` and `:latest`. No
secrets are needed. GitHub makes a new package private, so nobody else can pull it at first.
Make it public once, after the first release: open the package from the repository page, then
**Package settings > Danger Zone > Change visibility > Public**.

The programs are not code-signed. For the command-line programs on macOS, copy them out of the
`.dmg` and clear the download flag:

```bash
xattr -d com.apple.quarantine rustle rustle-server
```

## Test

```bash
npm --prefix web test
```

```bash
cargo test
```

```bash
cargo test -p rustle-desktop
```

## Project layout

```
crates/
  rustle-core/   download engine (library)
    src/engine.rs   probing, range splitting, connections, retries, resume
    src/store.rs    SQLite state
    src/limit.rs    speed limiter
    src/manager.rs  many downloads at once: add, pause, resume, remove, restart
    examples/testserver.rs   local HTTP server for benchmarks and resume tests
  rustle-api/    REST API, WebSocket stream, sign-in (axum)
  rustle-server/ `rustle-server` binary for Docker: config, PUID/PGID, health check, embedded web UI
  rustle-cli/    `rustle` command-line client
  rustle-desktop/ `rustle-desktop` app (Slint)
    ui/             window, dialogs, tray menu, icons
    src/main.rs     start-up, and what each button does
    src/view.rs     speeds, chart, filters
    src/system.rs   clipboard, notifications, start at sign-in
web/             web UI (Svelte and Vite)
packaging/       desktop installers, icons, and the start-up check that the pipeline runs
docker/
  Dockerfile         server image from prebuilt static binaries
  smoke.sh           start-up check of the image that the pipeline runs before the push
  unraid/rustle.xml  Unraid template
```

## License

GPL-3.0-only. See [LICENSE](LICENSE).
