//! 墙上时间与定时器。
//!
//! wasm32-unknown-unknown 上没有 OS 时钟、也没有 tokio 的定时器驱动，所以这两件事
//! 必须在这里分平台实现一次，不能散到各模块各写一份（否则浏览器端会在运行时炸）。
//! native 上的行为与此前完全一致：std 时钟 + tokio 定时器。

use std::time::Duration;

/// 毫秒时间戳：只用于退避抖动与「连接稳定了多久」的判断。
pub(crate) fn now_millis() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now() as u64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// 连接目录里给人看的时间：秒级时间戳字符串（与之前的格式一致）。
pub(crate) fn now_timestamp() -> String {
    (now_millis() / 1000).to_string()
}

/// 睡一段时间：native 走 tokio，浏览器走 `setTimeout`。
pub(crate) async fn sleep(duration: Duration) {
    #[cfg(target_arch = "wasm32")]
    gloo_timers::future::TimeoutFuture::new(duration.as_millis().min(u32::MAX as u128) as u32).await;
    #[cfg(not(target_arch = "wasm32"))]
    tokio::time::sleep(duration).await;
}
