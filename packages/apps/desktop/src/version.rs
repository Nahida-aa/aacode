//! 客户端自己的版本与通道。
//!
//! 与服务端版本**互相独立**：两者同格式、各自发布、各自升级，不承诺相等。
//! 版本只用于展示和「谁更新」的提示；能不能通信由 protocol_version 决定。

use aacode_contracts::ServerChannel;

/// 通道：`AACODE_CHANNEL=stable|dev` 显式指定，否则 debug 构建按 dev、release 按 stable。
pub fn channel() -> ServerChannel {
    match std::env::var("AACODE_CHANNEL").ok().as_deref() {
        Some("stable") => ServerChannel::Stable,
        Some("dev") => ServerChannel::Dev,
        _ if cfg!(debug_assertions) => ServerChannel::Dev,
        _ => ServerChannel::Stable,
    }
}

/// `YYYY.M.D`（UTC）；dev 追加 `-dev.H.M`。`AACODE_VERSION` 可整体覆盖。
pub fn app_version() -> String {
    if let Ok(version) = std::env::var("AACODE_VERSION") {
        return version;
    }
    match channel() {
        ServerChannel::Stable => env!("AACODE_BUILD_DATE").to_owned(),
        ServerChannel::Dev => {
            format!("{}-dev.{}", env!("AACODE_BUILD_DATE"), env!("AACODE_BUILD_CLOCK"))
        }
    }
}
