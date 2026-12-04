//! aacode-server：远程最小版的独立 server 进程。
//!
//! 内部跑多个 acp_runtime 会话；对外 WebSocket + 配对码。
//! 最小版：LAN/Tailscale 直连、不做公网/后台服务。
//!
//! 这里只做 wiring：启动引导在 `bootstrap`，共享状态在 `state`，
//! HTTP 在 `http`，连接在 `ws`，已认证方法在 `domains/`，认证在 `auth/`。

mod agents;
mod auth;
mod bootstrap;
mod capability_cache;
mod domains;
mod environment;
mod handoff;
mod http;
mod lock;
mod project_registry;
mod settings;
mod thread_store;
mod state;
mod ws;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print!("{}", bootstrap::USAGE);
        return;
    }
    let options = match bootstrap::parse_args(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = bootstrap::run(options).await {
        eprintln!("server 错误: {error}");
        std::process::exit(1);
    }
}
