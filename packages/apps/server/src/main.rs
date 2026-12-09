//! aacode-server：远程最小版的独立 server 进程。
//!
//! 这里是薄 wiring：解析参数、交给 library 的 `bootstrap::run`。

use aacode_server::bootstrap::{USAGE, parse_args, run};

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print!("{USAGE}");
        return;
    }
    let options = match parse_args(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = run(options).await {
        eprintln!("server 错误: {error}");
        std::process::exit(1);
    }
}
