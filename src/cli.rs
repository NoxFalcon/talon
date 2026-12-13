use std::path::PathBuf;

use clap::Parser;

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
        value_name = "DIR",
        help = "Runtime home directory (overrides NOXFALCON_HOME)",
        long_help = None
    )]
    pub home: Option<PathBuf>,
}
