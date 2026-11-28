//! aacode-cli：纯 ACP 客户端。
//!
//! 只做一件事：连一个外部 ACP agent，发 prompt，把 `session/update`
//! 投影成 thread entries 打印出来。不读设置、不连自研 agent。
//!
//! ```bash
//! aacode-cli acp <agent 命令> <prompt...>
//! ```

mod acp;

const USAGE: &str = "\
aacode-cli — ACP 客户端

用法:
  aacode-cli acp <agent 命令> <prompt...>   # 连外部 ACP agent
";

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [subcommand, agent, rest @ ..] if subcommand == "acp" => {
            acp::run(agent, &rest.join(" ")).await
        }
        _ => {
            print!("{USAGE}");
            return;
        }
    };
    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}
