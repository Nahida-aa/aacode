//! 同机免配对码引导：读 server 写下的 `local_server.json`。
//!
//! 文件里有真实 host、environment_id 和本机令牌，GUI 不用猜默认端口，也不会误连
//! 端口上跑的其它服务。远端场景没有这个文件，返回 `None`。
//!
//! 路径由调用方给（桌面端的 `--user-data-dir` 会改写数据根目录，这里不自己猜）。

use std::path::{Path, PathBuf};

use aacode_contracts::LocalBootstrap;

/// 引导文件位置：`$AACODE_LOCAL_SERVER` 优先，否则 `{home}/local_server.json`。
pub fn bootstrap_path(home: &Path) -> PathBuf {
    if let Some(path) = std::env::var_os("AACODE_LOCAL_SERVER") {
        return PathBuf::from(path);
    }
    home.join("local_server.json")
}

/// 读同机引导文件；不存在或损坏时返回 `None`（调用方回退到目录里的远端）。
pub fn local_bootstrap(home: &Path) -> Option<LocalBootstrap> {
    read_bootstrap(&bootstrap_path(home))
}

/// 读指定路径的引导文件。dev 模式用独立文件，避免和稳定版/上一次运行的 server 串台。
pub fn read_bootstrap(path: &Path) -> Option<LocalBootstrap> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<LocalBootstrap>(&text).ok()
}
