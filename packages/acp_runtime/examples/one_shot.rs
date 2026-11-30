//! 连一个外部 ACP agent，发一条 prompt，打印投影后的 thread entries。
//!
//! ```bash
//! cargo run -p acp_runtime --example one_shot -- \
//!   /path/to/simple_agent_v2 "hello"
//! ```


#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or("用法: one_shot <agent 命令> <prompt>")?;
    let prompt = args.next().ok_or("用法: one_shot <agent 命令> <prompt>")?;

    let entries = acp_runtime::spawn_prompt_command(&command, &std::env::current_dir()?, &prompt).await?;
    for entry in entries {
        println!("{entry:?}");
    }
    Ok(())
}
