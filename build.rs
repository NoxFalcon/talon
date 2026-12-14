use std::error::Error;

/**
 * 构建脚本：使用内置 `protoc` 编译 `proto/` 子模块中的 Protobuf 协议定义。
 *
 * @return 编译成功返回 `Ok(())`
 */
fn main() -> Result<(), Box<dyn Error>> {
    let proto_file = "proto/noxfalcon/talon/v1/talon.proto";
    println!("cargo:rerun-if-changed={proto_file}");

    let protoc = protoc_bin_vendored::protoc_bin_path()?;
    let mut config = prost_build::Config::new();
    config.protoc_executable(protoc);
    config.compile_protos(&[proto_file], &["proto"])?;
    Ok(())
}
