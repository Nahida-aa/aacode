//! 本机能力注入层（对齐 t3code `LocalApi`，见 t3code
//! `packages/contracts/src/ipc.ts` 的 `LocalApi` 契约）。
//!
//! 统一异步契约，按平台用 `cfg` **在编译期选同名 struct 的实现**，不是运行时
//! trait 分叉：web / desktop 是两个独立二进制，编译期就确定目标，调用方直接
//! `LocalApi::new()`，不需要泛型/ dyn。
//!
//! - native：文件存储 + `rfd` 文件夹选择 + 平台外链
//! - wasm：localStorage（同步 API 包成"假 future"，与 t3code 浏览器路径一致）
//!   + `window.open` 兜底

/// 本机能力错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LocalApiError {
    #[error("本机能力不可用：{0}")]
    Unavailable(String),
    #[error("存储失败：{0}")]
    Storage(String),
    #[error("用户取消")]
    Cancelled,
}

// 平台实现整块被 cfg 选中，对外暴露同一个 `LocalApi` 名字和同一组方法。
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::LocalApi;

#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
pub use web::LocalApi;
