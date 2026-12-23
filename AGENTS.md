# AGENTS.md

## Project Quick Start

- chemssh is a Rust (`chemssh-server`, Axum/Tokio) + Vue 3 workspace app for computational chemistry workflows (migrated from Python/FastAPI starting at v0.4.0).
- Backend code lives in `crates/chemssh-server/src`; backend integration tests live in `crates/chemssh-server/tests`; frontend code lives in `frontend/src`; API and interaction notes live in `docs/API.md`.
- Read `docs/API.md` before adding a new window/module. It documents backend endpoints, frontend API wrappers, and window-to-window file drag behavior.

## Encoding And Editing

- Always read and write documents, configuration files, and source files as UTF-8.
- Do not rely on the system default encoding; this project contains Chinese text and previously had mojibake issues.
- Preserve existing formatting, indentation, and line endings unless the task requires a broader cleanup.
- Keep changes scoped. Do not revert unrelated local edits.

## Backend

- Runtime: Rust (`axum`, `tokio`, `serde`, `strucio-core`/`strucio-wire` with bundled SQLite).
- API routers: `crates/chemssh-server/src/api`.
- Business logic & platform services: `crates/chemssh-server/src/services`.
- Filesystem safety is enforced through `WorkspaceSecurity` (`crates/chemssh-server/src/security.rs`); all file paths must stay inside `workspace.root` (with Windows `\\?\` verbatim stripping and case-insensitive component containment).
- File type detection is in `crates/chemssh-server/src/file_types.rs`.

Common verification:

```bash
cargo test --workspace
```

Run a narrower test target when the change is focused:

```bash
cargo test --workspace --lib
cargo test -p chemssh-server --test api_smoke
```

## Terminal Environment

- Terminals are created by `crates/chemssh-server/src/services/terminal_service.rs` (Unix `openpty` via `nix`/`libc`, Windows ConPTY via `portable-pty`).
- Proxy variables reach a terminal only through the launcher bridge file `$HOME/.chemssh-launcher/terminal-proxy-<port>.json` (on Windows: `%USERPROFILE%`, falling back to `HOMEDRIVE`+`HOMEPATH`, or a Windows-absolute `HOME`), parsed by `crates/chemssh-server/src/services/launcher_proxy.rs`. Inherited proxy variables are dropped first, so a stopped launcher session cannot leak a dead reverse channel into a new tab.
- The bridge path uses the **effective** `settings.server.port` passed from `crates/chemssh-server/src/main.rs` after applying `--host/--port` overrides. Do not resolve the port from the config file when reading the bridge.
- Bridge validation fails open to "no proxy": wrong version, a URL that is not a bare `http://<loopback>:<port>` (credentials, any path including a trailing `/`, query, or fragment all fail), a port outside `1-65535`, an oversized, unreadable, or unreachable endpoint, unknown env keys, or NUL bytes all mean the terminal starts without the proxy and no error is raised. Each rejection logs a reason at info level without echoing the payload.
- Read the bridge outside the terminal manager lock; the file read and TCP probe must not block other terminal operations.
- Never log bridge contents or proxy credentials.
- On Unix, bash receives the exports appended to the generated `--rcfile` after login profiles; other shells and Windows rely on the process environment.


## Frontend

- Package manager: pnpm only. Never use npm/yarn or commit `package-lock.json`; install with `pnpm install --frozen-lockfile` and keep `frontend/pnpm-lock.yaml` and `frontend/pnpm-workspace.yaml` (`allowBuilds: esbuild: true`) committed. Use `pnpm --dir frontend run <script>` from the repo root.
- Framework: Vue 3 with `<script setup lang="ts">`.
- UI library: Element Plus.
- Main workspace: `frontend/src/views/Workspace.vue`.
- File manager: `frontend/src/components/FileTree.vue`, `FileToolbar.vue`, `FilePreview.vue`.
- Terminal: `frontend/src/components/terminal/TerminalPanel.vue`.
- API wrappers: `frontend/src/api`.
- Global styles: `frontend/src/styles.css`.
- i18n strings: `frontend/src/i18n.ts`.

### Motion And Animation Budget

- Every one-shot transition or animation on an interactive control must finish within 0.5s. Prefer the shared tokens in `frontend/src/styles-liquid-glass.css`: `--transition-fast` (0.12s), `--transition-base` (0.16s), `--transition-slow` (0.22s), `--transition-bounce` (0.28s); avoid new hardcoded durations.
- Element Plus motion is capped globally in `frontend/src/styles.css` with `--el-transition-duration: 0.18s` and `--el-transition-duration-fast: 0.12s`. Do not raise these tokens, and override any Element Plus rule that hardcodes a longer control transition (the existing progress-bar and list enter/leave overrides are examples).
- Continuous feedback or decorative loops (loading spinners, skeleton shimmer, animated backdrop, pulsing status dots) are exempt from the 0.5s cap; keep them slow enough to read and never use them as a substitute for an immediate state change.

### File Type And Preview Standards

- Backend file type detection is the source of truth. Use `FileItem.preview_type` and `FileItem.format` returned by `listFiles()` / drag payloads before falling back to names or extensions.
- Do not create per-window structure/text extension allowlists. Shared frontend fallback helpers live in `frontend/src/api/fileTypes.ts`; update that file only when the backend `crates/chemssh-server/src/file_types.rs` capability changes.
- Workspace and canvas preview behavior should stay aligned. New canvas/file-manager modules should pass through the existing `FileItem` metadata (`preview_type`, `format`, `extension`) instead of passing only a path when the metadata is available.
- Tail/log-opening heuristics are only for choosing a convenience window such as Tail. They must not be reused as file preview type standards.

After modifying frontend code, you usually do not need to start the backend/server. Verify with:

```powershell
cd frontend
pnpm.cmd run build
```

Give frontend builds a generous timeout (at least 240 seconds) because `vue-tsc` + Vite can take over 100 seconds on this workspace; avoid retrying just because a shorter tool timeout expired after the build had effectively completed.

If sandboxed `pnpm` fails on Windows, rerun the same command with approval outside the sandbox.

## Window Interaction Conventions

- The file manager supports normal drag selection and long-press file drag.
- Long-press file drag protocol is implemented in `frontend/src/api/fileDrag.ts`.
- Internal file drag MIME: `application/x-chemssh-files`.
- Terminal drops insert selected absolute paths as text, prefixed by one space and joined by spaces.
- Preview drops open only the first selected path.
- File-manager double-click behavior must stay consistent across workspace and canvas: directories open in the same file manager; files open in Preview. Tail/log windows follow file-manager selection when bound, and must not be opened by special-casing log-like filenames on double-click.
- External browser drops use download URLs; multiple files or directories download as `chemssh-selection.zip`.
- New modules that accept dragged files should use `hasChemSSHFileDrag` and `readChemSSHFileDrag` from `frontend/src/api/fileDrag.ts`.

## Documentation Expectations

- Update `docs/API.md` when adding or changing backend endpoints, frontend API wrappers, or window interaction behavior.
- Document enough for a future agent to implement compatible features without reading the whole codebase.
- Include request/response shapes and the preferred frontend wrapper when practical.

## Practical Notes

- Prefer existing helpers in `frontend/src/api` instead of ad hoc `fetch`.
- Prefer existing backend services/providers instead of putting business logic in routers.
- Large file previews should ask for confirmation before using `force=true`.
- Do not start a dev server unless the user explicitly needs to try the running UI.
- Do not operate on `git` unless the user explicitly asks for it.
