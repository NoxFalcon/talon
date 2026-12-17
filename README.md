# NoxFalcon Talon

**NoxFalcon** 设备代理（Device Agent），负责与 `engine` 服务端控制平面完成设备注册、请求签名认证、工作目录预分配以及本地 Shell 任务执行与实时日志回传。

## 技术栈

- **语言与构建**：Rust（Edition `2024`）/ Cargo
- **异步与通信**：Tokio、tokio-tungstenite（WebSocket）、reqwest、prost（`proto/` 子模块挂载 `NoxFalcon/protocol`）
- **安全与隔离**：Ed25519 请求签名、X25519 密钥交换、Windows DPAPI 本地密钥保护、Job Object / 进程组超时与取消控制

## 核心能力

- **设备注册与心跳**：通过一次性注册码向 `engine` 注册设备并持久化密钥对，建立带签名鉴权的 WebSocket 长连接与周期性心跳上报（OS / 架构 / 版本）。
- **工作目录预分配**：响应 `PrepareWorkspaceRequest`，在 `<work_dir>/workspaces/<pipeline_id>` 路径安全校验后预先创建工作目录。
- **Shell 任务执行与实时流**：响应 `ExecuteShellRequest`（Windows 下经 PowerShell 执行，Unix 下经 `sh` 执行），支持指定工作目录、单步超时控制、逐行增量回传 `ExecuteShellOutputChunk`（`stdout` / `stderr`）以及 `CancelTaskRequest` 进程中止。

## 快速开始

### 1. 构建、检查与测试

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

### 2. 启动守护进程与注册设备

```powershell
# 启动守护进程（需指定主目录存放密钥、配置与注册信息）
.\target\debug\talon.exe --home .talon daemon

# 在另一终端通过本地 IPC 驱动守护进程完成注册
.\target\debug\talon.exe register --token <ENROLLMENT_TOKEN> --url http://localhost:8080 --name win

# 查看当前守护进程与注册状态
.\target\debug\talon.exe status
```

### 3. Linux 安装包（`.deb` / `.rpm`）与 Systemd 服务

安装 `.deb` 或 `.rpm` 后会自动安装 `talon.service`（主目录为 `/var/lib/talon`，工作目录默认为 `/var/lib/talon/work`）：

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now talon

# 向 engine 注册当前节点
sudo talon register --token <ENROLLMENT_TOKEN> --url http://<ENGINE_HOST>:8080 --name <NODE_NAME>
```
