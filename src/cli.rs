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
     * 可选任务工作目录路径，优先读取 `--work-dir` / `--work`，其次读取 `NOXFALCON_WORK_DIR`。
     */
    #[arg(
        long,
        visible_alias = "work",
        env = "NOXFALCON_WORK_DIR",
        global = true,
        value_name = "DIR",
        help = "Task working directory (overrides config.toml)",
        long_help = None
    )]
    pub work_dir: Option<PathBuf>,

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
    #[command(about = "Run the talon daemon in the foreground", long_about = None)]
    Daemon,

    /**
     * 通过本地 IPC 驱动运行中的守护进程向 engine 注册当前设备。
     */
    #[command(about = "Register this device with NoxFalcon Engine", long_about = None)]
    Register {
        /**
         * 管理员签发的一次性设备注册码。
         */
        #[arg(
            long,
            value_name = "TOKEN",
            help = "One-time enrollment token issued by Engine",
            long_help = None
        )]
        token: String,

        /**
         * engine 服务端基础 URL。
         */
        #[arg(
            long,
            value_name = "URL",
            help = "Engine base URL (e.g. http://localhost:8080)",
            long_help = None
        )]
        url: String,

        /**
         * 可选设备显示名称，未指定时使用本机主机名。
         */
        #[arg(
            long,
            value_name = "NAME",
            help = "Device display name (defaults to machine hostname)",
            long_help = None
        )]
        name: Option<String>,
    },

    /**
     * 通过本地 IPC 查询运行中守护进程的状态。
     */
    #[command(about = "Show running daemon status", long_about = None)]
    Status,
}
