# chemssh API 与窗口交互指南

本文档面向后续维护者和 coding agent。目标是让新模块可以快速接入 chemssh 的后端接口、文件管理器、终端、预览器和队列窗口。

所有后端接口都以 `/api` 开头。错误统一返回：

```json
{
  "success": false,
  "error": {
    "code": "FILE_NOT_FOUND",
    "message": "File not found"
  }
}
```

前端请求封装在 `frontend/src/api/` 下。新增模块优先复用这些封装，不要在组件里手写重复的 `fetch` 错误处理。

## Token 鉴权

当配置启用：

```yaml
security:
  enable_token: true
  token: "一串随机长 token"
```

后端会要求所有 `/api` HTTP 接口和 `/api` WebSocket 连接携带 token。未携带或 token 不匹配时，HTTP 返回 `401`：

```json
{
  "success": false,
  "error": {
    "code": "AUTH_REQUIRED",
    "message": "Invalid or missing ChemSSH token"
  }
}
```

支持的携带方式：

- HTTP API 首选请求头：`Authorization: Bearer <token>`。
- 兼容请求头：`X-ChemSSH-Token: <token>`。
- 浏览器无法设置请求头的下载链接、iframe 和 WebSocket 可使用查询参数：`token=<token>` 或 `access_token=<token>`。
- 后端在通过 header/query 校验成功的 HTTP 响应中写入 `HttpOnly`、`SameSite=Strict`、`Path=/api` 的 `chemssh_token` cookie；同源的插件 iframe 后续请求可通过该 cookie 继续通过鉴权。

前端封装：

- `frontend/src/api/http.ts` 会从 `?token=...`、`?chemssh_token=...`、URL hash、`window.__CHEMSSH_TOKEN__`、`sessionStorage["chemssh.token.v1"]` 或构建变量 `VITE_CHEMSSH_TOKEN` 读取 token，并自动给 `request()`、`cachedGet()`、`requestBlob()` 加 `Authorization`。
- 当 HTTP 请求收到 `401 AUTH_REQUIRED` 时，`frontend/src/api/http.ts` 会弹出 ChemSSH token 输入框；确认后通过 `setAuthToken(token)` 写入 `sessionStorage["chemssh.token.v1"]` 并自动重试当前请求。同一时间多个 401 会共享一个输入框，避免初始化阶段重复弹窗。带进度的上传、Launcher bridge 请求和结构二进制帧读取也应复用这套 token challenge 流程。
- `downloadUrl()`、`downloadSelectionUrl()`、插件 asset URL 和终端 WebSocket URL 会把 token 放入查询参数，因为这些浏览器加载方式无法可靠设置自定义 header。
- `setAuthToken(token)` 可供 Launcher 在打开前端后写入本次会话 token；建议只使用内存或 `sessionStorage`，不要长期保存到 `localStorage`。

`/api/system/identity` 也受 token 保护。`chemssh` CLI 使用同一份配置探测已有服务时，会在 `security.enable_token=true` 时自动带上配置中的 token。

## 系统信息

### `GET /api/system/info`

返回当前运行环境、项目版本、调度器类型和工作区根目录。当 `scheduler.type` 配置为 `auto`（默认）时，后端会探测本机命令（优先 `slurm`：`squeue`/`sbatch`，其次 `pbs`：`qstat`/`qsub`，均不存在时回退 `slurm`），`scheduler` 字段返回解析后的实际调度器名称（`slurm` 或 `pbs`）。

```json
{
  "project_version": "0.4.0",
  "username": "user",
  "hostname": "node01",
  "cwd": "/home/user/project",
  "runtime": "rust",
  "python_version": "rust-0.4.0",
  "strucio_version": "0.1.1",
  "scheduler": "slurm",
  "workspace_root": "/home/user",
  "allow_outside_root": false,
  "max_upload_size_mb": 500
}
```

前端类型与封装：`frontend/src/api/system.ts`。

### `GET /api/system/health`

返回轻量存活状态，供前端周期性心跳检测与断线恢复探测使用。

```json
{
  "status": "ok"
}
```

约定：

- 不需要 Token 认证（`TokenAuthMiddleware` 放行 `GET/HEAD /api/system/health`），避免后台探活触发认证弹窗。
- `GET` 和 `HEAD` 探活不刷新空闲退出计时器（含带 ASGI `root_path` 的部署），避免打开的空闲标签页阻止 `server.idle_shutdown_seconds` 自动关闭。
- 前端封装：`frontend/src/api/backendHealth.ts`（`probeBackendHealth`、`startBackendHealthMonitor`、`isBackendOffline`）与 `frontend/src/api/http.ts`（`BACKEND_OFFLINE_CODE`、`isBackendOfflineError`）。网络断开或反代返回非 ChemSSH JSON 的 `502/503/504` 时，前端自动切换到“ChemSSH 服务已停止，请重新启动”提示横幅并暂停后台自动刷新报错刷屏；后端重启后自动探测恢复。

### `GET /api/system/identity`

返回当前服务的轻量身份信息。`chemssh` CLI 启动前会用此接口判断目标端口是否已由可复用的 ChemSSH 服务占用。

```json
{
  "app": "chemssh",
  "project_version": "0.2.0",
  "pid": 12345,
  "scheduler": "slurm",
  "workspace_root": "/home/user",
  "allow_outside_root": false
}
```

启动复用规则：

- 端口未占用：正常启动新服务。
- 端口占用且 `/api/system/identity` 返回 `app="chemssh"`：默认仅当 `workspace_root` 与当前配置一致时复用已有服务。
- 端口占用但不是 ChemSSH，或无法读取身份信息：启动失败并报告端口占用。

CLI 参数：

- `--reuse-existing auto`：默认值，复用同工作区的已有 ChemSSH 服务。
- `--reuse-existing never`：不复用已有服务；端口已占用时直接失败。
- `--reuse-existing any-chemssh`：复用该端口上的任意 ChemSSH 服务，即使工作区不同。
- `--check-port`：只检测目标端口并退出，不启动服务。标准输出为一行 JSON，包含 `status`（`available`、`reusable`、`occupied` 或 `error`）、`in_use`、`reusable`、规范化的请求工作区 `workspace_root`，以及可选的 `existing_workspace_root` 和 `detail`。端口空闲或可复用时退出码为 `0`；端口不可复用或检测失败时为 `1`。参数或配置无效时可能只在标准错误输出报错。探测结果不是端口预留，复用前仍应核验服务身份与工作区。

## 文件管理

文件路径必须在 `workspace.root` 内。后端会解析绝对路径并阻止越界访问。

### `GET /api/files/list?path=/workspace/project`

列出目录内容。省略 `path` 时列出工作区根目录。

前端封装：`listFiles(path, { refresh })` 位于 `frontend/src/api/files.ts`，会通过 `cachedGet()` 对相同目录做 1 秒 GET 缓存和并发去重；手动刷新、外部同步或冲突预检应传 `refresh: true` 绕过该目录缓存。`writeFile()`、`deletePath()`、`renamePath()`、`movePaths()`、`copyPaths()`、`makeDirectory()` 和 `uploadFile()` 成功后会清理请求缓存，避免文件变更后目录列表继续使用旧数据。

响应：

```json
{
  "path": "/workspace/project",
  "parent": "/workspace",
  "items": [
    {
      "name": "mol.xyz",
      "path": "/workspace/project/mol.xyz",
      "type": "file",
      "size": 128,
      "mtime": "2026-05-25T10:00:00",
      "extension": ".xyz",
      "preview_type": "structure",
      "format": "xyz",
      "is_symlink": false,
      "link_target": null,
      "link_broken": false
    }
  ]
}
```

符号链接字段：

- `is_symlink`：该条目本身是符号链接。前端在图标右下角显示链接徽标，`title` 展示 `link_target`。
- `link_target`：`os.readlink()` 读到的原始目标字符串。目标无法解析或超出当前工作区允许范围时返回 `null`。
- `link_broken`：目标不存在（`stat()` 失败但 `lstat()` 成功）。这类条目不再被列表跳过，`size` 为 `null`、`type` 记为 `file`，前端用红色徽标和「链接目标不存在」提示。
- 指向目录的链接仍按目录列出（`type` 为 `directory`）；进入时仍检查目标是否在允许范围内。`workspace.allow_outside_root` 默认关闭；显式开启会解除工作区根目录限制，只适用于确实需要访问工作区外路径的部署。

### `POST /api/files/versions`

前端通过 `frontend/src/api/files.ts` 的 `readFileVersions(paths)` 批量查询预览文件元数据。请求为 `{"paths":["/workspace/input.inp","/workspace/missing"]}`，每次 1–128 项。响应按请求路径去重，例如 `{"/workspace/input.inp":{"mtime":"2026-01-01T00:00:00.123456+00:00","size":123},"/workspace/missing":null}`。后端逐项使用 `WorkspaceSecurity` 解析路径，不读取文件内容、不扫描父目录。文件大小单位为字节，目录仅返回自身修改时间、`size` 为 `null`；不可访问、已删除或越界的项返回 `null`，其余项仍可比较。

工作台所有预览标签和画板预览窗口共用 10 秒定时器，按路径合批，上一轮未完成时跳过本轮。比较已加载版本的 `mtime` 和 `size`；发现变化只显示「文件已更新 / 重新加载」，不抢焦点、不覆盖内容。不可用项或请求失败保留原状态，后续继续检测。红点只代表未保存编辑，手动重载前需确认丢弃这些编辑。

### `GET /api/files/read?path=/workspace/project/input.inp&force=false`

读取文本预览。默认大小上限由 `workspace.max_read_size_mb` 控制。遇到大文件时返回 `FILE_TOO_LARGE`，用户确认后前端可用 `force=true` 重试。

### `GET /api/files/image?path=/workspace/project/plot.svg&force=false`

读取图片预览原始字节，响应为对应 `image/*` 媒体类型，并设置 `Cache-Control: no-store`、下载 disposition、`nosniff` 与沙箱 CSP。支持 PNG/APNG、JPEG/JFIF、GIF、WebP、AVIF、BMP、ICO、SVG、TIFF。TIFF 在服务端解码并转为 PNG（限制 32 MP）；其他格式由浏览器解码。受 `workspace.max_read_size_mb` 限制，超限返回 `IMAGE_TOO_LARGE`；只有用户确认后才应使用 `force=true`。SVG 以 Blob URL 和受限响应头呈现，不以内联 HTML 插入页面。

### `POST /api/files/write`

保存文本文件。

```json
{
  "path": "/workspace/project/input.inp",
  "content": "...",
  "create_new": false,
  "encoding": "utf-8"
}
```

`create_new` 默认为 `false`；新建文件时应传 `true`，目标已存在则返回 `PATH_EXISTS`（409），绝不覆盖。文本默认按 `utf-8` 保存；若预览返回 `latin-1`，编辑器可原样传入 `encoding: "latin-1"`，遇到不可编码字符返回 `INVALID_FILE_ENCODING` 并保留原文件。完整写入暂存文件后才原子发布。 若现有文件拥有多个硬链接，返回 HTTP 409 / `HARD_LINKED_FILE`，须另存为新文件。

预览面板的文本编辑器使用 Monaco：进入编辑模式后工具栏保存按钮与 `Ctrl/Cmd+S` 走同一个保存事件（`FilePreview` 的 `save`），快捷键在 Monaco 内部注册并拦截，不会触发浏览器“保存网页”；未进入编辑模式或内容未修改时快捷键不执行保存。

### 压缩与解压

后端用 `crates/chemssh-server/src/services/archive_service.rs` 生成压缩命令计划并处理解压；`file_service.rs` 负责校验路径及隔离暂存。压缩工具能力由 `scheduler::command_exists` 探测（`tar` / `zstd` / `gzip` / `xz` / `zip` / `unzip` / `7z`，Windows 上同时识别 `PATHEXT` 扩展），只有探测到的工具才会出现在压缩菜单里。

- `GET /api/files/archive-tools`：`formats` 列出可使用的压缩格式，工具布尔值表示对应命令是否安装（`seven_zip` 对应 `7z`）。`extract_suffixes` 单独列出当前后端能安全解压的后缀（含前导点），不依赖压缩命令是否安装。
- `POST /api/files/compress`：`{"paths":[...],"target_directory":"/workspace/project","format":"tar.zst"}`。所有路径必须是当前目录的直接子项；只选单个文件或文件夹时，压缩包以原始名称加格式后缀命名（如 `notes.txt.tar.zst`、`data.zip`）；选中多个时使用 `archive.<format>`。已存在时依次追加 `_new`（`notes.txt_new.tar.zst`、`archive_new.zip`……），绝不覆盖。`tar.zst` 走两步：先 `tar -cf` 生成临时 tar（`.chemssh-archive-<token>.tar`），再 `zstd -1 -f` 压缩，最后删除临时文件；`-1` 是最低压缩档。`tar.gz` / `tar.xz` / `tar` 各用一条 `tar` 命令；`zip` 用 `zip -r`，`7z` 用 `7z a -y`。
- 压缩工具在目标目录内的私有临时子目录生成归档；命令全部成功后才以不覆盖的原子操作发布。优先用硬链接发布；文件系统不支持硬链接时，回退到同目录的不覆盖原子重命名。若最终文件名在执行期间被占用，返回 `PATH_EXISTS`（409）；如果硬链接和排他重命名均不可用，返回 `ARCHIVE_PUBLISH_UNSUPPORTED`（500），不以可能覆盖目标的方式发布。失败时清理临时文件。传给归档命令的选择项统一加 `./` 前缀，避免 `-` 开头的名称被 zip/7z 等工具当作选项。外部归档命令超时返回 `ARCHIVE_TIMEOUT`（504），POSIX 上同时终止该命令所在的进程组。
- `POST /api/files/extract`：`{"path":"/workspace/project/archive.tar.zst","target_directory":"/workspace/project"}`。支持 ZIP、TAR 及其 gzip/XZ/Zstandard 变体、单流 `.gz`/`.xz`/`.zst` 和本机已检测到 `7z` 工具时的 `.7z`。单流仅生成一个去掉压缩后缀的文件。仅接受普通归档文件，不跟随最终符号链接；归档成员仅允许相对路径下的普通文件或目录，拒绝绝对路径、`..`、链接及特殊文件。每个归档最多 100,000 项、展开总量最多 10 GiB、路径深度最多 64。内容在隔离目录中全部校验后才发布；遇到同名目标返回 `PATH_EXISTS`（409），不覆盖已有文件。不支持的格式返回 `ARCHIVE_FORMAT_UNAVAILABLE`。`target_directory` 省略时解压到压缩包所在目录。

执行失败返回 `ARCHIVE_FAILED`，正文带上命令与该命令 stderr 的前 500 字节；超时上限 600 秒（`ARCHIVE_TIMEOUT`）。命令一律以 argv 形式执行，不经过 shell，因此文件名里的空格和符号不会被解释。

前端封装：`getArchiveTools()`、`compressPaths(paths, targetDirectory, format)`、`extractArchive(path, targetDirectory)`；`canExtractName(name, tools)` 根据响应的 `extract_suffixes` 判断是否可解压。解压可用后缀独立于本机压缩命令，`extract_suffixes` 不含 `.7z` 表示当前系统未检测到 `7z` 工具。

### `POST /api/files/mkdir`

新建目录。

```json
{
  "path": "/workspace/project",
  "name": "new_case"
}
```

### `POST /api/files/upload`

上传文件，使用 multipart 表单：

- `path`: 目标目录。
- `file`: 上传文件。
- `relative_path`: 可选，上传到目标目录下的相对路径。用于文件夹上传，例如 `case/A/input.inp`。后端会逐段校验路径并自动创建父目录，路径仍必须留在工作区内。
- `overwrite`: 可选，字符串 `true` 或 `false`，默认 `false`。目标已存在（包括上传期间才出现）时，不覆盖并返回 HTTP 409 / `PATH_EXISTS`。仅在明确确认覆盖一个目标文件时发送 `true`；一次请求不允许批量授权覆盖。多硬链接文件不支持原地替换，返回 `HARD_LINKED_FILE`，请使用新路径。

至少提供一个文件；指定 `relative_path` 时仅允许一个文件。多个文件的目标不能重名（包括大小写冲突）或互为父子路径。所有文件先完整写入目标所在文件系统的临时文件再发布，不直接截断旧目标。

前端封装：`uploadFile(path, file, { relativePath, overwrite, onProgress })`。文件夹上传由 `Workspace.vue` 在上传前检查当前目录顶层重名项，并按用户选择逐文件调用该接口：

- 上传前会先规范化 `relative_path`：路径段中的空白字符自动替换为 `_`，然后按后端规则预检每个路径段是否只含字母、数字、点、下划线和短横线。不合规项目会在开始传输前跳过并提示，不等待后端上传失败。
- 前端通过 `GET /api/system/info` 获取 `max_upload_size_mb`，并在上传前预检；超出限制时弹出确认对话框，用户选择继续则上传并沿用后端 413 兜底；用户选择取消则跳过该批。
- `overwrite`：同名文件写入覆盖；同名目录只合并目录树，内部仅覆盖实际上传且同名的文件，远程额外文件保留。
- `skip`：跳过该顶层冲突项。
- `suffix`：把冲突顶层文件或文件夹自动改名为 `.new` 后缀，例如 `A` -> `A.new`。
- `cancel`：取消本批上传。

### `GET /api/files/download?path=/workspace/project/result.out`

下载单个文件。路径必须指向文件，目录会返回 `NOT_A_FILE`。

### `POST /api/files/download-archive`

将多个文件或目录打包为 `chemssh-selection.zip`。工具栏“下载”使用此接口。

```json
{
  "paths": [
    "/workspace/project/result.out",
    "/workspace/project/case_dir"
  ]
}
```

### `GET /api/files/download-selection?path=/a&path=/b`

拖拽下载专用 GET 接口。单个普通文件会直接返回文件；多个路径或目录会返回 zip。文件管理器拖到浏览器外部时会把该接口写入 `text/uri-list`，浏览器打开该 URL 即可下载。

### `DELETE /api/files/delete?path=/workspace/project/old.log`

删除文件或目录。仅当 `workspace.allow_delete=true` 可用；后端会通过 `WorkspaceSecurity` 校验路径必须位于工作区内。

### `POST /api/files/rename`

重命名文件或目录。

```json
{
  "old_path": "/workspace/project/a.xyz",
  "new_path": "/workspace/project/b.xyz"
}
```

### `POST /api/files/move`

把一个或多个文件/目录移动到目标目录。后端会先校验所有路径仍在工作区内、目标必须是已存在目录、不能移动工作区根目录、不能把目录移动到自身或子目录内。默认 `paths` 模式下目标目录已有同名项会返回 `PATH_EXISTS`；前端拖拽移动会先检查目标目录，同名时弹出和上传一致的冲突处理：覆盖、跳过、添加 `.new` 后缀或取消。

兼容的简单请求：

```json
{
  "paths": [
    "/workspace/project/a.xyz",
    "/workspace/project/case_dir"
  ],
  "target_directory": "/workspace/project/done"
}
```

需要表达冲突处理时使用 `items`。`target_name` 省略时使用源文件名；`overwrite=true` 允许覆盖同名文件，或把同名目录递归合并，源目录中同名文件覆盖目标文件，目标目录里额外文件保留。后缀模式由前端生成唯一 `target_name`，例如 `a.xyz.new`。

```json
{
  "target_directory": "/workspace/project/done",
  "items": [
    {
      "path": "/workspace/project/a.xyz",
      "overwrite": true
    },
    {
      "path": "/workspace/project/case_dir",
      "target_name": "case_dir.new"
    }
  ]
}
```

响应：

```json
{
  "success": true,
  "path": "/workspace/project/done",
  "message": "Paths moved"
}
```

批量移动按确切目标路径执行，同名链接按链接本身处理。操作失败时按逆序恢复已移动项目和被替换的目标。若文件系统错误或并发改动妨碍恢复，返回 `MOVE_ROLLBACK_FAILED`（500），并在有备份时给出保留备份的目录。源和目标重叠的批次会在执行前返回 `MOVE_PATH_OVERLAP`（409）。其它常见错误码包括 `PATH_NOT_FOUND`、`DIRECTORY_NOT_FOUND`、`PATH_EXISTS`、`MOVE_INTO_SELF`、`MOVE_TYPE_CONFLICT` 和 `MOVE_FAILED`。失败响应使用统一的 `{ "error": { "code": "...", "message": "..." } }` 格式。

跨文件系统移动遇到符号链接、特殊文件或跨入其他文件系统的子目录时拒绝执行，避免在提交移动时丢失源内容。

### `POST /api/files/copy`

把一个或多个文件/目录复制到目标目录。请求体和 `POST /api/files/move` 保持一致，支持 `paths` 简单模式和 `items` 冲突处理模式。复制目录时如果 `overwrite=true` 且目标已有同名目录，后端会递归合并目录树：源目录中的同名文件覆盖目标文件，目标目录里的额外文件保留。复制不会删除源项目。

```json
{
  "target_directory": "/workspace/project/done",
  "items": [
    {
      "path": "/workspace/project/a.xyz",
      "overwrite": true
    },
    {
      "path": "/workspace/project/case_dir",
      "target_name": "case_dir.new"
    }
  ]
}
```

响应：

```json
{
  "success": true,
  "path": "/workspace/project/done",
  "message": "Paths copied"
}
```

常见错误码包括 `PATH_NOT_FOUND`、`DIRECTORY_NOT_FOUND`、`PATH_EXISTS`、`COPY_INTO_SELF`、`COPY_SAME_PATH`、`COPY_TYPE_CONFLICT`、`COPY_WORKSPACE_ROOT` 和 `COPY_FAILED`。前端封装：`copyPaths(paths, targetDirectory, entries)`，定义在 `frontend/src/api/files.ts`。

同目录复制时选择“添加 `.new` 后缀”，文件或目录会生成同级副本；若 `.new` 名称已存在，则继续追加 `.new`，不覆盖已有项目。直接覆盖源项目自身仍返回 `COPY_SAME_PATH`。`copyPaths()` 与 `movePaths()` 接收的前端条目字段为 `targetName`，发送请求时必须转换为后端的 `items[].target_name`，不能直接序列化前端条目。

### `GET /api/files/tail?path=/workspace/project/slurm-123.out&lines=300`

读取日志类文件末尾 N 行，适合 `.log`、`.out`、`slurm-*.out`、`OUTCAR`、`OSZICAR` 等。

工作台与画板通过 `isTailCandidate()` 跳过图片，避免把 BMP 等二进制数据当作超长文本渲染。`LogViewer` 也会过滤历史布局中的图片路径。旧客户端直接请求图片的 Tail 时，后端在读取前返回 HTTP 415（`IMAGE_NOT_TAILABLE`）。双击图片仍通过 `readImage()` 打开预览。

前端封装：`frontend/src/api/files.ts`。

## Launcher 本地文件联动

当 ChemSSH 通过支持本地 bridge 的 Launcher 同源代理打开时，前端会调用 `frontend/src/api/launcherBridge.ts` 中的 `loadLauncherBridgeCapabilities()` 发现能力。该请求访问 `GET /api/chemssh-bridge/capabilities`；如果接口不存在、返回 404/503、网络失败，或响应中 `enabled !== true`，前端静默降级，文件管理器行为与直接访问 ChemSSH 时一致。

能力响应由 Launcher 提供，形如：

```json
{
  "enabled": true,
  "version": 1,
  "workspace_root": "/home/user/project",
  "features": {
    "system_icons": true,
    "open_default": true,
    "open_text": true,
    "open_sync_events": true
  },
  "endpoints": {
    "icon": "/api/file-icon",
    "open": "/api/chemssh-bridge/open",
    "open_text": "/api/chemssh-bridge/open-text",
    "sync_events": "/api/chemssh-bridge/open-sync-events"
  }
}
```

前端只使用能力声明中的端点，不保存 Launcher 的本地缓存路径，不传 profile id、SFTP session id、密码或 host key 参数。`FileOpenActions.vue` 通过 `canLauncherOpenItem()` 检查对应能力、端点和 `/api/system/info` 的工作区范围。打开根目录外的文件时，Launcher 从当前服务的 `/api/system/identity` 核实 `allow_outside_root`，仅显式为 `true` 时允许工作区外的绝对路径。旧服务缺少此字段时仍限制在 `workspace_root` 内。打开请求本身不能指定权限。

### 系统文件图标

`FileTree.vue` 接收可选 `systemIconProvider`。当 `enabled === true`、`features.system_icons === true` 且 `endpoints.icon` 存在时，文件列表优先渲染 `GET /api/file-icon?name=<name>&is_dir=0|1&size=16` 返回的系统图标。目录使用 `name=folder`，文件使用 `item.name`。图标加载失败时按“目录/扩展名/size”缓存失败结果，并回退到原有 Element Plus 图标；失败不会弹消息，也不会改变双击文件预览行为。

### 本地打开

工作台文件管理器和画板文件管理器在右键普通文件时，根据能力在“复制路径”和“提交队列”之前显示：

- 「打开」通过 `openWithLocalApp()` 调用 `POST /api/chemssh-bridge/open`，请求体 `{ "path": "/workspace/project/input.inp" }`，用本地默认关联程序打开。
- 「用记事本打开」通过 `openWithNotepad()` 调用 `POST /api/chemssh-bridge/open-text`，请求体相同，Windows 使用记事本，其他平台使用文本编辑器。

远程会话先通过 SFTP 同步到本地缓存再打开，沿用本地保存后的回传机制。本机会话直接打开文件。请求失败时显示错误，不自动切换到内置预览。目录不显示这两个动作。双击文件仍打开 ChemSSH 预览。

Launcher 成功响应示例：

```json
{
  "ok": true,
  "remote_path": "/workspace/project/input.inp",
  "local_path": "C:\\Users\\...\\ChemSSH Launcher\\sftp-open\\abcd1234\\input.inp"
}
```

`local_path` 只用于即时提示或调试，不写入 client cache 或画板 payload。

### 同步事件

当 `features.open_sync_events === true` 且 `endpoints.sync_events` 存在时，前端由 `App.vue` 统一每 1 秒轮询：

```http
GET /api/chemssh-bridge/open-sync-events?after=<lastSeq>
```

响应：

```json
{
  "events": [
    {
      "seq": 3,
      "time": "2026-06-07T13:00:00Z",
      "remote_path": "/workspace/project/input.inp",
      "local_path": "C:\\Users\\...\\input.inp",
      "status": "done",
      "error": ""
    }
  ]
}
```

前端维护 `lastSeq`，页面隐藏时暂停轮询，恢复可见后继续请求。`App.vue` 负责轮询并通过 store 广播事件；`Workspace.vue` 与 `CanvasBoard.vue` 只消费这些广播结果并做局部刷新。`status="done"` 时取 `parentDirectory(remote_path)`：工作台只在该目录等于当前目录时刷新当前列表，画板复用 `refreshFileManagersForDirectories(paths)` 刷新所有打开了该目录的文件管理窗口。`status="error"` 只弹同步失败提示，不刷新列表，避免把错误同步状态误导为远程文件已更新。

## 结构预览

### 工作区与画板：OUTCAR 振动频率与电子结构等值面

工作区共用预览组件及画板预览窗口使用文件项的 `preview_type`、`format`，手动输入路径时由 `frontend/src/api/fileTypes.ts` 兜底。双击 OUTCAR 仍默认显示原结构，点击模式切换「频率」；常见电荷网格和 Cube 默认显示等值面。「文件预览」返回原结构或文本。未保存草稿仍遵循原有保护。两种科学视图都支持拖放、10 秒版本探测和手动重载，不会修改源文件。

两个接口均使用工作区路径校验、结构预览开关和大小限制，`Cache-Control: no-store`。前端通过 `frontend/src/api/structures.ts` 调用，传入 `{signal}` 支持取消；收到 413 `STRUCTURE_FILE_TOO_LARGE` 需用户确认后才可用 `force=true` 重试。强制加载不会解除原子、向量、网格等限制。

- `GET /api/structures/frequencies?path=OUTCAR&force=false`，调用 `readFrequencyPreview(path, force, {signal})`。JSON 为 `{symbols: string[], cell: number[][] | null, modes: [{index, imaginary, thz, cm, mev, positions?, vectors?}]}`。读取最后一组从 1 开始编号的 `f =` / `f/i=` 数据；`cm` 单位 cm⁻¹，虚频由 `imaginary` 指示而非负号。无频率时 `modes` 为空，缺少完整位移时只显示数值。最多 3 万模式、30 万行位移。默认选中首个虚频，可仅看虚频。播放以最大原子位移归一化并按用户指定的 Å 振幅往复演示，不是按物理时间进行动力学模拟。
- `GET /api/structures/volume?path=CHGCAR_diff&force=false`，调用 `readVolumePreview(path, force, {signal})`。返回 `application/octet-stream`：4 字节小端无符号 JSON 字节数、UTF-8 JSON、按 `shape` 排列的 Float32LE 标量（Z 最快）。包装器返回 `{metadata, values}`。元数据为 `{format, periodic, source_shape, shape, axes, origin, cell, symbols, positions, min, max}`；坐标单位 Å，采样点位置为 `origin + Σ axes[d][i_d] * cell[d]`，支持非正交轴。`min/max` 为采样范围。每轴最多采样 112 点，VASP 额外复制首面到周期末端。源网格上限 1.28 亿点、单轴 65536。Web Worker 按正负阈值分别提取 Marching Cubes 网格，每面最多 40 万三角形，橙正蓝负，可调不透明度。

VASP 读取第一个标量场，不解析后续增广占据或自旋通道。`vasp-density` 包括 CHG、CHGCAR、CHGDIFF、CHGCAR_diff、PARCHG、AECCAR 等，按 VASP 约定除以晶胞体积得到 e/Å³；差分密度应提供已作差的网格，界面不自动对多个文件作差。`vasp-elf`（ELFCAR）和 `vasp-potential`（LOCPOT，eV）保留原值。`.cube`/`.cub`（`cube`）支持单场、标准 X 外层 Z 内层顺序，正轴计数按 Bohr、负轴计数按 Å 转换坐标，标量保留文件原单位。多轨道请先导出单轨道。采样仅供预览，不用于定量积分。

### `GET /api/structures/ase/preview?path=/workspace/project/mol.xyz&force=false`

读取结构摘要和初始帧。大文件会返回 `STRUCTURE_FILE_TOO_LARGE`，用户确认后前端可用 `force=true` 重试；对于 `O(1)` 原生索引格式（`flashtraj` `.ftraj/`、`traj`、`db`），后端不触发 `viewer.max_file_size_mb` 全文件大小拦截，并使用独立的 `viewer.ase.max_indexed_frames`（默认 `10_000_000`）替代扫描类格式上限 `viewer.ase.max_frames`（默认 `2_000`）。`XDATCAR` 预览可先返回尾部快速解析出的最后一帧，此时 `scan_completed=false` 表示后端尚未建立完整随机访问索引；后续 `/frame`、`/frames.bin` 和 XDATCAR 的 `/frames.stream` 会要求完整 summary 并按需重扫建立索引。普通固定步长 XYZ 的 `/frames.stream` 可复用快速 summary，先按稳定帧跨度推送二进制块，避免最后一帧已显示但缓存进度延迟启动。不能确认固定帧跨度的快速 XYZ 摘要，以及没有完整索引的 EXTXYZ 摘要，会在 SSE 推送前补全扫描，避免把估算帧数误当成已完成的精确帧数。

响应除基本摘要字段外，还包含：
- `has_global_metrics: bool`：为 `true` 时表示后端支持通过 `GET /api/structures/ase/metrics` 低成本拉取整条轨迹的降采样 `energy`/`fmax` 曲线（当前覆盖 `flashtraj`、SQLite `db`、快速解析的 `vasp-out` 以及已驻留内存的小轨迹）。
- `preferred_chunk_frames: int | null`：可选的推荐分块帧数提示（如 `.ftraj/` 对齐底层 `chunk_frames` 约数，避免跨块重复解压）。

对于目录型轨迹包 `.ftraj/`（含合法 `header.bin` 魔数 `FTRAJ001` 与 `chunks.idx`）：
- `GET /api/files/list` 返回 `type="directory"`、`extension=".ftraj"`、`preview_type="structure"`、`format="flashtraj"`，并汇总目录顶层文件总大小到 `size`。
- 工作台与无边画板文件管理器双击 `.ftraj/` 会直接打开结构预览，右键菜单额外提供「浏览目录内容 / Open as Folder」以进入内部文件排查；结构预览器下载原文件时自动走 `/api/files/download-selection` 打包为 zip。
- 后端惰性导入可选依赖 `flashtraj`（启动不导入）；未安装时返回 `501 FLASHTRAJ_UNAVAILABLE`。

### `GET /api/structures/ase/metrics?path=/workspace/project/md.ftraj&points=512&force=false`

返回整条轨迹的标量降采样曲线与全局极值元数据，彻底解耦全轨迹能量/受力演化曲线与 3D 坐标按需加载。

- **查询参数**：`path`（必填）、`format`（可选）、`force`（默认 `false`）、`points`（默认 `512`，范围 `16–4096`）。
- **降采样语义**：按 `buckets = max(1, points // 2)` 分桶保留每桶局部最小值与最大值帧，固定保留首末有限帧与全局 `min_frame`/`max_frame`，去重并按帧号升序返回。
- **响应（`AseMetricsResponse`）**：

```json
{
  "path": "/workspace/project/md.ftraj",
  "format": "flashtraj",
  "n_frames": 100000,
  "available": true,
  "sampled": true,
  "energy": {
    "indices": [0, 3210, 6000, 99999],
    "values": [-10.0, -25.5, -18.0, -12.0],
    "min_frame": 3210,
    "min_value": -25.5,
    "max_frame": 0,
    "max_value": -10.0
  },
  "fmax": null
}
```

对于不支持快速列式读取的格式（如冷启动的 `.xyz`/`.traj`），返回 `available=false`（HTTP `200`）而不触发慢速全扫，前端自动回退为基于已缓存帧的曲线。前端封装：`frontend/src/api/structures.ts` 的 `readStructureMetrics()` / `readAseMetrics()`。

响应包含 `warnings: string[]`，用于提示可预览但可能不完整或不适合作为结构源的情况。当前已定义：

- `vasp_outcar_md_may_lack_structure`：检测到 `OUTCAR` 属于 VASP MD 任务（`IBRION = 0`）。VASP MD 轨迹通常应优先读取 `XDATCAR`；当前 `OUTCAR` 可能不包含结构轨迹信息，导致 ASE/快速解析器解析失败或只拿到有限结构块。结构预览器应在画布下方或解析失败提示附近显示红色警告，并建议用户改看 `XDATCAR`。
- `vasp_outcar_constraints_missing` / `vasp_outcar_constraints_unreadable`：`OUTCAR` 自身不包含固定原子约束。解析器会与 ASE 一致，按同目录 `CONTCAR`、`POSCAR` 的顺序读取固定原子信息，用于 `fixed_indices` 和排除固定原子后的 `fmax`；如果没有这些文件或读取失败，结构预览器应提示当前 `Fmax` 为全部原子的 `Fmax`。
- `XDATCAR` 自身同样不包含固定原子约束。后端快速解析器会按同目录 `CONTCAR`、`POSCAR` 的顺序读取 Selective Dynamics，并把固定原子写入每帧 `fixed_indices` 和二进制块 `fixed_mask`；缺失或不可读时沿用上述固定信息 warning。

### 工作台自动预览

工作台右侧预览面板头部的设置按钮（全屏按钮左侧）可启用“切换目录时自动打开”。目录来源支持绑定文件管理器、跟随前台终端或绑定指定终端；终端 cwd 取自 `TerminalPanel` 的 `binding-summary-change` 上报，只查询工作区内的目录。切换目录后按 `filenames` 顺序查找文件名完全匹配（区分大小写）的文件，找到第一个就复用双击文件的预览流程；都找不到时保持当前预览不变。自动打开遇到超大文件时不会弹出确认框，直接跳过。设置保存在 `chemssh.preferences.v1` 的 `preview.autoOpen` 中，并按工作区作用域持久化。

### `GET /api/structures/ase/frame?path=/workspace/project/mol.xyz&index=0&force=false`

按索引读取单帧结构。

### `GET /api/structures/ase/frames.bin?path=/workspace/project/traj.xyz&start=0&count=32&force=false`

读取轨迹二进制帧块。`count` 是请求上限，不保证返回这么多帧；调用方必须使用 CWB1 header 的 `start` / `count` 推进，不能按请求 count 跳到下一块。JSON `/ase/frames` 同样以响应的 `count` 和 `frames` 为准。

`viewer.ase.max_chunk_size_mb` 默认 8，允许 1–64 MiB；与 `binary_chunk_frames`（默认 32，用于单次 `/frames.bin` 与兼容 SSE `/frames.stream`）或 `stream_chunk_frames`（默认 256，允许 1–512，用于原生二进制流 `/frames.bin-stream`）一起限制块大小。固定拓扑使用摘要原子数估算，可变拓扑或未知摘要使用 `max_atoms` 保守估算；`/frames.bin` 与 `/frames.stream` 二进制按每原子 32 字节、`/frames.bin-stream` 按每原子 18 字节（省略全零 `tags`/`fixed_mask` 后固定拓扑仅约 12 B/atom）、JSON 按每原子 256 字节、每帧另加 256 字节计算。至少允许一帧，因此单帧可能超过该预算；这不是进程 RSS 或响应长度的硬上限，原子数限制仍有效。

内置结构接口及队列 VASP 统计最多同时处理两个普通请求，另有两个独立的流式名额（`/frames.stream` 与 `/frames.bin-stream` 共用），名额保持至响应发送结束；慢流不会占用普通读取名额。该限制不覆盖插件自定义接口，也不跨后端进程共享。

`preview.transport` 在多帧轨迹且启用 `prefer_binary` 时返回 `binary-available`；前端据此决定是否预加载二进制帧块。拓扑稳定的轨迹走固定步长 `CWB1` 子格式，拓扑不稳定（每帧原子数或元素顺序不同）的轨迹走 `variable-atoms-v1` 子格式。

二进制信封固定为：`b"CWB1"` + `<I` header 长度 + UTF-8 JSON header + 4 字节对齐 padding + 各 typed array。Header 的 `arrays` 字典记录每个数组的 `offset`、`byte_length` 和 `shape`。`dtype` 为 `float32-le`，`int_dtype` 为 `int32-le`。

固定拓扑（`topology_stable=true`，无 `frame_encoding`）header 关键字段：

```json
{
  "n_atoms": 128,
  "topology_stable": true,
  "symbols": ["H", "O"],
  "numbers": [1, 8],
  "pbc": [true, true, false],
  "arrays": {
    "positions": { "shape": [count, n_atoms, 3] },
    "cells": { "shape": [count, 3, 3] },
    "tags": { "shape": [count, n_atoms] },
    "fixed_mask": { "shape": [count, n_atoms] },
    "energy": { "shape": [count] },
    "fmax": { "shape": [count] }
  },
  "nan_means_null": ["energy", "fmax"]
}
```

其中 `tags` 与 `fixed_mask` 为可选数组：当该块内全为 0 或无固定原子约束时，后端会省略对应字段以减少 ~30% 传输载荷与内存占用；前端解析器在缺省时将其保留为 `null`（`MoleculeViewer` 的 dense `TrajectoryStore` 也仅在首次收到非空块时按需分配 `tags`/`fixedMask`）。

可变拓扑（`topology_stable=false`）header 增加 `frame_encoding` 标记，并把逐帧原子数据按帧拼接：

```json
{
  "n_atoms": 0,
  "topology_stable": false,
  "frame_encoding": "variable-atoms-v1",
  "symbols": [],
  "numbers": [],
  "pbc": [false, false, false],
  "arrays": {
    "frame_atom_counts": { "shape": [count] },
    "positions": { "shape": [total_atoms, 3] },
    "numbers": { "shape": [total_atoms] },
    "tags": { "shape": [total_atoms] },
    "fixed_mask": { "shape": [total_atoms] },
    "cells": { "shape": [count, 3, 3] },
    "pbc": { "shape": [count, 3] },
    "energy": { "shape": [count] },
    "fmax": { "shape": [count] }
  },
  "nan_means_null": ["energy", "fmax"]
}
```

`frame_atom_counts` 为 `int32-le`，长度等于 `count`。第 `i` 帧在拼接数组中的原子偏移为前 `i` 个 `frame_atom_counts` 的前缀和；`positions`/`numbers`/`tags`/`fixed_mask` 按帧顺序拼接。可变拓扑块额外带逐帧 `pbc`（`uint8`，0/1），因为 `.db`/`.traj` 等格式每帧 pbc 可能不同。`symbols` 在块级别为空数组，前端通过 `numbers` 推导每帧元素符号。

前端封装：`frontend/src/api/structures.ts` 的 `readStructureFrameChunk()` 解析二进制信封；需要从任意二进制块取单帧时使用 `frameFromStructureChunk(chunk, localIndex)`，它同时兼容固定拓扑块和 `variable-atoms-v1` 可变拓扑块。只有调用方已确认块级 `frame_encoding === "variable-atoms-v1"` 时才直接使用 `frameFromVariableStructureChunk(chunk, localIndex)`。新增模块不要自行解析 `CWB1` 信封，统一使用这些封装。

支持格式由 `crates/chemssh-server/src/file_types.rs` 与 `strucio-core` / 内置 FlashTraj 读取能力共同决定。当前常见格式包括 `flashtraj`（`.ftraj/` 目录）、`xyz`、`extxyz`、`traj`、`pdb`、`mol`、`sdf`、`cif`、`xsd`、`xtd`、`arc`、`db`，并强制识别 `POSCAR`、`CONTCAR`、`XDATCAR`、`OUTCAR` 等 VASP 文件名。

XSD 周期结构会优先走后端快速解析器。解析器读取 `Atom3d XYZ` 作为分数坐标、`SpaceGroup` 的 `AVector`/`BVector`/`CVector` 作为晶胞，并把 `Atom3d RestrictedProperties="FractionalXYZ"` 或 `CompleteRestriction`/`Restriction` 的 `RestrictsObjects=... RestrictsProperties="FractionalXYZ"` 转换为 `frame.fixed_indices`。`RestrictsObjects` 中的 `count+start`（如 `3+6`）表示从 `start` 开始的 `count` 个连续对象 ID；`RestrictsProperties` 与展开后的 ID 按位置一一对应，也兼容单个属性覆盖整条 restriction。当前结构协议只表达整原子固定，不表达单轴固定。

前端封装：`frontend/src/api/structures.ts`。

结构预览器下载菜单支持：

- 原格式：通过 `/api/files/download` 下载当前文件。
- 当前帧 XYZ：从当前显示帧生成 XYZ/extxyz；有固定原子时写入 `fixed:I:1` 列。
- 当前帧 XSD：从当前显示帧生成 Materials Studio XSD，保留 `RestrictedBy`、`RestrictedProperties="FractionalXYZ"` 和 `CompleteRestriction` 固定信息。
- 整个轨迹 XYZ / Arc：仅轨迹文件显示，逐帧读取和格式化，不收集全部帧。浏览器支持 `showSaveFilePicker` 时直接写文件流；否则只允许最多 64 MiB 的编码后 Blob 缓冲，超限明确提示改用原文件下载或支持文件流的浏览器。读取失败或取消会中止导出，不跳过失败帧生成不完整轨迹；切换结构或关闭窗口会取消当前导出。

`frontend/src/api/structures.ts` 也提供通用 `StructureSource` 版本的读取函数。ASE 是默认数据源：

```json
{
  "id": "ase",
  "parser": "ase",
  "apiBase": "/api/structures/ase"
}
```

插件如果提供兼容结构接口，可以注册自己的 `StructureSource`，并复用现有预览窗口和 `MoleculeViewer`。兼容接口包括：

- `GET {apiBase}/preview`
- `GET {apiBase}/frame`
- `GET {apiBase}/frames`
- `GET {apiBase}/frames.bin`
- `GET {apiBase}/frames.bin-stream`（可选，原生二进制流，缺失时前端回退到 `frames.stream`）
- `GET {apiBase}/frames.stream`

`frames.bin` 继续使用 `application/vnd.chemssh.structure+bin`（不再由全局 Brotli middleware 无差别缓冲压缩）：默认 `codec=raw` 零压缩直出以节省不可压缩 float32 的 CPU 与延迟；`codec=qdelta16` 响应固定带 `Vary: Accept-Encoding`，并在客户端接受 `br` 且服务端开启 Brotli 时由端点直接 Brotli 压缩（输出 `Content-Encoding: br`）。前端按需分块封装 `readStructureFrameChunk(..., options)` 支持可选 `codec?: 'raw' | 'qdelta16'`，内置查看器在弱网/压缩档且 `count > 1` 的固定拓扑按需拉取中会自动请求 `codec=qdelta16`。

### `GET /api/structures/ase/frames.bin-stream?path=/workspace/project/traj.ftraj&chunk=256&force=false`

原生二进制长连接流式端点，前端全量预取优先使用此接口，以消除 SSE 的 Base64 编码、对不可压缩 float32 流的 Brotli-1 CPU 开销以及前端 `atob()` 解码瓶颈。

- **Content-Type**: `application/vnd.chemssh.structure+stream`（不经过 `BrotliMiddleware`；`raw` 始终零压缩透传）
- **认证**: 标准 `fetch` 鉴权（自动附带认证头 / cookie，支持 `fetchWithAuthRetry`）
- **查询参数**:
  - `path` (必填): 工作区相对路径
  - `format` (可选): 文件格式
  - `force` (可选, 默认 `false`): 跳过大文件保护
  - `chunk` (可选, 默认 `256`, 范围 1–512): 每块请求的帧数上限，实际数量还受 `viewer.ase.stream_chunk_frames`（默认 256）与字节预算裁剪
  - `codec` (可选, 默认 `raw`): `raw` 为无损 float32；`qdelta16` 优先使用毫埃量化的帧间差分，按块回退到无损编码
  - `start` (可选, 默认 `0`, 非负整数): 从该零基帧索引开始；大于等于总帧数时不发送 `CHUNK`，直接发送 `DONE`
  - `count` (可选, 非负整数): 有界帧数上限；省略时流式发送至轨迹末尾
  - `stride` (可选, 默认 `1`, 范围 1–10000): 发送 `start, start+stride, …`，覆盖至轨迹末尾的非空范围总会包含末帧，索引严格递增且不重复
- **响应头**:
  - `Cache-Control: no-cache`
  - `X-Accel-Buffering: no`
  - `X-ChemSSH-Stream-Codec: raw|qdelta16` 与 `X-ChemSSH-Stream-Stride: <int>`：本次请求的流策略，不表示每块实际坐标编码
  - `Content-Encoding: br`（仅 `qdelta16`、客户端接受 `br` 且服务端可用 Brotli 时）；`qdelta16` 响应按 `Vary: Accept-Encoding` 区分编码。浏览器自动解压，应用仍读取 `CWS1`。

`CWS1` 二进制流线协议：
- 流开头固定发送 4 字节魔数 `b"CWS1"`。
- 随后是连续记录，每条记录为 `1 字节 type` + `<I`（4 字节小端无符号整型 `payload_len`）+ `payload_len` 字节原始载荷：
  - `type = 1` (`CHUNK`)：载荷为完整的 `CWB1` 二进制块（无 Base64）。
  - `type = 2` (`DONE`)：载荷为 UTF-8 JSON `{"n_frames": <int>}`，表示请求的帧发送完毕；省略 `count` 时为原轨迹总帧数，传入 `count` 时为本次实际发送帧数。
  - `type = 3` (`ERROR`)：载荷为 UTF-8 JSON `{"code": "<str>", "message": "<str>"}`，发送后立即结束流。

`stride > 1` 时，无论拓扑是否固定，`CWB1.arrays.frame_indices` 都是形状 `[count]` 的小端 int32 数组，保存每帧的绝对索引；不可用 `start + localIndex` 推算。`stride=1` 时省略此数组。

`qdelta16` 对至少两帧且含原子的固定拓扑块设置 `positions_encoding: "qdelta16-split-v1"`（全部差分均在 `[-32767, 32767]` 内）或 `positions_encoding: "qdelta16-split-v2"`（存在周期边界折返或大步长跳变等超出 `[-32767, 32767]` 的稀疏差分）及 `positions_scale: 1000.0`，并用以下数组替代 `arrays.positions`：
- `positions_q0`：小端 int32，形状 `[n_atoms, 3]`，第一帧坐标乘以 1000 后取整。
- `positions_qdelta_split`：uint8，形状 `[2, count - 1, n_atoms, 3]`，有符号小端 int16 帧间差分的低字节平面在前、高字节平面在后。将两平面组合并符号扩展后逐帧累加，再除以 `positions_scale` 得到 Å 坐标。
- `positions_qdelta_escapes`（仅 `qdelta16-split-v2`）：4 字节对齐的小端 int32，形状 `[n_escapes]`。当 `positions_qdelta_split` 对应槽位为保留哨兵值 `-32768`（`0x8000`）时，解码器按顺序从该表读取目标帧的精确量化整数坐标并直接替换累加器，无需依赖晶胞参数即可处理大晶胞 PBC 折返与稀疏采样跳变。

如坐标非有限、量化值超出 int32，或需要逃逸的差分占比超过 25%，整个块回退到 `positions` float32，并省略 `positions_encoding`；单帧及可变拓扑块也使用原编码。

后端采用两阶段单槽位有界预取流水线（Producer 线程解码并 CWB1 编码至多领先 1 个分块，Writer 线程负责 CWS1 封装、可选 Brotli-1 流式压缩与响应发送），并在客户端断连时通过 `CancelToken` 与通道关闭及时终止两端后台线程。当 `codec=raw`、`start=0`、`stride=1` 且待发帧数超过单块上限（多块流）时，后端对第 0 块启用小块预热（按每原子 12 字节 + 256 字节将首块裁剪至约 768 KiB，至少 1 帧且不超过正常块上限），第 1 块起恢复完整 `chunk` 上限，避免大原子数体系首块高达数 MiB 导致首包慢与探针误判。前端封装为 `frontend/src/api/structures.ts` 中的 `streamStructureFramesBinary()`（基于 `fetch` + `ReadableStream` 与增量单拷贝 `createCws1StreamParser()`），第九个参数可传 `{ start, codec, stride, onWireChunk }`；`onWireChunk` 提供每次读取的字节数及从请求开始的时间，Brotli 下该字节数为解压后大小。二进制流返回 HTTP `404`/`405` 时自动回退到 SSE `streamStructureFrames()`，保留 `start`、`stride`、`codec` 参数。

内置查看器按会话估计带宽（不依赖 hostname，适用于 SSH 端口转发）：没有估计时先用 `raw` 探测首个足够大的块，≥80 MiB/s 保持原连接；5–80 MiB/s 切换到 `qdelta16`，从首个缺失帧续传；低于 5 MiB/s 时，若实测速率 ≥256 KiB/s 且整条轨迹按 `qdelta16`（约 4:1 压缩比）预计全量下载耗时 ≤10 秒，仍保持 `qdelta16` 全量加载，否则改用 `qdelta16` 加稀疏步长（约 256 帧，包含末帧），其余帧按需读取。首块超过 900 ms 仍未完成时，若已收到至少 256 KiB 的线上传输字节，则按已收字节与耗时实测选档（兼顾未开启首块预热的旧后端），仅在不足 256 KiB（真卡顿或极弱网）时直接切稀疏骨架。结合原子数按默认 8 MiB 块预算估算后端单块上限后，仅需单块即可完成的小轨迹不进行中途切换。后续加载使用会话 EWMA 估计结合当前轨迹体量选档；浏览器无法直接读取压缩后的线上字节数，压缩样本使用近似压缩比估算。

### `GET /api/structures/ase/frames.stream?path=/workspace/project/traj.xyz&chunk=32&force=false`

SSE (Server-Sent Events) 长连接端点，后端持续推送二进制帧块，前端仅需一次连接即可接收所有数据，消除 N 次串行 HTTP 往返。

- **Content-Type**: `text/event-stream`
- **认证**: EventSource 不支持自定义 header，通过查询参数 `?token=xxx` 传递（`TokenAuthMiddleware` 已支持 `AUTH_QUERY_NAMES`）
- **查询参数**:
  - `path` (必填): 工作区相对路径
  - `format` (可选): 文件格式
  - `force` (可选, 默认 `false`): 跳过大文件保护
  - `chunk` (可选, 默认 `32`, 范围 1–512): 每个事件请求的帧数上限，实际数量还受配置和字节预算限制
  - `start`（默认 `0`）、`count`（可选，有界帧数上限）、`stride`（默认 `1`，范围 1–10000）、`codec`（默认 `raw`，也支持 `qdelta16`）：与二进制流使用相同的采样和坐标编码规则，覆盖至轨迹末尾的稀疏模式包含末帧。省略 `count` 时 `done.n_frames` 报告全轨迹帧数，传入 `count` 时报告本次实际发送帧数。
- **响应头**:
  - `Cache-Control: no-cache`
  - `X-Accel-Buffering: no`（防止反向代理缓冲）

SSE 事件类型：

| 事件类型 | data 格式 | 说明 |
|---------|----------|------|
| `chunk` | base64 编码的 CWB1 二进制载荷 | 相同的帧块封装，可选差分编码和稀疏帧索引 |
| `done` | `{"n_frames": <int>}` | 所有帧块已发送完毕 |
| `error` | `{"code": "<str>", "message": "<str>"}` | 发生错误，可能的 code: `RESOLVE_FAILED`、`SCAN_FAILED`、`CHUNK_FAILED` |

Debug 诊断事件类型仅在后端以 `--debug` 启动，或配置 `server.debug=true` / 环境变量 `CHEMSSH_DEBUG=1` 时发送。正常模式不创建 profiling dict，也不发送这些事件，以避免正式轨迹加载的额外计时和 SSE 事件开销。

| 事件类型 | data 格式 | 说明 |
|---------|----------|------|
| `ready` | `{"t_resolve_ms": <number>, "t_scan_ms": <number>, "total_frames": <int>, "chunk_size": <int>, "server_emit_ms": <number>}` | 轨迹解析前置统计和总帧数 |
| `meta` | `{"start": <int>, "count": <int>, "t_pack_ms": <number>, "t_b64_ms": <number>, "server_emit_ms": <number>, "size_b64": <int>, "profile": <object>}` | 紧跟在每个 `chunk` 前，包含后端打包和 profiling 明细 |

后端按实际返回的帧索引推进；空块、错位块或打包错误发送 `error` 后结束，不再发送 `done`。Debug 的 `ready.chunk_size` 是预算裁剪后的上限，`meta.count` 是该块实际帧数。客户端断连后停止安排后续块，并在生成器退出时取消、等待断连监视任务；当前已经开始的同步解析需要完成或到达协作式取消检查点，并非强行终止线程。

当客户端接受 `br` 时，BrotliMiddleware 保留 SSE 和其它低延迟流的逐块输出。大型、已知长度的普通流立即发送首块，后续按 256 KiB 阈值合并刷新，末块直接结束压缩；多块响应删除 `Content-Length`，单体响应使用压缩后的准确长度。ZIP、不可压缩类型、已有 `Content-Encoding`、204/206/304 直接透传；HEAD 或拒绝 Brotli 的请求不改变响应。

`meta.profile` 用于开发 profiling，字段可能按实现扩展；当前包含 `read_frame_range_ms`、`build_payload_total_ms`、`normalize_frame_data_ms`、`normalize_atoms_ms`、`topology_check_ms`、`array_fill_ms`、`add_array_tobytes_ms`、`header_json_ms`、`payload_join_ms`、`payload_bytes`、`safe_count`、`read_path`、`topology`。业务前端不应依赖这些字段做渲染逻辑，开发测试页可用它们定位后端瓶颈。

前端封装：`frontend/src/api/structures.ts` 的 `streamStructureFramesBinary()`（优先，原生 `CWS1` 二进制流，返回 `404`/`405` 自动回退）与 `streamStructureFrames()`（SSE 兼容实现），`onChunk` 回调均直接接收 `parseStructureBinaryChunk()` 解码后的二进制块。单帧、JSON 块和二进制块读取函数的末尾参数均支持 `{ signal?: AbortSignal }`。

`MoleculeViewer.vue` 的按需帧缓存单窗口上限为 1.5 GiB，整轨迹预分配单窗口上限仍为 1 GiB，两者共用同一页面的 2 GiB 估算缓存预算。固定拓扑且预算足够时保留 dense store（切帧直接返回零拷贝 `CompactAseFrame` 视图，`tags`/`fixedMask` 仅在收到非空块时惰性分配）并启用流式全量预取；超预算、JSON 或可变拓扑使用有界紧凑 TypedArray LRU 帧池与双向低水位预热，不全量预取。若固定拓扑轨迹在流式或按需读取中途收到 `variable-atoms-v1` 块，前端会自动释放 dense store 并平滑降级到按需 LRU。当 `preview.has_global_metrics=true` 时，迷你曲线直接消费 `GET /api/structures/ase/metrics` 的全轨迹 Min-Max 降采样序列，显示当前帧竖线并支持点击最低点一键跳转。

按需 LRU 和弱网稀疏骨架加载完成后的预热都以当前帧为中心。两侧分别检查连续缓存，少于半块时从缺口各自补一块（默认每侧最多 128 帧），每侧至多一个在途请求。正序从块头、倒序从块尾复用在途请求。若后端只返回升序块的前缀，倒序会按实际帧数向靠近当前帧的一端补读一次。滑块远跳和曲线跳帧优先请求 `count=1`，停稳 140 ms 后预热；正反向单步不等待防抖。

前台跳帧从目标索引发起请求，并使用响应实际 count 判断覆盖；旧请求在切换目标、结构或卸载时取消并通过代次隔离。后台块只有覆盖当前显示帧时才触发当前场景更新。主动关闭流式连接与自然 done/error 都会收束连接，不依赖额外轮询定时器。

兼容接口扩展：插件如需流式推送或全轨迹标量曲线，可注册 `GET {apiBase}/frames.bin-stream`、`GET {apiBase}/frames.stream` 与 `GET {apiBase}/metrics` 端点，遵循相同协议。

### `POST /api/structures/ase/fragments`

用于复杂结构与轨迹预览中的高速连通片段分析、化学式匹配、半径壳层选择以及按完整分子周期性包裹（Whole-Molecule Wrap）。后端使用 `ase.neighborlist.primitive_neighbor_list`（PBC）或 `scipy.spatial.cKDTree`（非 PBC）加 `scipy.sparse.csgraph.connected_components` 计算，并按 `(path, mtime_ns, size, frame_index, bond_scale, use_pbc)` 做线程安全 LRU 缓存。

请求体（`AseFragmentRequest`）：

```json
{
  "path": "/workspace/project/traj.extxyz",
  "format": null,
  "force": false,
  "frame_index": 0,
  "bond_scale": 1.25,
  "seed_atoms": [0],
  "mode": "connected",
  "use_pbc": true,
  "radius": 3.5,
  "expand_fragments": true
}
```

- `mode`:
  - `"connected"`：选中与 `seed_atoms` 相连的全部连通片段（支持跨周期性边界成键）。
  - `"same_formula"`：选中整帧中与 `seed_atoms` 所属片段具有相同 Hill 化学式的全部连通片段（适合一键选中体相溶剂）。
  - `"within_radius"`：选中距离 `seed_atoms` 不超过 `radius`（Å，周期性体系自动采用最小镜像距离）的原子；`expand_fragments=true` 时扩展为完整连通片段。
  - `"whole_molecule_wrap"`：沿 PBC 连通边展开每个连通片段并将片段质心包裹回 `[0, 1)^3` 晶胞，在响应中返回 `wrapped_positions`。

响应体（`AseFragmentResponse`）：

```json
{
  "frame_index": 0,
  "mode": "same_formula",
  "atom_indices": [1, 2, 3, 4, 5, 6],
  "fragment_count": 2,
  "formulas": ["H2O"],
  "wrapped_positions": null
}
```

前端封装：`frontend/src/api/structures.ts` 的 `queryStructureFragments(source, payload, options?)`。

### `POST /api/structures/ase/dynamic-display`

单帧显示规则求值接口，内部按规则按需惰性构建并复用后端 `FragmentGraph` LRU 缓存（64 帧，基于 Minkowski 晶格约化 + Fincke-Pohst 精确最小镜像与空间网格 cell-list 实现 $O(N)$ 成键与壳层检索，支持 1D/2D 奇异平板晶胞与强倾斜三斜晶胞），在单次请求中按规则列表顺序在 `default_style` 之上叠加求值静态与动态显示规则，并返回整帧逐原子显示模式编码（`0=stick, 1=sphere, 2=line, 3=dim, 4=hidden`），适用于溶剂/溶质原子交换、质子转移、溶剂化壳层进出、界面切片以及静态原子样式与动态规则混合叠加的场景。

支持 7 类显示规则（`DynamicDisplayRule.type`）：
- `"atoms"`（静态）：按固定原胞原子索引 `atom_indices` 匹配；`outside=true` 时改为匹配 `atom_indices` 以外的全部原子（如「仅显示选中」）。
- `"formula"`（动态）：按当前帧连通片段的 Hill 化学式匹配（如 `["H2O"]`）。
- `"shell"`（动态）：按距离指定元素或锚点原子的最小镜像半径壳层匹配，支持 `outside`（半径外）与 `expand_fragments`（扩展为完整片段）。
- `"coordination"`（动态）：按当前帧配位数（`eq`/`ne`/`lt`/`le`/`gt`/`ge`）及可选元素过滤，支持 `expand_fragments`（扩展为完整片段）。
- `"slice"`（动态）：按 X/Y/Z 笛卡尔或分数坐标区间匹配，支持 `outside` 与 `expand_fragments`。
- `"minority"`（动态）：按化学式原子数占比 `<= max_fraction` 匹配非常规/反应物种，`invert=true` 时改为匹配主流背景溶剂。
- `"element_fixed"`（动态）：按元素集合及/或固定约束（`fixed_only`）匹配。

本地直算与后端协同：
- 当已启用规则全部不需要成键拓扑（`atoms`、`element_fixed` 以及 `expand_fragments=false` 的 `slice`）时，前端通过 `frontend/src/viewer/displayRules.ts`（`canEvaluateDisplayRulesLocally` / `evaluateLocalDisplayRules`）在本地同步求值，零 HTTP 往返；其余情况按列表顺序提交后端求值，保持叠加优先级一致。

响应体（`AseDynamicDisplayResponse`）包含 `frame_index`、`atom_modes: number[]`、`rule_match_counts: Record<string, number>` 与 `available_formulas: string[]`。

前端封装：`frontend/src/api/structures.ts` 的 `evaluateStructureDynamicDisplay(source, payload, options?)`，本地求值与状态辅助位于 `frontend/src/viewer/displayRules.ts`。

### `POST /api/structures/ase/dynamic-display-batch`

多帧显示规则批量预取接口，接收与单帧接口相同的规则集和 `frame_indices: number[]`（后端自动去重并按首次出现顺序返回，去重后单次最多 64 帧），一次请求内复用文件句柄与 `FragmentGraph` LRU 缓存并支持请求取消，返回 `AseDynamicDisplayBatchResponse`（`{ frames: AseDynamicDisplayResponse[] }`）。

前端封装：`frontend/src/api/structures.ts` 的 `evaluateStructureDynamicDisplayBatch(source, payload, options?)`。`MoleculeViewer.vue` 在启用需要后端拓扑计算的动态规则播放/拖动轨迹时，会从当前帧向两侧由近及远批量预取缺失的 `atom_modes`（每批最多 16 帧，缓存上限 512 帧），命中缓存或本地直算时在 `setFrame(index, atomModes)` 单次提交中完成渲染，同时跳过隐藏/纯球形原子的成键估算并在 `ThreeStructureRenderer.ts` 中复用各元素 `InstancedMesh` 池。

结构预览器交互约定：
- 打开或切换结构时，有可用晶胞的首个显示帧默认启用「按原子包裹」。无有效晶胞时关闭包裹。切换有晶胞的轨迹帧时保留手动选择，显示变换不修改原始坐标。
- 右键原地单击（位移 ≤ 4px）唤出上下文菜单，**不自动改变当前选区**；右键拖拽超过 4px 正常进入视角旋转。
- 菜单文案全部通过 `frontend/src/i18n.ts` 跟随当前语言状态。
- 静态与动态显示状态统一纳入左侧工具栏的「显示规则」面板（图标角标显示当前启用的规则总数）：右键「显示方式」与「仅显示选中」会作为静态规则（`type="atoms"`）加入规则栈，支持单独勾选启停、修改样式、上下排序、重选对应原子、删除及一键「清空全部」。
- 左上角全局样式选项卡（球棍 / 球形 / 线框）统一控制默认底样式，切换时保留已启用的显示规则；右键「显示全部」会禁用当前所有已启用的 `hidden` 规则（非破坏性，保留其它样式规则并在面板中可重新开启）。

## 插件

插件目录默认扫描项目根目录下的 `plugins/`。扫描阶段只读取 `chemssh-plugin.json`，不会导入插件后端或加载插件 UI。用户从工作区右侧功能区的 `+` 菜单打开插件面板后，前端才调用激活接口。

### `GET /api/plugins`

返回已扫描到的插件清单和面板声明。

```json
{
  "plugins": [
    {
      "id": "cclib",
      "name": "cclib",
      "version": "0.1.0",
      "description": "Parse quantum chemistry output files with cclib and send structure data to the existing preview window.",
      "panels": [
        {
          "id": "cclib-provider",
          "title": "cclib",
          "kind": "tool",
          "singleton": true
        }
      ],
      "active": false
    }
  ]
}
```

前端封装：`frontend/src/api/plugins.ts`。

### `POST /api/plugins/{plugin_id}/activate`

激活插件。宿主会按需导入插件后端入口，挂载插件 API，并返回前端资源和 API 前缀。

```json
{
  "id": "cclib",
  "active": true,
  "asset_url": "/api/plugins/cclib/assets",
  "api_base": "/api/plugins/cclib/api",
  "panels": [],
  "file_manager": {}
}
```

### `POST /api/plugins/{plugin_id}/deactivate`

通知插件停用。当前实现会移除该插件挂载在 `/api/plugins/{plugin_id}/api/*` 下的后端路由，调用插件的 `on_deactivate()` 钩子，并让前端注销该插件注册的文件预览 provider。后续再次调用 `activate` 会复用已加载的插件实例并重新挂载插件路由。

### `GET /api/plugins/{plugin_id}/dependencies`

返回插件依赖元数据与运行时状态。自 `v0.4.0` 起 Rust 服务端不执行进程内 Python 插件后端，`python_backend_supported` 返回 `false`；对声明了 Python 后端的插件，`status` 返回 `frontend_only`。

```json
{
  "id": "cclib",
  "runtime": "rust",
  "python_backend_supported": false,
  "backend_type": "python",
  "frontend_mode": "bundled",
  "python": { "mode": "host", "requirements": "backend/requirements.txt" },
  "external_python": null,
  "status": "frontend_only",
  "message": "Rust backend serves plugin frontend assets; Python plugin backends are not executed in-process."
}
```

### `POST /api/plugins/{plugin_id}/dependencies/install`

自 `v0.4.0` 起 Rust 服务端已移除进程内 Python 依赖安装，该接口返回 HTTP `501`（`PYTHON_PLUGINS_UNSUPPORTED`）。

### `POST /api/plugins/{plugin_id}/dependencies/external`

保存外部 Python 解释器路径到插件状态文件（供元数据记录与兼容性保留）：

```json
{
  "python": "D:/envs/cclib/python.exe"
}
```

### `GET /api/plugins/{plugin_id}/assets/{path}`

读取插件已构建的前端静态资源。`GET /api/plugins/{plugin_id}/assets` 默认返回插件入口 `index.html`。
随插件发布且不需要构建的前端资源推荐放在 `frontend/bundle/`，并在清单中使用 `dependencies.frontend.mode="bundled"` 和 `bundle` 字段声明。需要构建的插件可把生成物输出到 `frontend/dist/`，并声明 `mode="build"`、`build` 命令和 `dist` 路径；`dist` 应视为可再生成产物。

### `/api/plugins/{plugin_id}/api/*`

插件自己的后端 API。示例 `cclib` 插件提供：

- `POST /api/plugins/cclib/api/probe`
- `GET /api/plugins/cclib/api/structures/preview`
- `GET /api/plugins/cclib/api/structures/frame`
- `GET /api/plugins/cclib/api/structures/frames`
- `GET /api/plugins/cclib/api/structures/frames.bin`

## 队列状态

### `GET /api/queue/list?current_user_only=false`

返回调度系统队列。Slurm 优先使用 `squeue --json`；不可用时回退到可解析文本。PBS 使用对应 PBS 命令。

### `GET /api/queue/job/{job_id}`

返回作业详情，例如 Slurm 的 `scontrol show job {job_id}` 解析结果。

### `POST /api/queue/action`

对作业执行调度器动作。

```json
{
  "job_id": "123456",
  "action": "cancel"
}
```

常见动作包括 `cancel`、`hold`、`release`。具体支持取决于后端 provider。

### `POST /api/queue/vasp-stats`

队列 VASP 模式：批量读取作业目录的优化进度。请求体按工作目录去重，返回顺序与去重后的请求顺序一致；单个目录失败不影响其他目录。

```json
{
  "workdirs": ["/workspace/project/co2rr_opt", "/workspace/project/ni_opt"]
}
```

```json
{
  "items": [
    {
      "workdir": "/workspace/project/co2rr_opt",
      "status": "ok",
      "steps": 42,
      "steps_source": "traj",
      "fmax": 0.083,
      "fmax_source": "outcar",
      "message": ""
    }
  ]
}
```

- `status`：`ok` / `missing`（目录内没有 OUTCAR 和 optimized.traj）/ `error`（路径越界、解析失败等，`message` 给出原因）。
- 数据来源优先级：优先读取 `OUTCAR`；解析失败或单个字段缺失时，回退到 `optimized.traj`。轨迹必须含有力数据才能提供 fmax。`steps_source` / `fmax_source` 分别标明实际来源（`traj` / `outcar`）。
- `fmax` 单位为 eV/Å，只统计非固定原子：OUTCAR 的固定原子来自同目录 POSCAR/CONTCAR 的 Selective Dynamics 标记；traj 读取 ASE `FixAtoms` 约束。
- 后端复用结构预览的 OUTCAR 快速解析与摘要缓存（按路径、大小、mtime），自动刷新时未变化的文件不会重复扫描；该接口不受 `viewer.ase.enabled` 和预览文件大小限制约束。

前端封装：`frontend/src/api/queue.ts`。

队列窗口默认自动刷新间隔为 60 秒，用户修改后的间隔保存到 client preferences 的 `queue.refreshSeconds`。搜索框内容保存到 `queue.search`：侧栏切换标签页会卸载并重建队列窗口，重建后恢复上次输入；刷新页面或重启后仍生效。工作台侧栏队列与画板队列窗口共用同一个搜索值。

队列窗口的显示模式由刷新按钮右侧的设置按钮切换：`初始模式` 与 `VASP 模式`，选择保存到 client preferences 的 `queue.mode`（`default` / `vasp`）。VASP 模式下先照常显示队列基础内容，再按“当前筛选出的作业 → 其余作业”的顺序分批调用 `POST /api/queue/vasp-stats`，在作业表“名称”后增加 `步数` 与 `fmax` 两列；解析中的单元格显示 `…`，无 WorkDir 或无法解析显示 `—`。

作业状态筛选位于漏斗按钮内：`RUNNING` / `PENDING` / `HELD` / `FAILED` 四个复选框，默认全部勾选（全部勾选等同不过滤；取消勾选后只显示匹配已选状态的作业）。

队列数据会同步写入前端共享快照 `frontend/src/stores/queueJobs.ts`（`publishQueueJobs`，队列窗口每次刷新后更新，同时记录 `scheduler`）。终端窗口据此在右上角全屏按钮下方显示半透明作业悬浮窗：当前活动终端的 `cwd` 与作业 `workdir` 规范化后完全相同时，列出这些作业的 ID；没有匹配作业时不显示。悬浮窗右侧的下拉箭头提供作业操作：SLURM 显示 `hold` / `release` / `scancel`，PBS 显示 `qhold` / `qrls` / `qdel`，确认后对该目录下所有匹配作业执行，并强制刷新队列快照。终端在快照超过 60 秒未更新时自行调用一次 `GET /api/queue/list?current_user_only=true` 兜底（共享去重），因此队列窗口未打开时该悬浮窗仍能工作。

## 作业提交

### `POST /api/jobs/submit`

在指定工作目录执行 `sbatch <script>` 或 `qsub <script>`。

```json
{
  "workdir": "/workspace/project/co2rr_opt",
  "script": "run.sh",
  "scheduler": "slurm",
  "command": "sbatch"
}
```

安全约束：

- `workdir` 必须在 `workspace.root` 内。
- `script` 必须是文件名，不能是路径。
- `script` 只允许字母、数字、点、下划线和短横线。
- 后端不会执行任意 shell 字符串。

前端封装：`frontend/src/api/jobs.ts`。

## 终端

终端后端接口见 `frontend/src/api/terminal.ts` 和 `crates/chemssh-server/src/api/terminal.rs`。前端组件为 `frontend/src/components/terminal/TerminalPanel.vue`。

### 工作台统一会话标签（文件管理器 + 终端）

- 在工作台（`frontend/src/views/Workspace.vue`）中，文件管理器与终端合并在同一会话容器内并共享顶部会话标签栏；右侧预览/队列/插件面板保持独立。
- 每个会话标签严格对应 **1 个文件管理器上下文 + 1 个终端会话**（1:1），各自维护目录历史、选中项、滚动位置和目录同步开关（`filePaneLinked`，默认 `true`）。
- 文件路径栏右侧提供显式 `同步 / 独立` 切换按钮：
  - `同步`（默认）：文件管理器切目录会同步当前会话终端（遵循静默 CD / `cd` 规则），终端 `cd` 也会自动同步文件管理器。
  - `独立`：两者互不干扰，会话标签显示独立图标；当目录不一致时，路径栏右侧显式出现「文件跟随终端（`←`）」与「终端切至此（`→`）」按钮；重新开启同步时默认将文件管理器对齐到终端当前目录。
- 会话标签栏右侧提供 3 态布局切换（`文件 + 终端` / `仅终端` / `仅文件`，持久化在 `workspace.sessionViewMode`），切换视图仅控制显隐而不销毁终端会话。
- 拖拽约定：将文件拖到**终端主体**仍按原协议插入绝对路径文本；拖到其他**会话标签**则将文件移动到该会话当前目录。
- 历史偏好中的独立文件标签（`workspace.pinnedFileTabs`）会在升级后自动合并为会话标签并清空旧字段；画板模式（`CanvasBoard.vue`）下的 `TerminalPanel`（`workspaceMode=false`）保持原有独立多终端与绑定逻辑不变。

终端会话按浏览器 client id 轻量隔离。前端通过 `frontend/src/api/clientSession.ts` 在 `localStorage` 中保存 `chemssh.clientId.v1`，并在终端 HTTP 请求中发送：

```http
X-ChemSSH-Client-Id: client_xxx
```

WebSocket 连接使用 query 参数。启用 token 鉴权时还必须带 `token` 或先有有效 `chemssh_token` cookie：

```text
/api/terminal/ws/{session_id}?client_id=client_xxx&binary=1&token=...
```

- 传入 `binary=1` 时，服务端终端普通输出直接以 Binary WebSocket 帧（原始 UTF-8 字节）发送，控制消息（`cwd`、`command_done`、`cwd_sync_result`、`transfer_request`、`error`、`exit`）仍以 JSON Text 帧发送；不传 `binary=1` 时保持原有 JSON `{"type": "output", "data": ...}` 文本帧格式，向后兼容。
- 客户端发送 Binary 帧时，服务端直接按 UTF-8 解码写入 PTY（零 JSON 序列化）；仍兼容原有 JSON `{"type": "input", "data": ...}` 消息。
- 两种输入帧在 PTY 写入超时后均收到 `{"type":"error","code":"TERMINAL_WRITE_TIMEOUT","message":"..."}`，原 WebSocket 和会话继续工作。勿自动重放输入，因为部分数据可能已经写入。
- 客户端可请求 `chemssh-terminal-ready` 子协议。协商成功时，服务端完成会话附加后先发送 `{"type":"ready"}`，客户端此时可恢复目录同步。同一会话已有 WebSocket 附加时，新连接收到 `TERMINAL_SESSION_ATTACHED` 后以 `1013` 关闭。前端有限次重试原会话 ID，并保留终端输出和待处理的目录同步。
- Windows WinPTY 和子进程输入有 2 秒写入超时。原生 ZMODEM 自动中断写入超时时返回 `TERMINAL_WRITE_TIMEOUT`，终端继续读取输出。

后端只会列出、关闭、连接当前 client id 拥有的终端会话。`terminal.max_sessions` 是每个 client id 的上限，不是全局上限。client id 只用于会话隔离，不代表用户身份或安全认证。

### 输出与回滚缓冲

后端只转发 PTY 原始字节，不解析、也不改写转义序列。前端在写入 xterm 之前统一经过 `frontend/src/utils/terminalHistory.ts` 的 `preserveTerminalHistory`：

- `CSI 2 J`（清屏）：先把可见行滚入回滚缓冲、把光标归位，再放行清屏序列。`top`、`clear`、Ctrl+L 因此不会吃掉此前的输出。
- `CSI 3 J`（删除回滚缓冲）：直接丢弃，任何远端程序都不能清空本地历史。
- `CSI J`（擦到屏幕/行尾）：原样放行，readline 编辑命令行时会频繁发送，按清屏处理会导致输入时反复滚动。

备用屏（`vim`、`htop` 等）上的输出不做处理，退出后由 xterm 整屏还原。

### `POST /api/terminal/sessions`

创建终端会话。请求必须带 `X-ChemSSH-Client-Id`，用于把会话归属到当前浏览器客户端。

```json
{
  "cwd": "/workspace/project",
  "shell": null,
  "startup_command": null,
  "apply_to_tmux": false,
  "rows": 30,
  "cols": 120,
  "vim_compatibility": true
}
```

字段说明：

- `cwd`：可选，终端启动目录；省略时使用工作区根目录。后端会通过 `WorkspaceSecurity` 校验路径必须留在工作区内。若目录不存在，自动回落到工作区根目录；若目标路径存在但不是目录，则返回 `400 NOT_A_DIRECTORY`。
- `shell`：可选，指定 Shell 可执行文件名或路径，不含参数。自动检测时省略，沿用服务器的 `terminal.shell` 和平台默认选择逻辑。手动指定的程序不存在时创建失败。
- `startup_command`：可选，多行字符串。空白表示不执行，最多 16384 个 UTF-8 字节，控制字符仅允许换行、回车和制表符，非法值返回 `400 INVALID_STARTUP_COMMAND`。仅创建 PTY 时执行一次，重新附加同一会话不会重跑。Unix Bash 和 Fish 在启动脚本末尾执行，Windows PowerShell 在初始化命令末尾执行。其他 Shell（包括 Zsh）通过 PTY 排队输入，可能回显或写入历史，启动脚本若读取标准输入也可能提前消费命令。使用无需交互的命令，不要填写凭据。
- `apply_to_tmux`：可选，默认 `false`。Unix 下为新 ChemSSH 终端安装局部 tmux 启动辅助程序；普通 `tmux` / `tmux new-session [-s 名称]` 创建的会话及其新窗口、分屏继承启动 Shell 和前置命令（Fish、Bash、Zsh、POSIX sh）。已存在的会话、显式窗格命令及其他 tmux 子命令按原行为处理，不修改全局 tmux 配置。需要 tmux 3.2 或更新版本。Windows 不启用。设置仅对新 ChemSSH 终端生效。
- `rows` / `cols`：可选，初始终端尺寸；`rows` 范围为 `2..200`，`cols` 范围为 `20..500`。
- `vim_compatibility`：可选，默认 `true`。只影响新建会话是否创建 `vi` / `vim` 兼容 shim，不影响已有终端。

响应：

```json
{
  "session_id": "term_xxx",
  "cwd": "/workspace/project",
  "shell": "/bin/bash",
  "created_at": "2026-06-05T12:00:00Z",
  "last_active_at": "2026-06-05T12:00:00Z",
  "alive": true,
  "clients": 1
}
```

前端封装：`createTerminalSession(payload)`，类型定义在 `frontend/src/api/terminal.ts`。工作台及画布共用终端设置，点击“保存启动设置”后写入 client preferences 的 `terminal.startup`，随客户端偏好保存到服务器缓存，由客户端 ID 与工作区作用域隔离；`terminal.startup` 以 Launcher `profile_id`（去除首尾空白；非 Launcher 或缺少时用 `direct`）为键，每个 Launcher 连接各自保存启动设置，以免误执行其他连接设置中的命令。旧版 localStorage 键仅作为读取回退，保存成功后移除。

前置命令最多输入 4096 个 UTF-16 代码单元。选择自动检测并清空命令后保存可恢复默认。例如选择 `fish`，前置命令填 `uve activate mliphub`。

### `GET /api/terminal/sessions`

列出当前 `X-ChemSSH-Client-Id` 拥有的终端会话。响应形如：

```json
{
  "items": [
    {
      "session_id": "term_xxx",
      "cwd": "/workspace/project",
      "shell": "/bin/bash",
      "created_at": "2026-06-05T12:00:00Z",
      "last_active_at": "2026-06-05T12:05:00Z",
      "alive": true,
      "clients": 1
    }
  ]
}
```

### `DELETE /api/terminal/sessions/{session_id}`

关闭当前 `X-ChemSSH-Client-Id` 拥有的指定终端会话。

```json
{
  "success": true
}
```

常用交互：

- 创建终端会带上当前文件管理器目录作为 `cwd`。
- 创建终端可传 `vim_compatibility` 布尔值，默认 `true`。前端终端设置中的“Vim 兼容模式”会保存到 `localStorage` 并随新建会话发送；关闭后只影响之后新建的终端会话。
- 前端终端设置提供“自动复制选中文字”开关，默认关闭，保存到 `localStorage`。开启后，xterm 选区变化会把非空选中文本写入系统剪贴板；终端同时加载官方 `@xterm/addon-clipboard` 以支持 OSC 52 剪贴板访问。
- 前端终端设置提供“同步时命令后刷新文件”开关，默认关闭，已有显式设置继续生效。开启后，处于 `follow` 或 `bidirectional` 同步模式的终端标签页收到命令完成事件时，会让关联文件管理器用 `listFiles(path, { refresh: true })` 绕过缓存刷新；工作台刷新左侧文件管理器，画板刷新绑定的 `file-manager` 窗口并递增该窗口的 `refreshToken`。
- 前端终端设置提供“静默 CD 模式”开关，默认关闭。开启时目录联动使用下方描述的排队 CWD 协议，在安全的 Shell 提示符处应用切换；关闭时为兼容旧行为，向终端发送带 shell 单引号转义的 `cd -- '<path>'` 命令并换行执行。
- 终端工具按钮位于“新建终端”和“终端设置”之间。当前工具菜单只包含“搜索”；搜索浮窗输入内容后会扫描当前 xterm buffer，并在可见行上叠加高亮元素标记全部匹配项和当前匹配。点击“查找下一个”或“上一个”会切换当前匹配并滚动到可见区域；终端输出、滚动或点击后会重新渲染可见区域高亮。
- 文件管理器与终端支持目录同步：`follow` 表示终端跟随文件管理器，`bidirectional` 表示终端 cwd 变化也会反向打开文件管理器目录。
- ChemSSH 直接启动 fish，或在其 Bash 终端中输入不带参数的 `fish` 时，交互式 fish 会上报实际目录并接入静默 CD。此入口不覆盖用户已有的 `fish` 别名或函数；带参数调用、`command fish` 和绝对路径调用不经过该入口。升级后需新建终端会话以加载集成。
- 目录同步不向 PTY 注入 `cd`、按键或信号。仅 Linux Bash 5.2 / GNU Readline 8.2 可用本机 `cc` 编译并加载可选钩子，在安全的空白主提示符应用切换，并仅在简单、单行、含 `\\w`/`\\W` 且无动态展开的提示符上尝试安全重绘；复杂或自定义动态提示符不重绘。钩子不可用时，Bash 和 fish 在下一次正常生成主提示符时切换，空白时可按一次 Enter；fish 的 `fish_prompt` 事件早于用户自定义 prompt 函数，因此包含嵌套 `read` 的自定义 prompt 中，请求可能在该 `read` 等待期间应用。两条路径都只取该会话最新的待处理目标；草稿不被清除或自动提交，前台程序退出前不切换。前端在切换确认后显示 Shell 实际目录，提示符未重绘时仍可对照该目录。其他 Shell 返回 `TERMINAL_SYNC_UNSUPPORTED`。
- 终端接收文件拖放时，会向当前活跃 tab 写入输入数据。当前约定是路径串前置一个空格，多个绝对路径用空格连接，例如 ` /abs/a /abs/b`。
- 终端支持“中键粘贴当前终端选区文本”。该行为依赖宿主环境放行中键事件；常规浏览器通常会拦截为自动滚屏，自定义 WebView2 启动器可通过关闭默认中键滚轮后启用。
- 终端代理变量仅通过 Launcher 写入的 `terminal-proxy-<port>.json` 注入；启动前会剥离服务进程继承的代理变量。Unix 下使用 `openpty`，Windows 下使用 `portable-pty`（ConPTY）。

如果新增终端相关模块，优先通过已有 websocket 消息发送：

```json
{
  "type": "input",
  "data": " ls\n"
}
```

后端会吞掉 shell prompt 中的 ChemSSH OSC cwd 标记，并在用户通过终端输入回车后、下一次 prompt 到达时发送命令完成消息。Bash 使用 `PROMPT_COMMAND`，fish 监听 `fish_prompt` 事件，不替换用户的提示符；同一提示符钩子会在安全边界应用最新待处理目录请求。初始 prompt 不会产生命令完成消息。前端用它驱动同步文件管理器刷新，不应从终端显示文本中猜测命令结束：

```json
{
  "type": "command_done",
  "seq": 1,
  "path": "/workspace/project"
}
```

### WebSocket 目录同步

工作台和画板共用 `TerminalPanel`。客户端提交请求：

```json
{"type":"queue_cwd","request_id":42,"path":"/workspace/next"}
```

`request_id` 是客户端分配的正安全整数。服务端先校验工作区权限和目录，再将请求排入对应的终端会话。未被覆盖的请求实际处理后，服务端回复：

```json
{"type":"cwd_sync_result","request_id":42,"path":"/workspace/next"}
```

- `path` 是 Shell 回报并经后端校验的实际目录；切换失败（如排队期间目录被移除）时为 `null`。入队失败则返回带相同 `request_id` 的 `error`。被更新请求覆盖的旧请求不会逐个确认。
- 终端面板底部在等待时显示待处理目标，在收到成功回报后显示 `cd` 和实际目录；此显示不是输入或 Shell 历史。空白 Bash 提示符自动切换不会产生 `command_done`。
- 同一个提示符中，`command_done.path` 报告自动切换**前**的 Shell 目录，随后才发出 `cwd_sync_result`。不要在发出请求时提前更新终端 cwd，也不要让待处理期间旧的 cwd 回报改变文件管理器的最新导航目标。
- 兼容发送 `sync_cwd` 且未带 `request_id` 的旧客户端：仍走同一排队机制，成功后收到普通 `cwd` 消息。新前端仅发送 `queue_cwd`，即使连到旧服务也不会触发旧版 PTY 按键注入。

### 终端 `rz` / `sz` 接管

终端会话启动时，后端会创建临时 `rz`、`sz` shim，并把 shim 目录放到该终端进程的 `PATH` 最前面。脚本或用户命令通过普通 `PATH` 查找调用 `rz` / `sz` 时，不会进入原生 ZMODEM 传输；shim 会向 pty 输出 ChemSSH 私有 OSC 标记，后端读取终端输出时吞掉该标记并转成 WebSocket 传输请求。shim 会阻塞等待前端回传 `transfer_result`，收到成功后以 `0` 退出，收到失败或取消后以非零码退出；这让脚本中位于 `sz` 后面的 `rm` 等清理命令在浏览器下载请求完成后才继续执行。

后端发送上传请求：

```json
{
  "type": "transfer_request",
  "transfer_id": "transfer_xxx",
  "direction": "upload",
  "cwd": "/workspace/project",
  "argv": ["rz", "-y"]
}
```

前端收到 `direction="upload"` 后打开浏览器文件选择器，并走与文件管理器相同的上传准备流程上传到该终端当前目录：空白字符会先改为 `_`，路径段预检失败的文件不会开始传输。

后端发送下载请求：

```json
{
  "type": "transfer_request",
  "transfer_id": "transfer_xxx",
  "direction": "download",
  "cwd": "/workspace/project",
  "argv": ["sz", "result.out"],
  "paths": ["/workspace/project/result.out"]
}
```

前端收到 `direction="download"` 后，单文件使用 `downloadUrl(path)`，多文件或目录使用 `downloadSelectionUrl(paths, { forceArchive: true })`。

前端完成、失败或取消后回传结果：

```json
{
  "type": "transfer_result",
  "transfer_id": "transfer_xxx",
  "success": true,
  "message": "Uploaded 1 file(s)"
}
```

后端收到 `transfer_result` 后，会写入 shim 专属临时 ack 文件释放正在等待的 `rz` / `sz` 进程。ack 路径只允许位于该终端会话创建的临时 shim 目录内，不能由前端任意指定。

安全规则：

- shim 只影响当前终端会话子进程的 `PATH`，不会修改系统环境。
- 登录 profile、conda/module 等启动脚本可能重写 `PATH`，把 shim 挤到用户自编译的 lrzsz 等目录后面。bash 的 rcfile 会在所有 profile 执行完之后再次把 shim 目录前置并执行 `hash -r`，避免 `sz`/`rz` 被原生二进制抢占。
- `rz` 上传目标目录来自终端 shim 上报的 cwd，后端会按 workspace 安全规则解析。
- `sz` 参数由后端解析为 workspace 内路径；越界、缺失或不存在的路径会以 `transfer_request.error` 返回，前端显示失败并回传 `transfer_result`。
- 如果脚本显式调用 `/usr/bin/rz`、`/usr/bin/sz` 等绝对路径，会绕过 shim。后端会在 pty 输出流中识别常见原生 ZMODEM 起始特征并发送 `Ctrl+C` 中断，避免终端继续卡死。原生 `rz` 可继续接管为浏览器上传；原生 `sz` 在协议流中通常无法可靠恢复原始文件参数，因此会提示改用 PATH 解析到的 `sz` shim，除非后续实现完整 ZMODEM 接收器。

### 终端 `vi` / `vim` 兼容 shim

终端会话支持“Vim 兼容模式”，默认开启。开启后，临时 shim 目录还会放置 `vi` 和 `vim` 包装脚本。Linux Vim 在 xterm 兼容终端中会发起 `t_RV`、`t_u7`、`t_RF`、`t_RB`、`t_RK` 等终端探测；当前 WebTerminal 链路对这些探测的完整响应仍不够稳定，会导致 Vim 启动后等待终端响应，看起来像卡死。包装脚本只在真实命令是 Vim 时注入：

```bash
--cmd 'set t_RV= t_u7= t_RF= t_RB= t_RK='
```

前端设置面板可以手动关闭“Vim 兼容模式”，关闭后创建会话请求会发送 `vim_compatibility: false`，后端仍创建 `rz` / `sz` shim，但不会创建 `vi` / `vim` 包装脚本。脚本会先从移除 shim 目录后的 `PATH` 中找到真实 `vi` / `vim`。如果真实命令不是 Vim，则原样执行；如果用户显式调用 `/usr/bin/vim` 等绝对路径，也会绕过 shim。该兼容层只影响 ChemSSH 创建的终端会话，不修改用户的 `~/.vimrc` 或系统配置。后续如果前端完整实现 Vim 所需的 xterm 查询响应，可移除此 shim。

## 客户端缓存

客户端缓存用于保存同一个浏览器 `client_id` 的 UI 状态，例如画板布局、窗口大小、tail 行数等。它不是认证或权限系统，不应保存密码、token 等敏感信息。

前端封装：

```text
frontend/src/api/clientCache.ts
```

后端实现：

```text
crates/chemssh-server/src/api/client_cache.rs
crates/chemssh-server/src/services/client_cache.rs
```

默认保存位置：

```text
cache/<client_id>/
```

目录内文件：

- `meta.json`：`created_at`、`last_seen_at`、`last_saved_at`。
- `preferences.json`：用户偏好，例如 tail 行数和 tail 窗口展开/收起状态。
- `boards.json`：画板、viewport、窗口布局和窗口 payload。

后端启动时会清理超过 `client_cache.cleanup_offline_days` 没有上线的 client cache，默认 14 天。

### `GET /api/client-cache`

读取当前客户端缓存。请求必须带：

```http
X-ChemSSH-Client-Id: client_xxx
```

响应：

```json
{
  "enabled": true,
  "client_id": "client_xxx",
  "preferences": {
    "version": 1,
    "logs": {
      "tailLines": 20,
      "tailCollapsed": false
    },
    "theme": {
      "animatedBackdrop": false,
      "glassBlur": true
    }
  },
  "boards": {
    "version": 1,
    "activeBoardId": "board_xxx",
    "boards": []
  },
  "updated_at": "2026-06-05T12:00:00Z"
}
```

### `PUT /api/client-cache/preferences`

保存用户偏好。

```json
{
  "version": 1,
  "logs": {
    "tailLines": 80,
    "tailCollapsed": false
  },
  "queue": {
    "refreshSeconds": 60,
    "mode": "default",
    "search": ""
  },
  "workspace": {
    "fileTreeWidth": 360,
    "sidePaneWidth": 420,
    "queueHeight": 260,
    "currentPath": "/workspace/project",
    "showHiddenFiles": false,
    "activeWorkPanelId": "builtin:preview"
  },
  "canvas": {
    "lastBoardId": "board_xxx"
  },
  "theme": {
    "animatedBackdrop": false,
    "glassBlur": true
  }
}
```

前端通过 `frontend/src/api/clientPreferences.ts` 合并保存偏好，避免画板、工作台和日志窗口分别保存时互相覆盖。当前接入项包括：

- `workspace.fileTreeWidth`：工作台左侧文件管理器宽度。
- `workspace.sidePaneWidth`：工作台右侧窗口宽度。
- `workspace.queueHeight`：工作台右侧队列/日志高度。
- `workspace.currentPath`：工作台当前目录。
- `workspace.showHiddenFiles`：是否显示隐藏文件。
- `workspace.activeWorkPanelId`：工作台右侧活跃面板。
- 文件上传会将文件名和相对路径中的空格、中文及其他不支持字符自动替换为下划线；空名称使用 `item`，并保留目录层级。自动修复后的完整目标路径仍走现有名称冲突确认流程，上传提示会报告修复路径数。
- `preview.autoOpen`：工作台预览面板的切换目录自动打开设置。`enabled` 为开关；`source` 为 `file-manager`、`active-terminal` 或 `terminal`；`terminalTabId` 在绑定指定终端时使用；`filenames` 为按优先级排列的文件名列表，默认 `optimized.traj`、`OUTCAR`。
- `terminal.silentCdMode`：终端目录联动方式；默认 `false` 时发送普通 `cd` 命令，设为 `true` 时使用安全提示符边界的静默 CWD 队列协议。
- `terminal.autoCopySelection`：选中终端文本时自动复制，默认关闭。
- `terminal.refreshFileManagerAfterCommand`：终端处于目录同步模式时，命令完成后是否刷新关联文件管理器，默认关闭。
- `logs.tailLines`：tail 行数。
- `logs.tailCollapsed`：工作台 tail 窗口是否收起，默认展开。
- `queue.refreshSeconds`：队列窗口自动刷新间隔（秒），默认 60。
- `queue.mode`：队列窗口显示模式，`default`（初始模式）或 `vasp`（VASP 模式）。
- `queue.search`：队列窗口搜索框内容，默认空字符串；刷新页面、重启后恢复。
- `theme.animatedBackdrop`：是否启用全屏动态背景。
- `theme.glassBlur`：是否启用毛玻璃背景模糊。

上述两个终端开关在客户端偏好异步恢复后会自动更新已挂载的终端；恢复不会触发服务端保存，用户切换开关才写回。

### `PUT /api/client-cache/boards`

保存画板布局。

```json
{
  "version": 1,
  "activeBoardId": "board_xxx",
  "boards": [
    {
      "id": "board_xxx",
      "name": "Board 1",
      "createdAt": "2026-06-05T12:00:00Z",
      "updatedAt": "2026-06-05T12:05:00Z",
      "viewport": {
        "x": 120,
        "y": 80,
        "zoom": 1
      },
      "windows": [
        {
          "id": "window_xxx",
          "type": "tail",
          "title": "slurm.out",
          "x": 80,
          "y": 80,
          "width": 520,
          "height": 340,
          "zIndex": 2,
          "payload": {
            "path": "/workspace/project/slurm.out",
            "lines": 80,
            "boundFileManagerId": "window_files"
          }
        },
        {
          "id": "window_files",
          "type": "file-manager",
          "title": "project",
          "x": 40,
          "y": 60,
          "width": 620,
          "height": 430,
          "zIndex": 1,
          "payload": {
            "path": "/workspace/project",
            "bindingNumber": 1,
            "bindingColor": "#176b87"
          }
        }
      ]
    }
  ]
}
```

画板窗口交互约定：

- 新建窗口菜单顺序为：文件、终端、预览、队列、Tail、插件。空画板的默认新建入口创建文件管理窗口。
- 文件管理窗口会把当前目录保存到 `payload.path`，标题只显示当前目录名；新建时写入 `payload.bindingNumber` 和 `payload.bindingColor`，用于窗口类型标签、绑定徽标和关系线的一致颜色/编号。绑定的 Tail 窗口在选中非图片文件时自动更新 `payload.path`，仅选中图片时保留原日志路径。画板文件管理窗口完成内部移动后会向 `CanvasBoard.vue` 上报受影响目录，画布层按各文件管理器当前目录匹配并递增 `refreshToken`，因此源目录窗口、目标目录窗口，以及其它打开相同目录的窗口都会自动刷新。
- 工作台和画板的文件列表按未过滤的条目数判断：少于 100 项时，单击、右键（含空白区）在 400 ms 防抖后静默刷新，同一列表短时间内复用结果。保留仍存在的选择和主选项，不切换终端、不触发目录自动打开。双击或回车打开条目不受数量限制，绕过缓存重新列出当前目录并按路径查找，复用本窗口在途请求；条目消失时提示，不按旧行号打开。切换目录后旧响应失效。工作台双击已有预览时，仅自动重载已变化且没有未保存编辑的文本、图片或结构；成功后才更新版本与草稿。
- 文件管理器列表顶部在存在上级目录时固定显示 `..` 文件夹行。该行不参与选择、重命名或删除；双击进入上一级，也可作为内部文件拖拽的移动目标。工具栏不再提供“上一级”按钮；原位置改为类似 XFTP 的“后退”按钮和历史下拉，每个文件管理器本地记录最近 20 个用户主动访问过的目录，历史下拉显示完整绝对路径。刷新、上传完成、移动完成等重载当前目录的操作不会写入历史。
- 目录加载失败（例如上次缓存的 `workspace.currentPath` 或画板 `payload.path` 指向的目录已被移动/删除）时，`listFiles()` 抛错，工作台和画板文件管理器都会清空列表并让 `FileTree` 渲染警告空状态，而不是留下一片空白：警告标题（`DIRECTORY_NOT_FOUND` 为“目录已不存在”，其它错误为“目录加载失败”）、来自 `apiErrorMessage()` 的详情，以及“回到默认目录”按钮。按钮调用 `loadDirectory(<workspace_root>, { recordHistory: true, refresh: true })`，`workspace_root` 来自 `GET /api/system/info` 的配置值；当失败目录本身就是默认主目录时不显示该按钮。`FileTree` 通过可选 prop `emptyNotice`（`{ title, description?, actionLabel? }`）接收该状态，并在点击按钮时 emit `empty-action`，因此新增文件管理器模块只要传入同样的 prop 即可获得一致行为。加载失败不会写入 `workspace.currentPath` 或画板 `payload.path`，也不会写入后退历史。
- Tail 窗口通过 `payload.boundFileManagerId` 记录绑定的文件管理窗口。画板 Tail 不提供手动路径输入，绑定入口位于 Tail 标题栏右侧的连接图标；日志内容仍由 `LogViewer.vue` 调用 `GET /api/files/tail`。
- Terminal 窗口通过 `payload.tabBindings` 保存当前终端标签页绑定摘要，形如：

```json
[
  {
    "tabId": "terminal_tab_1",
    "title": "project",
    "cwd": "/workspace/project",
    "syncMode": "follow",
    "boundFileManagerId": "window_files",
    "active": true
  }
]
```

终端标签页绑定到文件管理窗口后，默认进入跟随目录模式；切到双向同步时，终端 `cwd` 变化会回写对应的文件管理窗口，而不是全局工作台文件管理器。Terminal 设置中的“同步时命令后刷新文件”开启时，`follow` 标签页命令完成后刷新当前绑定文件管理器目录，`bidirectional` 标签页命令完成后按终端最新 cwd 更新并刷新绑定文件管理器；画板通过递增对应 `file-manager` 的 `refreshToken` 触发刷新。画板会用窗口标题徽标和关系线展示文件管理器、Tail、Terminal 标签页之间的绑定关系。Terminal 的大窗口按钮会把整个 TerminalPanel teleport 到 `body` 后全视口覆盖，避免被画板 transform 限制；多标签页切换、拖拽排序和标签级绑定保持不变。

工作台多终端与文件管理器伴生上下文约定（`Workspace.vue` + `useWorkspaceFilePanes.ts` + `TerminalPanel.vue` `workspaceMode`）：

- 工作台中的 `TerminalPanel` 开启 `workspaceMode`：每个终端标签页拥有独立的伴生文件上下文（`FilePaneContext`，独立维护路径、后退历史、目录缓存、选中项、滚动位置和 `linked` 状态），切终端标签时左侧伴生视图即时切换并恢复选中与滚动位置。操作伴生目录只给对应联动终端提交切换请求；`vim`、`top` 等前台程序无需手动避开，请求等原 Shell 再次生成主提示符后才会执行。
- 左侧文件栏顶部提供轻量文件标签栏：首项为当前终端伴生标签，可通过固定按钮、`+` 按钮、目录右键或终端标签右键打开独立固定文件标签（持久化到 `preferences.workspace.pinnedFileTabs` / `activeFileTabId`，终端伴生状态持久化到 `preferences.terminal.tabs[].filePanePath` / `filePaneLinked` / `customTitle`）。
- 路径栏默认为可点击分段面包屑（点击空白/编辑图标或非输入态按 `Ctrl+L` 切换路径输入），右侧提供两态联动开关（已联动 / 独立浏览）及一键对齐按钮（回到终端目录 / 终端切到此目录）。
- 支持跨标签文件拖拽：文件拖到其他文件标签上松手直接移动到目标目录；文件拖到非激活终端标签上悬停 350ms 自动切换标签，直接松手向该终端插入绝对路径。工作台支持 `Alt+1`–`Alt+9` 切换终端标签。
- 工作台与画板交互扩展：
  - 预览区支持多文件标签（保留各文本标签未保存草稿、关闭前二次确认、3D 复用单 WebGL 上下文）、标题展示相对父目录路径、双击正文进入编辑态、以及一键「定位到文件管理器」和「发送到画板」。文件管理器再次双击已打开文件时会刷新该文件所在目录的元数据；若 `mtime` 或大小变化且该预览标签没有未保存编辑，则自动重载文本或结构预览，未保存草稿不会被覆盖。
  - Tail 面板（`LogViewer.vue`）支持锁定当前日志文件（不再跟随文件选择）、自动追底（上滚自动暂停并显示回底按钮）与关键词行过滤。
  - 文件工具栏支持目录内即时筛选（非输入态按 `/` 聚焦）与工作区常用目录收藏（`preferences.workspace.favoritePaths`，在工作台路径栏和画板工具栏共享）。
  - 队列面板（`QueueStatus.vue`）在工作台模式下提供右键直达「在新终端打开目录」「在独立文件标签打开」「在 Tail 锁定作业日志」，右侧队列标签显示运行/排队计数徽章并在活跃作业结束时给出一键提示。
  - 工作台与无边画板支持「发送到画板」（文件管理器右键或预览顶栏触发，经 `App.vue` 切至画板并打开/复用对应窗口）。

### `POST /api/client-cache/heartbeat`

刷新当前 `client_id` 的 `last_seen_at`。前端启动时调用一次，之后每 5 到 10 分钟调用一次。

### `DELETE /api/client-cache`

清理当前请求头 `X-ChemSSH-Client-Id` 对应的缓存目录。该接口不接受前端传入路径，只删除服务端解析出的 `cache/<client_id>/`。

设置页“清理当前缓存”会调用该接口，同时清理前端本地兜底缓存，然后刷新页面，让工作台布局、tail 行数、画板列表和窗口布局回到默认值。

响应：

```json
{
  "success": true,
  "client_id": "client_xxx",
  "removed": true
}
```

## 前端窗口交互协议

### 无边画板

顶部“画板”视图由 `frontend/src/views/CanvasBoard.vue` 实现，窗口外壳由 `frontend/src/components/canvas/CanvasWindow.vue` 统一管理。画板状态保存在 client cache 的 `boards.json` 中。

第一版画板窗口类型：

| 类型 | 当前行为 |
| --- | --- |
| `file-manager` | 渲染画板文件管理器窗口，可浏览目录并把文件拖给其它窗口 |
| `queue` | 渲染 `QueueStatus.vue`，队列仍可打开作业工作目录 |
| `tail` | 渲染 `LogViewer.vue`，保存路径和 tail 行数 |
| `terminal` | 渲染 `TerminalPanel.vue`，窗口 resize 后触发 terminal fit |
| `preview` | 渲染画板预览窗口，复用 `FilePreview.vue`、文本读取/保存、图片读取和 ASE 结构预览接口 |
| `plugin` | 渲染插件 iframe 窗口，可选择插件 panel，激活后发送 `chemssh:plugin:init` |

窗口布局使用画布坐标，而不是屏幕像素。保存字段包括：

- `x`、`y`：画布坐标。
- `width`、`height`：窗口尺寸。
- `zIndex`：窗口层级。
- `payload`：窗口类型自己的轻量状态，例如 tail 的 `{ path, lines }`。

`file-manager` 窗口的 `payload.path` 保存当前目录。画板文件管理器复用工作台的完整工具栏能力：刷新、上级目录、新建文件、新建文件夹、显示隐藏文件、上传文件/文件夹、下载、重命名和删除。外部文件拖拽上传只在具体文件管理器窗口内响应，目标目录就是该窗口当前目录，便于多个文件管理器并存时选择上传位置。双击目录进入目录；双击文件统一打开 `preview` 窗口。文件树加载中使用不拦截鼠标的轻量指示；目录刷新期间的快速双击会在加载完成后按最后点击位置打开当前条目。Tail 窗口不由双击文件触发，而是和工作台一样由当前文件选择驱动：绑定文件管理器后，选中非图片文件会更新对应 Tail 路径。

`preview` 窗口的 `payload.path` 保存当前文件。从文件管理器打开或从内部文件拖拽打开时还会保存 `payload.previewType` 与 `payload.format`，预览窗口优先使用后端文件类型判定结果，再按文件名和扩展名兜底判断结构文件；大文件沿用现有确认流程。预览大窗口与 Terminal 大窗口一致，使用 `Teleport to="body"` 加 `position: fixed; inset: 0` 覆盖整个页面，不使用 Element Plus fullscreen dialog。

`plugin` 窗口保存 `pluginId`、`panelId`、`assetUrl`、`apiBase` 和标题。iframe 加载后接收：

```json
{
  "type": "chemssh:plugin:init",
  "version": 1,
  "pluginId": "plugin_id",
  "panelId": "panel_id",
  "instanceId": "window_xxx",
  "locale": "zh",
  "theme": "light",
  "apiBase": "/api/plugins/plugin_id/api",
  "assetBase": "/api/plugins/plugin_id/assets",
  "authToken": "当前会话 token，未配置时为 null",
  "initialFile": null
}
```

插件 iframe 如果自己调用 `apiBase` 下的接口，应在启用 token 鉴权时发送 `Authorization: Bearer <authToken>`。宿主也会在带 token 加载插件 asset 时写入 `chemssh_token` HttpOnly cookie，便于同源 iframe 的后续请求通过鉴权；插件仍应优先显式使用 `authToken`，避免依赖第三方 cookie 策略。

画板 UI 要保持工具化和低干扰：浅色点阵背景、贴边工具栏、图标按钮加 tooltip、窗口薄边框和不超过 8px 的圆角。多窗口、窄屏和不同缩放比例下不得出现文字溢出或控件重叠。

### 文件拖拽 payload

文件管理器长按文件行后进入“文件拖拽”模式；普通按住拖动仍用于多选。拖拽实现集中在：

- 写入端：`frontend/src/components/FileTree.vue`
- 协议工具：`frontend/src/api/fileDrag.ts`
- 终端接收端：`frontend/src/components/terminal/TerminalPanel.vue`
- 预览接收端：`frontend/src/views/Workspace.vue`

拖拽时会写入以下 `DataTransfer` 类型：

| 类型 | 内容 | 用途 |
| --- | --- | --- |
| `application/x-chemssh-files` | JSON payload | chemssh 内部窗口优先读取 |
| `application/x-chemssh-file-paths` | JSON string array | 轻量路径列表备用 |
| `text/plain` | ` /abs/a /abs/b` | 拖到终端或其他文本输入 |
| `text/uri-list` | 下载 URL | 拖到浏览器外部触发下载 |
| `DownloadURL` | Chrome 下载拖拽格式 | 外部下载兼容增强 |

写入端设置 `effectAllowed="copyMove"`：拖到终端、预览或浏览器外部仍按原来的 copy/download 行为处理；拖回文件管理器目录行时，只有合法目标文件夹会 `preventDefault()` 并设置 `dropEffect="move"`，其它行和空白区域保持浏览器默认禁止图标。

JSON payload：

```json
{
  "source": "chemssh:file-manager",
  "version": 1,
  "paths": ["/workspace/project/a.xyz"],
  "items": [
    {
      "name": "a.xyz",
      "path": "/workspace/project/a.xyz",
      "type": "file",
      "size": 128,
      "mtime": "2026-05-25T10:00:00",
      "extension": ".xyz",
      "preview_type": "structure",
      "format": "xyz"
    }
  ]
}
```

新增窗口如果要接收文件拖拽，推荐这样写：

```ts
import { hasChemSSHFileDrag, readChemSSHFileDrag } from '../api/fileDrag'

function handleDragOver(event: DragEvent) {
  if (!hasChemSSHFileDrag(event)) return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
}

function handleDrop(event: DragEvent) {
  const payload = readChemSSHFileDrag(event.dataTransfer)
  if (!payload) return
  event.preventDefault()
  // payload.paths 是绝对路径列表；payload.items 带文件类型与预览类型。
}
```

### 推荐的窗口行为

- 文件管理器 -> 浏览器外部：打开 `text/uri-list` 中的下载 URL。单文件直接下载，多文件或目录下载 zip。
- 文件管理器 -> 浏览器外部拖拽目录时，即使只拖了一个目录，也使用 `download-selection` 返回 zip。
- 文件管理器 -> 当前目录另一个文件夹：长按文件行进入内部文件拖拽后，可拖动当前选择的多个文件/文件夹到目录行。合法目标目录会高亮并以 move 光标提示；松开后先读取目标目录，若有同名项则使用和上传一致的冲突弹窗选择覆盖、跳过、添加 `.new` 后缀或取消，然后调用 `movePaths(paths, targetDirectory, entries)`，也就是 `POST /api/files/move`。文件行、空白区域、选中的目标目录、自身/子目录等非法位置不接收目录行移动 drop，保留默认禁止图标。画板文件管理窗口在内部拖拽期间还会显示当前目录悬浮投放区：一个用于移动到该窗口当前目录，另一个用于复制到该窗口当前目录。复制区使用 `copyPaths(paths, targetDirectory, entries)`，也就是 `POST /api/files/copy`；同名冲突仍使用覆盖、跳过、添加 `.new` 后缀或取消。拖到画板文件管理窗口的非目录行或空白区域时，会按移动到该窗口当前目录处理，类似 SFTP pane 级 drop 行为；目录行仍作为更精确的移动目标优先处理，复制只通过复制悬浮区触发。外部文件拖入画板文件管理窗口时显示留有少量边距的窗口级圆角“松开以上传文件”遮罩，目标目录就是该窗口当前目录，不支持直接拖拽上传到列表中的子文件夹。
- 文件管理器 -> 终端：向当前 tab 输入 ` ${paths.join(' ')}`，不自动回车。
- 文件管理器 -> 预览：只打开第一个路径，并切换到预览面板。
- 预览面板统一使用结构/文本切换窗口；结构与文本子视图保活，文件管理器切换目录不会清空当前预览目标，打开普通文件时进入文本视图，只有当前目标可作为结构预览时才显示结构切换入口。结构加载和重绘期间会在旧结构上显示非阻塞半透明遮罩；继续打开下一个结构会取消上一条结构 preview 请求，并且旧响应不能覆盖新状态。此竞态保护同时适用于工作台预览面板和画板预览窗口：两者都使用 `previewRequestSerial` 递增请求代号和 `AbortController` 取消未完成结构请求，旧响应返回后会检查当前 request id 是否仍是最新的，不匹配则直接丢弃。预览器工具栏提供“大窗口打开”按钮，使用与 Terminal 一致的 `Teleport to="body"` 固定全页层复用当前结构或文本预览器，适合临时放大查看而不改变当前文件选择。
- 文件管理器 -> 插件结构 provider：如果插件 UI 已加载并注册 active preview provider，文件管理器可先调用插件 `probe`，匹配成功后把插件 `StructureSource` 和文件路径发送到现有预览窗口。画板预览窗口同样支持插件 preview provider：`CanvasPluginWindow.vue` 接管插件注册/注销消息并上报 `CanvasBoard.vue`，画板通过共享的 `previewProviders` 状态把 provider 传递给 `CanvasFileManagerWindow.vue` 和 `CanvasPreviewWindow.vue`。预览窗口打开文件时会先尝试 resolve 匹配的 provider，命中后使用 provider 的 `StructureSource` 替代默认 ASE 数据源。
- 文件管理器图标：已加载插件注册 active preview provider 后，文件列表会用 `accepts.extensions`、`accepts.filenames`、`accepts.preview_types` 做轻量匹配；匹配到的文件显示与结构文件一致的小眼睛图标。列表渲染阶段不调用 `probe`，真实可预览性仍在双击打开时确认。
- 文件管理器 -> 新模块：默认读取 `application/x-chemssh-files`。如果模块只需要路径，使用 `payload.paths`；如果需要判断结构/文本/目录，使用 `payload.items[*].preview_type` 和 `type`。
- 文件管理器右键菜单：工作台和画板共用「打开」「用记事本打开」两个本地操作。缺少对应 Launcher Bridge 能力时显示内置「预览」或「编辑」，其中「编辑」仅适用于后端标记为文本的文件。右键可复制当前选择的第一个绝对路径；分隔线之后是「复制 / 压缩 / 解压 / 重命名 / 删除」。主菜单和子菜单分别限制在视口内，子菜单不受主菜单滚动区域裁切。「压缩」子菜单只列出已安装工具支持的格式；「解压」按后端返回的可用后缀启用。
- 文件列表键盘焦点：从空白区域开始框选时，`FileTree` 显式聚焦可程序聚焦的列表主体（`tabindex="-1"`，`preventScroll: true`），确保从终端切回后第一次按 Delete 就能对当前多选弹出删除确认。主体仅处理自身的 keydown，文件行沿用行级处理，避免冒泡重复触发；不添加全局 Delete 监听，终端和输入框保留各自按键行为。
- 文件管理器空白处右键菜单：`FileTree` 在根元素拦截 `contextmenu`，对 `.file-row` 以外的目标发出 `blank-context-menu` 事件（行内右键仍走行菜单），因此不再弹出浏览器自带菜单。菜单项为「全选 / 刷新 / 粘贴 / 复制文件夹路径 / 新建（二级菜单：新建文件夹、新建文件）」；「粘贴」用 `prepareMoveEntries` + `promptCopyConflict` 处理同名冲突后调用 `copyPaths`，把剪贴板里的文件复制到当前目录，所以可以先复制、切换目录再粘贴；剪贴板是跨窗口共享的，工作台与画板文件管理窗口之间同样可以粘贴。
- 文件管理器键盘操作（`FileTree.vue`，事件挂在行上，多实例互不干扰）：`↑`/`↓`、`Home`/`End`、`PageUp`/`PageDown` 移动焦点（带 `Shift` 扩展选择、带 `Ctrl/Cmd` 只移动焦点），`Space` 切换当前行，`Ctrl/Cmd+A` 全选，`Esc` 清空选择，`Enter` 打开，`Delete` 触发 `delete` 事件交给父级确认删除。
- 文件管理器选择收敛：多选后普通单击其中一个已选行，会在 `click` 阶段把选择收敛为该行（`pendingSelectionCollapse`）；`mousedown` 阶段不收敛，保证拖拽整组、长按拖出仍然作用于全部选择。拖拽、Ctrl/Shift 选区和清空选择都会清掉该标记。
- 文件管理器点击与滚动：普通单击文件行只聚焦/选中该行，不会为了“滚入可视区”调整列表滚动位置，避免行在按下后从指针下方滑走；按住拖动进入区域多选必须伴随真实指针位移，滚动或虚拟列表重渲染导致的 `mouseenter` 不得开启区域选择。列表滚动只由滚轮、滚动条和键盘导航（`↑`/`↓`/`Home`/`End`/`PageUp`/`PageDown`）触发。
- 文件管理器虚拟行几何：行槽位固定为 36px 行高 + 上下各 1px 外边距 = 38px，`.file-list-body` 使用 flex 列布局阻止外边距折叠，避免实际行距小于计算值。`FileTree.vue` 的 `FILE_ROW_SLOT_HEIGHT`、`FILE_BODY_CONTENT_TOP` 与 `styles.css` 必须同步修改，否则点击定位、框选命中和滚动到行都会偏移。
- 外部文件 -> 工作区：根 `Workspace.vue` 只在 `DataTransfer.types` 包含 `Files` 时触发上传，避免和内部文件拖拽冲突。

### 给新增模块的实现提示

- 不要解析 DOM 文本来拿路径；始终读取拖拽 payload 或调用文件 API。
- 组件需要“打开文件”时，优先接受绝对路径字符串，再由父级决定调用 `readFile`、`readAsePreview` 或目录打开。
- 插件预览 provider 的类型与轻量匹配工具在 `frontend/src/api/filePreviewProviders.ts`；文件列表组件通过 `previewProviders` 属性接收当前 active providers。
- 需要下载时优先使用 `downloadUrl(path)` 或 `downloadSelectionUrl(paths)`，不要硬编码接口地址。
- 需要预览结构时，先看 `preview_type === 'structure'`，同时兼容 VASP 强制文件名。
- VASP 强制结构文件名由后端 `crates/chemssh-server/src/file_types.rs` 统一判断：文件名（不区分大小写）只要包含 `POSCAR`、`CONTCAR`、`XDATCAR`、`OUTCAR` 任一子串就按结构候选处理，不要求词边界或分隔符，例如 `XDATCAR2`、`case_CONTCAR_001`、`case_xdatcar_backup`、`POSCAR.bak`、`goodCONTCAR`、`MYPOSCAR.bak` 都算结构。只要文件名包含这些片段，即使带 `.txt` 等文本扩展也按结构候选处理，例如 `notes_about_POSCAR.txt`。代价是文件名中偶然包含这些词的非结构文件也会被判为结构。
- VASP XML 结构预览仅对 `vasp.xml` / `vasprun.xml` 返回 `format: "vasp-xml"`；普通 `.xml` 文件按文本预览处理。
- 大文件预览必须走确认流程，确认后才使用 `force=true`。
- 所有路径展示可以是绝对路径；所有后端请求仍会做工作区越界校验。
