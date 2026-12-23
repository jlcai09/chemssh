# 发行版打包与发布说明

ChemSSH Rust 版（`0.4.0+`）通过 GitHub Actions 工作流 [`.github/workflows/release.yml`](../.github/workflows/release.yml) 进行多平台构建和发布，不再维护本地 `create-release-archive.sh` 脚本。

## 更新版本号

发布前修改根 [Cargo.toml](../Cargo.toml) 中的 `[workspace.package].version`（并确保 `Cargo.lock` 已同步），例如：

```toml
[workspace.package]
version = "0.4.0"
```

工作流会校验 git tag（去掉前缀 `v`）与 `Cargo.toml` 中的版本完全一致。

## 触发发布

1. **正式发版**：推送匹配版本号的 tag（如 `v0.4.0`），自动触发多平台构建、校验并创建/更新 GitHub Release。
2. **手动演练（推荐在发版前执行）**：在 GitHub Actions 中手动触发 `Release (Multi-Platform)`（`workflow_dispatch`），保持默认 `dry_run: true`，只会构建各平台压缩包并生成 `latest.json` artifact，不会创建 Release。

## 目标平台与老系统兼容

| 目标平台 | 构建环境 | 链接方式 | 说明 |
| --- | --- | --- | --- |
| `x86_64-unknown-linux-musl` | `ubuntu-22.04` + `rust:alpine` | 全静态 musl（`+crt-static`） | 零 glibc 依赖，兼容 CentOS 7（glibc 2.17）等老系统 |
| `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` + `rust:alpine` | 全静态 musl（`+crt-static`） | 零 glibc 依赖 |
| `aarch64-apple-darwin` | `macos-latest` | 系统动态链接（`MACOSX_DEPLOYMENT_TARGET=11.0`） | Apple Silicon |
| `x86_64-apple-darwin` | `macos-latest` | 系统动态链接（`MACOSX_DEPLOYMENT_TARGET=11.0`） | Intel macOS |
| `x86_64-pc-windows-msvc` | `windows-latest` | MSVC（ConPTY via `portable-pty`） | Windows 服务端（`chemssh.exe`） |

- Linux 构建步骤会使用 `readelf` 强制校验二进制不含 `INTERP` 段和 `(NEEDED)` 动态依赖，并执行 `--version` 冒烟测试。
- Windows 构建步骤会校验 `chemssh.exe --version`。

## 产物结构与 `latest.json`

前端（`frontend/dist/`）在 `build-frontend` job 中只构建一次，随后复用到各平台压缩包中。

每个 Release 仅上传各平台的 `.tar.gz`、`.zip` 和 `latest.json`（不单独上传 `.sha256` 文件）：

```text
chemssh-<version>-x86_64-unknown-linux-musl.tar.gz
chemssh-<version>-x86_64-unknown-linux-musl.zip
chemssh-<version>-aarch64-unknown-linux-musl.tar.gz
chemssh-<version>-aarch64-unknown-linux-musl.zip
chemssh-<version>-aarch64-apple-darwin.tar.gz
chemssh-<version>-aarch64-apple-darwin.zip
chemssh-<version>-x86_64-apple-darwin.tar.gz
chemssh-<version>-x86_64-apple-darwin.zip
chemssh-<version>-x86_64-pc-windows-msvc.tar.gz
chemssh-<version>-x86_64-pc-windows-msvc.zip
latest.json
```

压缩包内部顶层目录统一保持为 `chemssh-<version>/`（供 `chemssh-launcher` 解压逻辑使用）：

```text
chemssh-<version>/
├── chemssh
├── frontend/
│   └── dist/
├── plugins/
├── docs/
├── README.md
├── README.zh-CN.md
├── LICENSE
└── config.yaml
```

`latest.json` 记录 `version`、`tag`、`runtime: "rust"`、`deps_fingerprint: "rust-binary"`、`dependencies.strucio`（从 `Cargo.lock` 读取）及 `files` 数组。每个文件条目保留 `name` 和 `sha256`，并附带 `target`、`os`、`arch`、`libc` 字段；`x86_64-unknown-linux-musl` 固定排在首位以兼容只读取首个 `.tar.gz` 的旧版启动器。

## 发布前检查

- [ ] `Cargo.toml` 中 `[workspace.package].version` 与待推送的 `v*` tag 一致
- [ ] `Cargo.lock` 已同步（含 `strucio-core` 版本）
- [ ] 前端构建与 Rust 测试通过
- [ ] 如为首次使用或修改了工作流，先以 `workflow_dispatch`（`dry_run: true`）验证全矩阵构建成功
