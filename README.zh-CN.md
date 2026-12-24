# chemssh 中文说明

[English](README.md) | 中文

`chemssh` 是一个面向计算化学、计算催化和材料模拟目录的浏览器工作台。它通常部署在数据所在的位置，例如远程 Linux 服务器或 HPC 登录节点，然后通过 SSH 端口转发或可信 Launcher 代理在本地浏览器访问。

它适合用一个轻量 Web UI 管理模拟工作目录：文件管理、文本/日志编辑、结构预览、调度队列、浏览器终端、持久化画板和可选插件。

ChemSSH 是本地信任模型工具。请用拥有目标文件的用户运行，除非明确要暴露服务，否则绑定 `127.0.0.1`，并尽量把 `workspace.root` 设小。

> [!IMPORTANT]
> **后端架构迁移（v0.4.0 起）：** 自 **0.4.0** 版本起，ChemSSH 后端已从 Python/FastAPI 切换至 **Rust**（`chemssh-server`）。发行包直接提供独立原生可执行文件（`chemssh` / `chemssh.exe`），不再需要安装 Python 运行环境。如需继续使用旧版 Python 后端（含进程内 Python 插件），请使用 `v0.3.x` 发行版。

> [!TIP]
> **配套桌面启动器：** 可以直接使用配套的桌面端启动器 [**chemssh-launcher**](https://github.com/jlcai09/chemssh-launcher)，一键管理 SSH 连接、启动远端 `chemssh` 服务并打开工作区，无需手动配置 SSH 端口转发。

## 安装

### 生产环境（从发行版）

**推荐大多数用户使用。**

[GitHub Releases](https://github.com/jlcai09/chemssh/releases) 发布的归档包含独立可运行的 Rust 服务端二进制（`chemssh` / `chemssh.exe`）与预构建的 `frontend/dist/` 静态资源——无需安装 Python、Node.js 或 pnpm。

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

归档创建格式（`tar`、`gzip`、`xz`、`zip`、`7z`）会按 `PATH`（Windows 上同时识别 `PATHEXT` 如 `.exe`）动态探测；缺少对应外部命令的格式不会出现在创建选项中。

预构建的 `frontend/dist/` 目录包含所有优化后的静态文件，由服务端直接托管。

#### 旧版 Linux 系统

Linux 发行二进制编译为全静态 `musl` 可执行文件（`x86_64-unknown-linux-musl`、`aarch64-unknown-linux-musl`），不依赖系统 `glibc` 版本，可直接运行在 CentOS 7、RHEL 7、Ubuntu 18.04 等旧版发行版上。

<details>
<summary>从源码开发安装</summary>

### 开发环境（从源码）

**仅供需要修改代码的开发者使用。**

前置依赖：Rust 工具链（stable）和 `pnpm`。

```bash
cargo build --release --bin chemssh
pnpm --dir frontend install --frozen-lockfile
pnpm --dir frontend run build
```

Windows PowerShell 下如需要可将 `pnpm` 替换为 `pnpm.cmd`；编译产物位于 `target\release\chemssh.exe`。

</details>

安装完成后命令行入口为：

```bash
chemssh --help
```

## 配置

复制并修改 `config.yaml`。最重要的是工作区根目录：

```yaml
workspace:
  root: ~/
```

默认的 `~/` 会展开为后端运行用户的 home 目录；注意保留末尾的 `/`，单独的 `~` 会被 YAML 解析为 null。如需更窄的访问范围，请改成具体项目目录。

所有文件读写、上传、下载、删除、移动、复制、预览、终端 cwd 同步和作业提交都会被限制在 `workspace.root` 内。

常用配置项：

```yaml
server:
  host: 127.0.0.1              # 监听地址；保持 127.0.0.1 仅本机/SSH 隧道可访问，暴露到公网前请改用可信地址并启用 token
  port: 8888                   # HTTP 与 WebSocket 服务端口
  idle_shutdown_seconds: 21600 # 无活动 6 小时后自动关闭服务；0 表示永不自动关闭

workspace:
  root: ~/                     # 工作区根目录；~ 展开为后端运行用户的 home。所有文件读写/上传/下载/预览/终端/作业提交都被限制在此目录内（可用 CHEMSSH_WORKSPACE 或 --workspace-root 覆盖）
  allow_delete: true           # 是否允许前端删除文件/目录
  max_upload_size_mb: 500      # 单次上传文件大小上限（MB）
  max_read_size_mb: 5          # 预览/读取时允许加载的最大文件体积（MB），超过需用户确认

scheduler:
  type: auto                   # 作业调度系统类型：auto（自动探测 slurm/pbs，并优先 slurm）、slurm 或 pbs

viewer:
  max_file_size_mb: 50         # 可在结构预览器中打开的文件大小上限（MB）
  ase:
    enabled: true             # 是否启用结构解析与预览（strucio-core，保留原有配置键名兼容）
    prefer_binary: true       # 优先使用二进制帧块传输，提升大结构/长轨迹性能
    max_atoms: 200000         # 单帧允许的最大原子数，超过则拒绝预览
    max_frames: 5000          # 允许加载的最大帧数，超过将被截断
    binary_chunk_frames: 128  # 二进制流式传输时每块包含的帧数

terminal:
  enabled: true               # 是否启用内置终端
  shell: null                 # 指定登录 shell（如 /bin/bash）；null 表示使用系统默认 shell
  max_sessions: 10            # 单个浏览器 client_id 允许的最大终端会话数
  allow_sync_cwd: true        # 是否允许终端与文件管理器同步当前工作目录
  load_bash_profile: true     # 是否在 bash 终端中加载 /etc/profile 与 ~/.bash_profile（~/.bash_login、~/.profile）

security:
  enable_token: false         # 是否对所有 /api HTTP 请求与 /api WebSocket 连接启用 token 鉴权
  token: change-me            # 鉴权 token；启用后请替换为长随机字符串，暴露服务前务必修改

plugins:
  enabled: true               # 是否启用插件系统
  directories: []             # 额外插件目录列表；为空时仅加载内置/打包插件

client_cache:
  enabled: true               # 是否启用浏览器端缓存（偏好、画板布局等）
  directory: null             # 服务端缓存目录；null 表示使用默认目录
  cleanup_offline_days: 14    # 离线超过该天数的客户端缓存将被清理
```

也可以用 `CHEMSSH_WORKSPACE` 或 `chemssh --workspace-root ...` 覆盖 `workspace.root`。

设置 `security.enable_token: true` 后，所有 `/api` HTTP 请求和 `/api` WebSocket 连接都必须携带配置中的 token。HTTP 客户端推荐发送 `Authorization: Bearer <token>`；浏览器下载、插件 iframe 和终端 WebSocket URL 可以使用 `token=<token>` 查询参数。服务暴露到可信 localhost 隧道之外前，请把 `change-me` 换成长随机 token。

<details>
<summary>维护者发行打包</summary>

## 如何发行

**仅供维护者创建发行包使用。**

发行包由 GitHub Actions（`.github/workflows/release.yml`）多平台自动构建并发布，版本号从 `Cargo.toml`（`[workspace.package].version`）读取：

- 推送与 `Cargo.toml` 一致的版本标签（例如 `v0.4.0`），自动完成构建、校验并发布 GitHub Release。
- 也可以通过 `workflow_dispatch` 手动触发 **Release (Multi-Platform)**（默认 `dry_run: true`），只打包并生成 `latest.json` artifact 供检查，不创建 Release。

Linux 发行二进制在 `rust:alpine` 容器内编译为全静态 `musl` 可执行文件（`x86_64-unknown-linux-musl`、`aarch64-unknown-linux-musl`），避开旧版 Linux 系统的 glibc 版本限制；macOS 目标为 `aarch64-apple-darwin` 和 `x86_64-apple-darwin`；Windows 服务端目标为 `x86_64-pc-windows-msvc`（基于 `portable-pty` 的 ConPTY）。每个 Release 上传各平台的 `.tar.gz`、`.zip` 和 `latest.json`（不单独上传 `.sha256` 文件）。发行包内已包含预构建的 `frontend/dist/`，用户无需 Node.js。

详细发行流程见 [docs/RELEASE.md](docs/RELEASE.md)。

</details>

## 启动

使用已构建的前端启动：

```bash
chemssh --config config.yaml --host 127.0.0.1 --port 8888
```

CLI 启动前会检查目标端口。如果同一端口已有 ChemSSH 服务，且 `workspace.root` 与当前配置一致，CLI 会复用已有服务并打印 URL。如果端口被其他程序占用，或被不同工作区的 ChemSSH 占用，会明确失败。

端口复用策略：

```bash
chemssh --config config.yaml --reuse-existing auto
chemssh --config config.yaml --reuse-existing never
chemssh --config config.yaml --reuse-existing any-chemssh
```

只检查端口、不启动服务：

```bash
chemssh --config config.yaml --check-port
```

开发模式通常分别启动后端和前端：

```bash
cargo run --bin chemssh -- --config config.yaml --host 127.0.0.1 --port 8888
pnpm.cmd --dir frontend run dev
```

Linux 或 macOS 上把 `pnpm.cmd` 换成 `pnpm`。Vite dev server 运行在 `127.0.0.1:5173`，并把 `/api` 代理到 `127.0.0.1:8888`。

## SSH 端口转发

远程服务器上启动：

```bash
chemssh --config config.yaml --host 127.0.0.1 --port 8888
```

本地机器执行：

```bash
ssh -p 22 -L 8888:127.0.0.1:8888 user@server
```

然后在本地浏览器打开：

```text
http://localhost:8888
```

如果 HPC 登录节点需要用不同 loopback 或内部地址作为服务目标，请相应调整 `-L` 右侧地址。

<details>
<summary>功能细节</summary>

## 主要功能

- 工作区文件管理：浏览、新建文件夹/文件、上传文件或文件夹、下载单文件或 zip 选择集、重命名、删除、移动和复制。
- 预览与编辑：Monaco 文本编辑、日志 tail、大文件确认流程，以及工作台/画板中统一的预览窗口。
- 结构查看：后端使用 `strucio-core` 解析常见分子/材料格式与 FlashTraj（`.ftraj/`），前端用 Three.js 渲染结构和轨迹，支持 stick/sphere/line、晶胞显示、超胞/wrap、原子选择、测量、固定原子标记，以及稳定拓扑轨迹的二进制分帧传输。
- 调度系统：默认 Slurm，也可配置 `scheduler.type: pbs`；支持队列列表、作业详情、取消、hold/release，以及通过 `sbatch` 或 `qsub` 提交脚本。
- 终端：按浏览器 client 隔离的 WebSocket 终端 session，xterm.js UI，多标签，cwd 同步，拖入路径写入，浏览器侧上传/下载辅助，以及画板中文件管理器绑定。
- 画板：持久化自由画板，窗口类型包括文件管理器、终端、预览、队列、tail 和插件；窗口布局与视口保存在 client cache。
- 插件：扫描 `plugins/` 和配置目录中的 manifest，按需托管插件 iframe 前端资源（自 v0.4.0 起 Rust 服务端不再在进程内执行 Python 插件后端）。
- Launcher bridge：当 ChemSSH 通过兼容的 Launcher 同源代理打开时，前端可发现系统图标、本地打开动作和同步事件轮询能力。直接访问 ChemSSH 时这些能力会静默降级。
- Client cache 隔离：偏好与画板按浏览器 `client_id` 和工作区 scope 存储，不同 origin、用户、主机或 `workspace.root` 不会复用过期路径和布局。

</details>

<details>
<summary>开发与架构说明</summary>

## 项目结构

```text
crates/chemssh-server/src/    Rust 后端（Axum 应用、API 路由、服务、安全校验、文件类型识别）
crates/chemssh-server/tests/  Rust 集成测试（api_smoke.rs）
frontend/src/                 Vue 工作台、画板、终端、预览、API wrapper
frontend/tests/               轻量前端逻辑测试
plugins/cclib/                随仓库提供的示例插件（manifest 与前端资源）
docs/API.md                   API 和窗口交互参考
docs/PLUGIN_DEVELOPMENT.md    插件 manifest 与生命周期说明
docs/RELEASE.md               多平台 GitHub Actions 发行流程
Cargo.toml                    Rust workspace 清单（版本号唯一来源）
config.yaml                   示例运行配置
```

## 架构概览

ChemSSH 是一个独立的 Rust 二进制应用（`chemssh-server`，基于 Axum/Tokio），可直接服务 `frontend/dist` 中的 Vue SPA。

```text
Browser
  Vue 3 / Element Plus / Vite SPA
  xterm.js 终端、Monaco 编辑器、Three.js 结构查看器
        |
        | /api 下的 HTTP / WebSocket
        v
Rust backend (chemssh-server)
  api: files, structures, queue, jobs, terminal, plugins, client-cache, system
  services: 工作区安全文件操作、strucio-core 解析、调度器、插件 host、client cache
  platform: local filesystem、Unix openpty / Windows ConPTY (portable-pty)、Slurm、PBS
        |
        v
workspace.root、调度命令、插件目录、cache/
```

## 后端技术路线

后端使用 Rust（`axum`、`tokio`、`serde`、`strucio-core`/`strucio-wire` 内置 SQLite、Unix 下使用 `nix`/`libc` PTY，Windows 下使用 `portable-pty` ConPTY）。

所有后端收到的文件路径都会经过 `WorkspaceSecurity` 解析，必须留在 `workspace.root` 内。文件操作目前通过本地文件系统 provider 实现；ChemSSH 本体没有实现远程 SFTP 文件系统后端。

主要 API 都在 `/api` 下：

- `/api/system/*`：运行环境信息和 CLI 端口复用所需的服务身份。
- `/api/files/*`：目录列表、读写、上传/下载、打包下载、tail、移动和复制。
- `/api/structures/ase/*`：结构预览、单帧、JSON 分帧和二进制分帧（保留路由前缀以兼容前端）。
- `/api/queue/*` 与 `/api/jobs/*`：调度队列查看和作业提交。
- `/api/terminal/*`：终端 session 与 WebSocket I/O。
- `/api/plugins/*`：插件列表、激活、静态资源、插件 API 和依赖操作。
- `/api/client-cache/*`：浏览器客户端偏好、画板、heartbeat 和缓存清理。

Brotli middleware 会在客户端支持 `Accept-Encoding: br` 时压缩适合的响应。结构二进制分帧使用 `application/vnd.chemssh.structure+bin`。

## 前端技术路线

前端使用 Vue 3 `<script setup lang="ts">`、Vite、Element Plus、`@element-plus/icons-vue`、Monaco Editor、xterm.js 和 Three.js。

主要视图：

- `Workspace.vue`：传统分栏工作台，包含文件管理器、预览、队列/tail/终端/插件面板、上传/拖拽处理和 Launcher bridge 发现。
- `CanvasBoard.vue`：自由画板，保存 boards、windows、viewport 和各窗口 payload。
- `Settings.vue`：本地/cache 设置，例如当前 `client_id` 和清理缓存。

共享前端 API wrapper 位于 `frontend/src/api`。新增 UI 应优先复用这些 wrapper，尤其是文件 metadata、预览 provider 匹配、client preferences、拖拽 payload 和 workspace scope 清理逻辑。

## Launcher Bridge 联动

ChemSSH 本体不实现本地 Launcher bridge 端点。当它通过兼容的 `chemssh-launcher` 同源代理访问时，前端会尝试：

```http
GET /api/chemssh-bridge/capabilities
```

如果 bridge 返回可用能力和端点路径，ChemSSH 可以：

- 通过 bridge 图标端点显示系统文件图标；
- 在右键菜单中提供“用本地默认程序打开”或“用文本编辑器打开”；
- 轮询同步事件，在本地编辑回写后刷新相关文件管理器。

如果这些端点不存在、请求失败，或返回 `enabled !== true`，ChemSSH 会回退为普通浏览器行为。前端不会把 Launcher 的本地缓存路径持久化，也不会把 profile id、SFTP session id、密码或 host key 写入自身 client cache。

本仓库不修改 `chemssh-launcher`；bridge 契约记录在 `docs/API.md`。

### 终端代理

Launcher 会话还可以把用户本机运行的代理发布到远端，让网页里打开的终端也能借它联网。Launcher 会通过 SFTP 写一个权限 `0600` 的文件：

```text
$HOME/.chemssh-launcher/terminal-proxy-<端口>.json
```

```json
{"version": 1, "proxy_url": "http://127.0.0.1:<服务器分配端口>", "no_proxy": "localhost,127.0.0.1,::1", "env": {"http_proxy": "...", "https_proxy": "...", "all_proxy": "...", "HTTP_PROXY": "...", "HTTPS_PROXY": "...", "ALL_PROXY": "...", "no_proxy": "...", "NO_PROXY": "..."}}
```

文件名里的端口是 ChemSSH **实际监听**的端口，因此 `--port` 优先于配置文件。每次创建终端 session 时都会读取并校验：版本为 `1`、`proxy_url` 是裸 `http://回环地址:端口` URL（不带凭据、不带路径——结尾的 `/` 也不行、不带 query、不带 fragment）、端口在 `1-65535`、文件不超过 64 KB、端点可建立 TCP 连接、env 键只允许上面这些变量。任何一项不通过都按"没有代理"处理——终端照常启动，也不记为错误。

终端代理只来自这个文件：从 ChemSSH 服务进程环境继承来的代理变量会被剥离，因为 Launcher 会话停止后它们指向的是一条已关闭的反向通道。bash 下这些导出行还会追加到生成的 `--rcfile` 末尾，从而覆盖登录 profile。没有这个文件时行为不变，这也是独立部署时的常态。

## 插件

插件从项目 `plugins/` 和 `plugins.directories` 配置目录发现。发现阶段只读取 `chemssh-plugin.json`；只有用户打开或激活插件面板时，才按需托管 iframe 前端资源。

激活后的插件可以提供：

- `/api/plugins/{plugin_id}/assets` 下的静态前端资源；
- 通过 iframe postMessage 注册的文件管理器预览 provider；
- 通过 `/api/plugins/{plugin_id}/dependencies` 和 `/api/plugins/{plugin_id}/dependencies/external` 读取依赖元数据并保存外部解释器路径。

自 v0.4.0 起，Rust 服务端**不再**在进程内执行 Python 插件后端或挂载 `/api/plugins/{plugin_id}/api/*`；`POST /api/plugins/{plugin_id}/dependencies/install` 返回 HTTP `501`（`PYTHON_PLUGINS_UNSUPPORTED`）。`plugins/cclib` 作为示例清单和前端资源保留；如需运行 Python 插件后端请使用旧版 `v0.3.x`。

插件设计和 manifest 细节见 [docs/PLUGIN_DEVELOPMENT.md](docs/PLUGIN_DEVELOPMENT.md)。

## 缓存与工作区 Scope

前端会创建浏览器 `client_id` 并通过请求头发送：

```http
X-ChemSSH-Client-Id: client_xxx
```

偏好和画板状态通过 `/api/client-cache` 保存。当前工作区隔离还会发送：

```http
X-ChemSSH-Cache-Scope: scope_xxx
```

scope 基于浏览器 origin、用户名、主机名和 `workspace_root` 生成。这样同一浏览器访问不同 ChemSSH 工作区时，不会串用布局、当前路径、终端 tab 绑定和画板窗口。加载缓存时，前端会清理越界路径，把不属于当前工作区的路径丢弃或替换为当前工作区根目录。

默认情况下，服务端 client cache 存在项目根目录的 `cache/` 中；也可以通过 `client_cache.directory` 改位置。服务启动时会按 `client_cache.cleanup_offline_days` 清理长时间离线的 client cache。

## 开发与验证

常用命令：

```bash
cargo test --workspace
pnpm.cmd --dir frontend run build
pnpm.cmd --dir frontend run dev
pnpm.cmd --dir frontend run preview
```

聚焦后端测试示例：

```bash
cargo test --workspace --lib
cargo test -p chemssh-server --test api_smoke
```

根目录 `package.json` 还提供：

```bash
pnpm run frontend:build
pnpm run frontend:dev
pnpm run frontend:preview
```

## 安全与限制

- 默认绑定 `127.0.0.1`，建议通过 SSH 隧道或可信 Launcher 代理访问。
- `workspace.root` 应设置为满足需求的最小目录。
- 后端路径检查能防止 ChemSSH API 越出 `workspace.root`；但用户在交互终端里运行的任意命令不受这种路径检查沙箱限制。
- 文件读取和结构预览有大小限制；大文件预览需要前端显式确认后才使用 `force=true`。
- 可用 `workspace.allow_delete: false` 禁用删除。
- 调度动作调用固定命令名：Slurm 使用 `squeue`、`scontrol`、`scancel`、`sbatch`；PBS 使用 `qstat`、`qdel`、`qhold`、`qrls`、`qsub`。作业 ID 和脚本名会校验，提交接口接受脚本文件名而不是任意 shell 字符串。
- 终端 session 按浏览器 client 隔离并受 `terminal.max_sessions` 限制，但仍以 ChemSSH 服务端用户权限运行。
- 插件激活后与 ChemSSH 处在同一信任边界内运行，请只安装可信插件。

## 文档

- API 和窗口交互参考：[docs/API.md](docs/API.md)
- 插件开发说明：[docs/PLUGIN_DEVELOPMENT.md](docs/PLUGIN_DEVELOPMENT.md)
- 多平台发行流程：[docs/RELEASE.md](docs/RELEASE.md)

</details>
