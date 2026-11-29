//! 列出某个 ACP agent 设备上的会话。
//! cargo run -p acp_client --example list_sessions -- "opencode acp"
use std::path::PathBuf;
use acp_client::{AcpAgentSpec, list_agent_sessions};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or("用法: list_sessions <agent 命令> [参数...]")?;
    let mut spec = AcpAgentSpec::from_command(&command);
    spec.args.extend(args);
    let sessions = list_agent_sessions(&spec, &PathBuf::from(".")).await?;
    for session in sessions {
        println!("{}  {}  {:?}", session.id, session.cwd, session.title);
    }
    Ok(())
}
