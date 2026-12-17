mod cli;
mod config;
mod context;
mod daemon;
mod engine_client;
mod identity;
mod ipc;
mod protocol;
mod registration;
mod shell;
mod workspace;
mod ws;

use std::process;

use anyhow::{Result, bail};
use clap::Parser;
use tracing::error;
use tracing_subscriber::EnvFilter;

use crate::cli::{Cli, Command};
use crate::config::TalonConfig;
use crate::context::{HOME_ENV, TalonHome};
use crate::identity::DeviceIdentity;
use crate::ipc::{IpcRequest, IpcResponse, send_request};

/**
 * NoxFalcon 设备代理（talon）进程入口。
 */
#[tokio::main]
async fn main() {
    init_tracing();

    let cli = Cli::parse();
    if let Err(err) = run(cli).await {
        error!("{err:#}");
        process::exit(1);
    }
}

/**
 * 初始化全局 `tracing` 日志订阅器，默认级别为 `info`，可通过 `RUST_LOG` 覆盖。
 */
fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
}

/**
 * 解析命令行参数并分发至对应子命令。
 *
 * @param cli 已解析的命令行参数
 * @return 执行成功返回 `Ok(())`，失败返回 `anyhow::Error`
 */
async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Daemon => {
            let Some(raw_home) = cli.home.as_deref() else {
                bail!("Home directory is required: pass --home <DIR> or set {HOME_ENV}");
            };
            let home = TalonHome::init(raw_home)?;
            let config = TalonConfig::load_or_init_with_override(&home, cli.work_dir.as_deref())?;
            let identity = DeviceIdentity::load_or_generate(&home)?;
            daemon::run(home, &config, identity).await
        }
        Command::Register { token, url, name } => run_register(token, url, name).await,
        Command::Status => run_status().await,
    }
}

/**
 * 通过平台标准本地 IPC 驱动运行中的 daemon 完成设备注册。
 *
 * @param token 一次性设备注册码
 * @param url `engine` 服务端基础 URL
 * @param name 可选设备名称，缺省使用本机主机名
 * @return 注册成功返回 `Ok(())`，失败返回 `anyhow::Error`
 */
async fn run_register(token: String, url: String, name: Option<String>) -> Result<()> {
    let device_name = name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(default_device_name);

    match send_request(&IpcRequest::Register {
        server_url: url,
        enrollment_token: token,
        name: device_name,
    })
    .await?
    {
        IpcResponse::Registered {
            server_url,
            name,
            registered_at,
        } => {
            println!("Registered: true");
            println!("Server: {server_url}");
            println!("Name: {name}");
            println!("Registered at: {registered_at}");
            Ok(())
        }
        IpcResponse::Error { message } => bail!("Daemon error: {message}"),
        other => bail!("Unexpected IPC response: {other:?}"),
    }
}

/**
 * 获取当前主机名作为默认设备显示名称，无法获取时回落为 `talon-device`。
 *
 * @return 默认设备名称
 */
fn default_device_name() -> String {
    let from_env = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());

    if let Some(name) = from_env {
        return name;
    }

    #[cfg(unix)]
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    "talon-device".to_string()
}

/**
 * 通过平台标准本地 IPC 查询运行中的 daemon 状态并输出至标准输出。
 *
 * @return 查询成功返回 `Ok(())`，daemon 未运行或返回错误时返回 `anyhow::Error`
 */
async fn run_status() -> Result<()> {
    match send_request(&IpcRequest::Status).await? {
        IpcResponse::Status {
            home,
            work_dir,
            registered,
        } => {
            println!("Daemon: running");
            println!("Home: {home}");
            println!("Work dir: {work_dir}");
            println!("Registered: {registered}");
            Ok(())
        }
        IpcResponse::Error { message } => bail!("Daemon error: {message}"),
        other => bail!("Unexpected IPC response: {other:?}"),
    }
}
