# Changelog

All notable changes to **NoxFalcon Talon** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [v2026.12.17-2241] - 2026-12-17

### Fixed

- 修复 `talon.service` 初始化 `/var/lib/talon/config.toml` 时 systemd 剥离引号导致 TOML 解析失败的问题。
- 为 `ws.rs` 补充 10 秒握手超时、5 秒发送超时、2 秒关闭超时与 75 秒心跳回执活跃检测，解决断线半开后重连与重注册卡死问题。

### Changed

- 新增 `talon.service` Systemd 单元并打包进 `.deb` / `.rpm`，默认工作目录为 `/var/lib/talon/work`。
- 将 `Cargo.toml` 版本号同步为 `2026.12.17-2241`。

## [v2026.12.17] - 2026-12-17

### Added

- **设备代理与长连接通信**：
  - 完成守护进程（`daemon`）、本地标准 IPC（`status` / `register`）、`config.toml` 配置管理、Ed25519/X25519 双密钥对生成与 Windows DPAPI 保护。
  - 实现与 `engine` 的签名握手 WebSocket 长连接、断线指数退避重连及 Protobuf 周期心跳上报。
- **工作目录预分配与 Shell 执行**：
  - 新增 `PrepareWorkspaceRequest` 处理与路径边界安全校验，按 `<work_dir>/workspaces/<pipeline_id>` 预分配流水线工作目录。
  - 实现 `ExecuteShellRequest` 执行器（Windows PowerShell / Unix `sh`），支持指定 `working_dir`、逐行增量流式上报 `ExecuteShellOutputChunk`、单流输出安全截断上限、超时控制及 `CancelTaskRequest` 进程树中止。

### Fixed

- 修复 Windows PowerShell 与子进程输出中文编码乱码问题。
- 修复非 Windows 平台（`ubuntu-latest`）下 `clippy -D warnings` 的 `#[cfg(windows)]` 条件编译告警。

### Changed

- 同步 `proto` 子模块至 `NoxFalcon/protocol` `release` 分支及 tag `v2026.12.17`。
- 将 `Cargo.toml` 版本号同步为 `2026.12.17`。

### CI & Build

- 新增 GitHub Actions 多平台工作流（[ci.yml](.github/workflows/ci.yml)），覆盖 `ubuntu-latest` / `windows-latest` 的 `fmt`、`clippy` 与 `cargo test`。
- 支持多形式 Release 打包输出：`linux-x86_64`（`.tar.gz` / `.deb` / `.rpm`）、`windows-x86_64`（`.zip` / `.exe`）、`macos-arm64`（`.tar.gz`）及 `SHA256SUMS.txt` 校验文件。

### Documentation

- 完善 [README.md](README.md)，补充核心能力说明、多平台构建与校验命令及守护进程启动注册示例。

[v2026.12.17-2241]: https://github.com/NoxFalcon/talon/compare/v2026.12.17...v2026.12.17-2241
[v2026.12.17]: https://github.com/NoxFalcon/talon/commits/v2026.12.17
