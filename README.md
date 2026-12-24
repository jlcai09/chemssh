# chemssh

English | [中文](README.zh-CN.md)

`chemssh` is a browser workspace for computational chemistry, catalysis, and materials simulation directories. It runs next to the data, for example on a remote Linux server or HPC login node, and is usually opened from a local browser through SSH port forwarding or a trusted launcher proxy.

Use it when you want one lightweight web UI for a simulation working directory: file management, text/log editing, structure preview, scheduler queues, browser terminals, persistent canvas boards, and optional plugins.

ChemSSH is a local-trust tool. Run it as the user who owns the files, bind it to `127.0.0.1` unless you intentionally expose it, and keep `workspace.root` as small as practical.

> [!IMPORTANT]
> **Backend Migration (v0.4.0+):** Starting from version **0.4.0**, ChemSSH has migrated its backend from Python/FastAPI to **Rust** (`chemssh-server`). Release packages ship self-contained native binaries (`chemssh` / `chemssh.exe`) with no Python runtime required. If you still require the legacy Python backend (including in-process Python plugins), use the `v0.3.x` releases.

> [!TIP]
> **Companion Desktop Launcher Available:** You can directly use [**chemssh-launcher**](https://github.com/jlcai09/chemssh-launcher) to manage SSH connections, start remote `chemssh` instances, and open workspaces with one click—no manual SSH port forwarding required.

## Install

### For Production (from release)

**Recommended for most users.**

Release archives from [GitHub Releases](https://github.com/jlcai09/chemssh/releases) ship a self-contained Rust server binary (`chemssh` / `chemssh.exe`) together with the pre-built `frontend/dist/` assets — no Python, Node.js, or pnpm required.

```bash
# Linux / macOS
tar -xzf chemssh-<version>-<target>.tar.gz
cd chemssh-<version>
./chemssh --host 127.0.0.1 --port 8000 --workspace /path/to/workspace
```

```powershell
# Windows (PowerShell)
Expand-Archive chemssh-<version>-x86_64-pc-windows-msvc.zip -DestinationPath .
cd chemssh-<version>
.\chemssh.exe --host 127.0.0.1 --port 8000 --workspace D:\path\to\workspace
```

Archive creation formats (`tar`, `gzip`, `xz`, `zip`, `7z`) are probed dynamically from `PATH` (including Windows `PATHEXT` extensions such as `.exe`). On Windows, if a format's external command is unavailable it is omitted from the offered creation formats.

Optional: the pre-built `frontend/dist/` directory contains all optimized static files and is served directly by the binary.

#### Old Linux systems

Linux release binaries are compiled as fully static `musl` executables (`x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`). They have no `glibc` version dependency and run directly on older distributions such as CentOS 7, RHEL 7, and Ubuntu 18.04.

<details>
<summary>Development install from source</summary>

### For Development (from source)

**Only for developers who want to modify the code.**

Prerequisites: Rust toolchain (stable) and `pnpm`.

```bash
cargo build --release --bin chemssh
pnpm --dir frontend install --frozen-lockfile
pnpm --dir frontend run build
```

On Windows PowerShell, replace `pnpm` with `pnpm.cmd` if needed; the compiled binary is `target\release\chemssh.exe`.

</details>

After installation, the CLI entry point is:

```bash
chemssh --help
```

## Configure

Copy and edit `config.yaml`. The key setting is the workspace root:

```yaml
workspace:
  root: ~/
```

The shipped default `~/` expands to the home directory of the user running the backend. Keep the trailing slash (`~/`); a bare `~` is parsed as YAML null. Point it at a specific project directory if you want a narrower workspace.

All file reads, writes, uploads, downloads, deletes, moves, copies, previews, terminal cwd sync, and job submissions are checked against `workspace.root`.

Common options:

```yaml
server:
  host: 127.0.0.1              # Bind address; keep 127.0.0.1 for local/SSH-tunnel-only access. Use a trusted address and enable token before exposing publicly
  port: 8888                   # HTTP and WebSocket service port
  idle_shutdown_seconds: 21600 # Auto-shutdown after 6 hours of inactivity; 0 disables auto-shutdown

workspace:
  root: ~/                     # Workspace root; ~ expands to the backend user's home. All file reads/writes/uploads/downloads/previews/terminal/job submissions are confined here (override via CHEMSSH_WORKSPACE or --workspace-root)
  allow_delete: true           # Whether the frontend may delete files/directories
  max_upload_size_mb: 500      # Maximum size for a single uploaded file (MB)
  max_read_size_mb: 5          # Maximum file size loaded for preview/read (MB); larger files require confirmation

scheduler:
  type: auto                   # Job scheduler type: auto (detect slurm/pbs, prefers slurm), slurm, or pbs

viewer:
  max_file_size_mb: 50         # Maximum file size that can be opened in the structure previewer (MB)
  ase:
    enabled: true             # Whether to enable structure parsing and preview (strucio-core; key kept for config compatibility)
    prefer_binary: true       # Prefer binary frame chunks for better performance on large structures/long trajectories
    max_atoms: 200000         # Maximum atoms per frame; preview is rejected beyond this
    max_frames: 5000          # Maximum number of frames loaded; excess is truncated
    binary_chunk_frames: 128  # Number of frames per chunk in binary streaming

terminal:
  enabled: true               # Whether to enable the built-in terminal
  shell: null                 # Login shell to use (e.g. /bin/bash); null uses the system default shell
  max_sessions: 10            # Maximum terminal sessions per browser client_id
  allow_sync_cwd: true        # Whether the terminal may sync its working directory with the file manager
  load_bash_profile: true     # Whether bash terminals load /etc/profile and ~/.bash_profile (~/.bash_login, ~/.profile)

security:
  enable_token: false         # Whether to require token auth for all /api HTTP requests and /api WebSocket connections
  token: change-me            # Auth token; replace with a long random string and change it before exposing the service

plugins:
  enabled: true               # Whether to enable the plugin system
  directories: []             # Extra plugin directories; when empty only built-in/bundled plugins are loaded

client_cache:
  enabled: true               # Whether to enable browser-side cache (preferences, canvas layouts, etc.)
  directory: null             # Server-side cache directory; null uses the default location
  cleanup_offline_days: 14    # Client caches offline longer than this many days are cleaned up
```

`CHEMSSH_WORKSPACE` or `chemssh --workspace-root ...` can override `workspace.root`.

Set `security.enable_token: true` to require every `/api` HTTP request and `/api` WebSocket connection to carry the configured token. HTTP clients should send `Authorization: Bearer <token>`; browser downloads, plugin iframes, and terminal WebSocket URLs may use a `token=<token>` query parameter. Replace `change-me` with a long random token before exposing the service beyond a trusted localhost tunnel.

<details>
<summary>Maintainer release packaging</summary>

## How to Release

**For maintainers creating release packages.**

Releases are built and published by GitHub Actions (`.github/workflows/release.yml`). Version is read from `Cargo.toml` (`[workspace.package].version`).

- Push a version tag matching `Cargo.toml` (for example `v0.4.0`) to build all platforms, verify checksums, and publish the GitHub Release.
- Or run **Release (Multi-Platform)** manually via `workflow_dispatch` with `dry_run: true` to build archives and inspect `latest.json` without publishing.

Linux release binaries are built as fully static `musl` executables (`x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`) inside `rust:alpine` containers to avoid glibc version requirements on older Linux systems. macOS builds target `aarch64-apple-darwin` and `x86_64-apple-darwin`. Windows server builds target `x86_64-pc-windows-msvc` (ConPTY via `portable-pty`). Release assets contain pre-built `frontend/dist/`, the `.tar.gz`/`.zip` archives per target, and `latest.json` (no separate `.sha256` files).

See [docs/RELEASE.md](docs/RELEASE.md) for detailed release procedures.

</details>

## Run

Start ChemSSH with the built frontend:

```bash
chemssh --config config.yaml --host 127.0.0.1 --port 8888
```

The CLI checks whether the port is already in use. If the same port already serves ChemSSH with the same `workspace.root`, the CLI reuses it and prints the URL. If the port is occupied by another application, or by ChemSSH serving another workspace, startup fails clearly.

Port reuse options:

```bash
chemssh --config config.yaml --reuse-existing auto
chemssh --config config.yaml --reuse-existing never
chemssh --config config.yaml --reuse-existing any-chemssh
```

Check the port without starting a server:

```bash
chemssh --config config.yaml --check-port
```

Development mode usually runs backend and frontend separately:

```bash
cargo run --bin chemssh -- --config config.yaml --host 127.0.0.1 --port 8888
pnpm.cmd --dir frontend run dev
```

On Linux or macOS, use `pnpm` instead of `pnpm.cmd`. The Vite dev server runs on `127.0.0.1:5173` and proxies `/api` to `127.0.0.1:8888`.

## SSH Port Forwarding

On the remote host:

```bash
chemssh --config config.yaml --host 127.0.0.1 --port 8888
```

On your local machine:

```bash
ssh -p 22 -L 8888:127.0.0.1:8888 user@server
```

Then open:

```text
http://localhost:8888
```

If an HPC login node uses a different loopback or internal address for the service target, adjust the right side of `-L` accordingly.

<details>
<summary>Feature details</summary>

## Main Features

- Workspace file management: browse, create folders/files, upload files or folders, download single files or zip selections, rename, delete, move, and copy.
- Preview and editing: Monaco-based text editing, log tailing, large-file confirmation, and unified preview windows in workspace and canvas views.
- Structure viewing: `strucio-core` parses common molecular/material formats and FlashTraj (`.ftraj/`); Three.js renders structures and trajectories with stick/sphere/line modes, cell display, supercell/wrap controls, atom selection, measurements, fixed-atom markers, and binary frame chunks for stable trajectories.
- Scheduler integration: Slurm by default, PBS when `scheduler.type: pbs`; queue listing, job detail, cancel, hold/release, and script submission through `sbatch` or `qsub`.
- Terminal: per-browser-client terminal sessions over WebSocket, xterm.js UI, tab management, cwd sync, drag-in path insertion, browser-mediated upload/download helpers, and optional canvas file-manager bindings.
- Canvas board: persistent freeform boards with file manager, terminal, preview, queue, tail, and plugin windows; window layout and viewport are saved in client cache.
- Plugins: manifest-scanned plugins under `plugins/` and configured plugin directories; the Rust server serves plugin frontend assets on demand (in-process Python plugin backends are not executed starting from v0.4.0).
- Launcher bridge integration: when opened through a compatible Launcher same-origin proxy, the frontend can discover bridge capabilities for system icons, local open actions, and sync-event polling. Direct ChemSSH access degrades quietly when bridge endpoints are absent.
- Client cache isolation: preferences and canvas boards are stored per browser `client_id` and per workspace scope, so different origins/users/hosts/workspace roots do not reuse stale paths and layouts.

</details>

<details>
<summary>Developer and architecture notes</summary>

## Project Layout

```text
crates/chemssh-server/src/    Rust backend (Axum app, API routers, services, security, file types)
crates/chemssh-server/tests/  Rust integration tests (api_smoke.rs)
frontend/src/                 Vue workspace, canvas, terminal, preview, API wrappers
frontend/tests/               lightweight frontend logic tests
plugins/cclib/                bundled example plugin (manifest and frontend assets)
docs/API.md                   endpoint and window-interaction reference
docs/PLUGIN_DEVELOPMENT.md    plugin manifest/lifecycle notes
docs/RELEASE.md               multi-platform GitHub Actions release notes
Cargo.toml                    Rust workspace manifest (version source of truth)
config.yaml                   example runtime configuration
```

## Architecture

ChemSSH is a single Rust binary (`chemssh-server`, built with Axum/Tokio) that serves the built Vue SPA from `frontend/dist`.

```text
Browser
  Vue 3 / Element Plus / Vite SPA
  xterm.js terminal, Monaco editor, Three.js structure viewer
        |
        | HTTP / WebSocket under /api
        v
Rust backend (chemssh-server)
  api: files, structures, queue, jobs, terminal, plugins, client-cache, system
  services: workspace-safe file operations, strucio-core parsing, schedulers, plugin host, client cache
  platform: local filesystem, Unix openpty / Windows ConPTY (portable-pty), Slurm, PBS
        |
        v
workspace.root, scheduler commands, plugin directories, cache/
```

## Backend Path

The backend stack is Rust (`axum`, `tokio`, `serde`, `strucio-core`/`strucio-wire` with bundled SQLite, `nix`/`libc` PTY on Unix, and `portable-pty` ConPTY on Windows).

All backend paths are resolved by `WorkspaceSecurity` and must remain inside `workspace.root`. File operations use the local filesystem provider; ChemSSH itself does not currently implement a remote SFTP filesystem backend.

The API surface is organized under `/api`:

- `/api/system/*` for runtime info and server identity used by CLI port reuse.
- `/api/files/*` for listing, reading, writing, upload/download, archive download, tail, move, and copy.
- `/api/structures/ase/*` for structure preview, single frame, JSON frame chunks, and binary frame chunks (route prefix retained for compatibility).
- `/api/queue/*` and `/api/jobs/*` for scheduler inspection and submission.
- `/api/terminal/*` for terminal sessions and WebSocket I/O.
- `/api/plugins/*` for plugin listing, activation, assets, plugin APIs, and dependency actions.
- `/api/client-cache/*` for browser-client preferences, canvas boards, heartbeat, and cache clearing.

Brotli middleware compresses eligible responses when the client advertises `Accept-Encoding: br`. Structure binary chunks use `application/vnd.chemssh.structure+bin`.

## Frontend Path

The frontend stack is Vue 3 with `<script setup lang="ts">`, Vite, Element Plus, `@element-plus/icons-vue`, Monaco Editor, xterm.js, and Three.js.

Main views:

- `Workspace.vue`: split workspace with file manager, preview, queue/tail/terminal/plugin panels, upload/drop handling, and Launcher bridge discovery.
- `CanvasBoard.vue`: freeform board that stores boards, windows, viewport, and window payloads in client cache.
- `Settings.vue`: local/cache settings such as current `client_id` and cache clearing.

Shared frontend API wrappers live in `frontend/src/api`. New UI code should use these wrappers instead of ad hoc `fetch`, especially for file metadata, preview-provider matching, client preferences, drag payloads, and workspace scope sanitization.

## Launcher Bridge

ChemSSH itself does not implement local Launcher bridge endpoints. When it is accessed through a compatible `chemssh-launcher` same-origin proxy, the frontend attempts:

```http
GET /api/chemssh-bridge/capabilities
```

If the bridge reports enabled features and endpoint paths, ChemSSH can:

- render system file icons through the bridge icon endpoint;
- add context-menu actions to open a remote file with the local default app or text editor;
- poll sync events so file managers refresh after local edits are copied back.

When these endpoints are unavailable, fail, or report `enabled !== true`, ChemSSH falls back to normal browser-only behavior. The frontend does not persist Launcher local cache paths and does not pass profile IDs, SFTP session IDs, passwords, or host keys through its own client cache.

Do not modify `chemssh-launcher` from this repository; the bridge contract is documented in `docs/API.md`.

### Terminal proxy

A launcher session can also publish a proxy that runs on the user's own computer, so terminals started from the web UI can reach the network through it. The launcher writes one file over SFTP with mode `0600`:

```text
$HOME/.chemssh-launcher/terminal-proxy-<port>.json
```

```json
{"version": 1, "proxy_url": "http://127.0.0.1:<assigned port>", "no_proxy": "localhost,127.0.0.1,::1", "env": {"http_proxy": "...", "https_proxy": "...", "all_proxy": "...", "HTTP_PROXY": "...", "HTTPS_PROXY": "...", "ALL_PROXY": "...", "no_proxy": "...", "NO_PROXY": "..."}}
```

The `<port>` segment is the effective ChemSSH listening port, so `--port` matters more than the config file. Every terminal session reads the file when it is created and validates it: version `1`, a bare `http://<loopback>:<port>` URL (no credentials, no path — a trailing `/` also fails — no query, no fragment), a size under 64 KB, a reachable endpoint, and env keys limited to the proxy variables above. Any failure means "no proxy" — the terminal still starts and nothing is logged as an error.

Terminal proxy state comes only from this file: proxy variables inherited from the ChemSSH service environment are dropped, because after a launcher session stops they would point to a closed reverse channel. For bash, the exports are also appended to the generated `--rcfile`, so they win over login profiles. Without the file the behavior is unchanged, which is the normal case for a standalone deployment.

## Plugins

Plugins are discovered from the project `plugins/` directory and any configured `plugins.directories`. Discovery reads only `chemssh-plugin.json`; iframe assets are served on demand when the user opens or activates a plugin panel.

An activated plugin can provide:

- static frontend assets served from `/api/plugins/{plugin_id}/assets`;
- file-manager preview providers registered through the iframe postMessage protocol;
- dependency metadata inspection and external interpreter path persistence via `/api/plugins/{plugin_id}/dependencies` and `/api/plugins/{plugin_id}/dependencies/external`.

Starting from v0.4.0, the Rust server does **not** execute in-process Python plugin backends or mount `/api/plugins/{plugin_id}/api/*`; `POST /api/plugins/{plugin_id}/dependencies/install` returns HTTP `501` (`PYTHON_PLUGINS_UNSUPPORTED`). `plugins/cclib` is included as an example manifest and frontend bundle; Python backend execution requires the legacy `v0.3.x` Python release.

Plugin design and manifest details live in [docs/PLUGIN_DEVELOPMENT.md](docs/PLUGIN_DEVELOPMENT.md).

## Cache And Workspace Scope

The frontend creates a browser `client_id` and sends it as:

```http
X-ChemSSH-Client-Id: client_xxx
```

Preferences and canvas boards are saved through `/api/client-cache`. Current workspace isolation also sends:

```http
X-ChemSSH-Cache-Scope: scope_xxx
```

The scope is derived from browser origin, username, hostname, and `workspace_root`. This keeps layouts, current paths, terminal tab bindings, and canvas windows from leaking between different ChemSSH workspaces in the same browser. On load, the frontend sanitizes cached paths so out-of-workspace paths are dropped or replaced by the current workspace root.

By default, server-side client cache is stored under `cache/` in the project root unless `client_cache.directory` is configured. Stale client caches are cleaned on startup after `client_cache.cleanup_offline_days`.

## Development And Verification

Useful commands:

```bash
cargo test --workspace
pnpm.cmd --dir frontend run build
pnpm.cmd --dir frontend run dev
pnpm.cmd --dir frontend run preview
```

Focused backend examples:

```bash
cargo test --workspace --lib
cargo test -p chemssh-server --test api_smoke
```

The root `package.json` also exposes:

```bash
pnpm run frontend:build
pnpm run frontend:dev
pnpm run frontend:preview
```

## Security And Limits

- Bind to `127.0.0.1` by default and use SSH tunneling or a trusted launcher proxy.
- Set `workspace.root` to the smallest directory that contains the project data you need.
- Backend path checks protect ChemSSH APIs from escaping `workspace.root`; they do not sandbox arbitrary commands a user runs inside an interactive terminal.
- File read and structure preview have size limits; large previews require explicit `force=true` confirmation from the frontend.
- Delete can be disabled with `workspace.allow_delete: false`.
- Scheduler actions call fixed command names (`squeue`, `scontrol`, `scancel`, `sbatch` for Slurm; `qstat`, `qdel`, `qhold`, `qrls`, `qsub` for PBS). Job IDs and script names are validated, and job submission accepts script filenames rather than arbitrary shell strings.
- Terminal sessions are per browser client and are constrained by `terminal.max_sessions`, but they still run as the ChemSSH server user.
- Plugins run in the same trust boundary as ChemSSH once activated. Install only plugins you trust.

## Documentation

- API and window interaction reference: [docs/API.md](docs/API.md)
- Plugin development: [docs/PLUGIN_DEVELOPMENT.md](docs/PLUGIN_DEVELOPMENT.md)
- Release workflow: [docs/RELEASE.md](docs/RELEASE.md)

</details>
