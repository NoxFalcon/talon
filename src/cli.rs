use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::context::HOME_ENV;

/**
 * talon 命令行参数定义。
 */
#[derive(Debug, Parser)]
#[command(
    name = "talon",
    version,
    about = "NoxFalcon device agent",
    long_about = None
)]
pub struct Cli {
    /**
     * 运行时主目录路径，优先读取 `--home`，其次读取 `NOXFALCON_HOME`。
     */
    #[arg(
        long,
        env = HOME_ENV,
        global = true,
        value_name = "DIR",
        help = "Runtime home directory (overrides NOXFALCON_HOME)",
        long_help = None
    )]
    pub home: Option<PathBuf>,

    /**
     * 具体执行的子命令。
     */
    #[command(subcommand)]
    pub command: Command,
}

/**
 * talon 支持的子命令集合。
 */
#[derive(Debug, Subcommand)]
pub enum Command {
    /**
     * 在前台启动守护进程，供系统服务管理器托管。
     */
    #[command(about = "Run the talon daemon in the foreground")]
    Daemon,

    /**
     * 通过本地 IPC 查询运行中守护进程的状态。
     */
    #[command(about = "Show running daemon status")]
    Status,
}
