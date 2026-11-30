//! aacode Web 客户端：浏览器里的远程客户端。
//!
//! 页面由 `aacode-server` 托管（同源），因此 host 默认就是页面地址；配对码只从
//! URL fragment 进（`#token=…`），读到即剥离（需求 R3）。agent 进程留在 server
//! 上，浏览器只发命令、收事件。
//!
//! native 目标只编译条目投影（[`thread`]），这样 `cargo check --workspace` 与
//! `cargo test -p aacode-web` 在开发机上也能跑；真正的 UI/传输/存储都是
//! `cfg(target_arch = "wasm32")`。

#[cfg(target_arch = "wasm32")]
mod app;
#[cfg(target_arch = "wasm32")]
mod pairing;
mod thread;

#[cfg(target_arch = "wasm32")]
fn main() {
    // 先取中文字体再起 iced：第一帧就要用正确的字形，否则会先闪一屏方块。
    wasm_bindgen_futures::spawn_local(async {
        let font = app::load_font().await;
        if let Err(error) = app::run(font) {
            eprintln!("aacode web 启动失败: {error}");
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!(
        "aacode-web 是浏览器端客户端：请用 `trunk build`（或 cargo build --target wasm32-unknown-unknown）构建"
    );
}
