# Rustle

Rustle is an open-source download manager written in Rust. The goal is fast, parallel,
resumable downloads with a native desktop app (Slint), a headless server for Docker and
Unraid with a web UI (Svelte), and a browser extension for Chrome and Firefox.

## Status

**Iteration 3 (web UI).** Rustle runs as a headless server in Docker with a web UI for
desktop and phone browsers, a REST API and password sign-in. It downloads over parallel
connections with dynamic splitting, retries, speed limits and crash-safe resume.

| Iteration | Scope | Status |
|-----------|-------|--------|
| 0 | Workspace, CI, single-connection CLI download | done |
| 1 | Parallel segmented engine, resume, speed limits | done |
| 2 | Server API, login, Docker image, Unraid template | done |
| 3 | Svelte web UI | done |
| 4 | Slint desktop app | planned |
| 5 | Chrome and Firefox extension | planned |
| 6 | Queues, categories, scheduling | planned |
| 7 | Hardening and 1.0 release | planned |

## Platforms

| OS | Architectures |
|----|---------------|
| Linux (static musl) | x86_64, aarch64 (including Raspberry Pi 4 and 5 on 64-bit OS) |
| Windows | x86_64 |
| macOS | Apple Silicon, Intel |

## Usage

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
   exponential backoff (0.5 s, 1 s, 2 s, ...), continuing from the last written byte.
5. Every second, written data is flushed to disk and the range positions are saved to
   SQLite. Positions are saved only after the data they describe is on disk.
6. When every byte has arrived, `<file>.part` is renamed to `<file>`.

Servers without range support are downloaded over 1 connection.
At most 16 connections go to one host across all running downloads.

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

## Server (Docker and Unraid)

The image holds one static binary and a CA bundle: about 13 MB, on `scratch`, for
`linux/amd64` and `linux/arm64` (Raspberry Pi 4 and 5 on 64-bit OS).

```bash
docker run -d --name rustle -p 8760:8760 -e RUSTLE_PASSWORD='choose a password' -v /mnt/user/appdata/rustle:/config -v /mnt/user/downloads:/downloads ghcr.io/a-mayur/rustle:latest
```

On Unraid, use the template in `docker/unraid/rustle.xml`.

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

Open `http://SERVER:8760/` and sign in. On Unraid, use the container's **WebUI** button.

- **Add URL** checks the link first and shows its size and whether it supports parallel
  connections and resume.
- Click a download to see its file map, the speed of each connection, and the pause,
  resume and delete buttons. The file map is shown while the download runs.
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
| `POST /api/probe` | `{"url"}` | `{"total", "ranges", "etag", "last_modified"}` |
| `GET /api/downloads` | | list of downloads |
| `POST /api/downloads` | `{"url", "file_name"?, "folder"?, "connections"?}` | 201 and the download; starts at once. `folder` and `connections` default to the settings |
| `GET /api/downloads/{id}` | | one download |
| `POST /api/downloads/{id}/pause` | | the download, `paused`; progress is saved first |
| `POST /api/downloads/{id}/resume` | | the download, `running` (from `paused` or `failed`) |
| `DELETE /api/downloads/{id}?delete_file=true` | | 204; unfinished data is always deleted, a finished file only with `delete_file=true` |
| `GET /api/events` | | WebSocket; sends `{"downloads": [...]}` every second, closes when the caller is signed out |

A download looks like this:

```json
{"id": 1, "url": "https://example.com/f.iso", "file_name": "f.iso", "folder": "iso/linux",
 "status": "running", "error": null, "connections": 8, "total": 209715200, "downloaded": 96468992,
 "speed": 41910367, "active_connections": 8,
 "segments": [{"start": 0, "end": 26214400, "pos": 12058624}],
 "created_at": 1797871003}
```

`status` is `running`, `paused`, `failed` (see `error`) or `done`. Sizes are bytes, `speed` is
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

Requires Rust 1.85 or newer, and Node 22.12 or newer for the web UI, which `rustle-server`
embeds. Build the web UI once before any `cargo` command that covers the whole workspace:

```bash
npm --prefix web ci && npm --prefix web run build
```

```bash
cargo build --release
```

The binaries are `target/release/rustle` and `target/release/rustle-server`.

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
git tag v0.0.3
```

```bash
git push origin v0.0.3
```

It checks, tests and builds every platform. Only when all of that passes does it create the
GitHub release `v0.0.3` with these files:

| File | Contents |
|------|----------|
| `rustle-0.0.3-windows-x64.exe` | command-line client |
| `rustle-server-0.0.3-windows-x64.exe` | server with web UI |
| `rustle-0.0.3-macos-arm64.dmg`, `rustle-0.0.3-macos-x64.dmg` | both programs, for Apple Silicon and Intel |
| `rustle-0.0.3-linux-x64.tar.gz`, `rustle-0.0.3-linux-arm64.tar.gz` | both programs, static |

It also pushes the Docker image to `ghcr.io/a-mayur/rustle` as `:0.0.3` and `:latest`. No
secrets are needed. GitHub makes a new package private, so nobody else can pull it at first.
Make it public once, after the first release: open the package from the repository page, then
**Package settings > Danger Zone > Change visibility > Public**.

The programs are not code-signed. Windows SmartScreen warns on first start. macOS blocks
them until you copy them out of the `.dmg` and clear the download flag:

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
web/             web UI (Svelte and Vite)
docker/
  Dockerfile         server image from prebuilt static binaries
  unraid/rustle.xml  Unraid template
```

## License

GPL-3.0-only. See [LICENSE](LICENSE).
