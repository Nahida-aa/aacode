//! 客户端本地键值存储。
//!
//! 只做「按 key 读写一段文本」：目录、凭据的结构和语义留在 `aacode_connection`，
//! 这里不认识任何业务字段。接口异步（需求 R9）：浏览器端只有异步存储，
//! native 的文件实现只是同形状下的具体实现，调用方不用为平台写两套代码。
//!
//! `key` 由调用方定（runtime 用 `connections` / `credentials`），实现只负责把它
//! 变成文件名或 IndexedDB 的 item key。

#[cfg(all(feature = "file", feature = "web"))]
compile_error!(
    "feature \"file\" 与 \"web\" 互斥：浏览器端用 --no-default-features --features web"
);

#[cfg(all(feature = "web", not(target_arch = "wasm32")))]
compile_error!("feature \"web\" 只在 wasm32 上可用");

#[cfg(all(feature = "file", target_arch = "wasm32"))]
compile_error!(
    "feature \"file\" 不支持 wasm32：请用 --no-default-features --features web"
);

use std::future::Future;

/// 按 key 读写整份文本。
///
/// 不约束 `Send`：浏览器端的 future 不是 `Send`，加了约束就写不出实现。
/// 也没有 `dyn` 用法：调用方按泛型拿具体实现（目录很小，不需要对象）。
pub trait Storage: Clone {
    /// 读一份文本；不存在返回 `Ok(None)`（不是错误）。
    fn load(&self, key: &str) -> impl Future<Output = Result<Option<String>, String>>;

    /// 覆盖写入整份文本。
    fn save(&self, key: &str, value: &str) -> impl Future<Output = Result<(), String>>;
}

#[cfg(feature = "file")]
mod file;
#[cfg(feature = "file")]
pub use file::FileStorage;

#[cfg(feature = "web")]
mod web;
#[cfg(feature = "web")]
pub use web::IndexedDbStorage;
