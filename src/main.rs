mod cli;
mod config;
mod context;
mod identity;
mod ipc;

use std::io;
use std::process;

use anyhow::{Result, bail};
use clap::Parser;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

use crate::cli::Cli;
use crate::config::TalonConfig;
use crate::context::{HOME_ENV, TalonHome};
use crate::identity::DeviceIdentity;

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
        .with_writer(io::stderr)
        .with_target(false)
        .init();
}

/**
 * 解析并初始化运行时主目录。
 *
 * @param cli 已解析的命令行参数
 * @return 执行成功返回 `Ok(())`，失败返回 `anyhow::Error`
 */
async fn run(cli: Cli) -> Result<()> {
    let Some(raw_home) = cli.home.as_deref() else {
        bail!("Home directory is required: pass --home <DIR> or set {HOME_ENV}");
    };
    let home = TalonHome::init(raw_home)?;
    let config = TalonConfig::load_or_init(&home)?;
    let identity = DeviceIdentity::load_or_generate(&home)?;
    info!(
        home = %home,
        work_dir = %config.work_dir().display(),
        public_key = %identity.public_key_base64url(),
        enc_public_key = %identity.enc_public_key_base64url(),
        "NoxFalcon Talon initialized"
    );
    Ok(())
}
