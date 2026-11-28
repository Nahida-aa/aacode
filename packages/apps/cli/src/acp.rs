//! `aacode-cli acp`：连一个外部 ACP agent，发一条 prompt，打印 thread entries。
//!
//! 这是 aacode 作为「纯 ACP 客户端」的第一个纵切。协议核心在 `acp_client`，
//! 这里只做终端前端：参数、流程提示、渲染。

use std::path::PathBuf;

use acp_client::{AcpAgentSpec, ThreadEntry, ThreadState, ToolStatus};

pub async fn run(command: &str, prompt: &str) -> Result<(), String> {
    run_with_spec(&AcpAgentSpec::from_command(command), prompt).await
}

/// 可配置的入口：给未来的 `--cwd` / `--env` 参数用。
pub async fn run_with_spec(spec: &AcpAgentSpec, prompt: &str) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    eprintln!("连接 ACP agent: {} {:?}", spec.command, spec.args);
    eprintln!("发送 prompt: {prompt}");

    let entries = acp_client::spawn_prompt(spec, &cwd, prompt)
        .await
        .map_err(|error| error.to_string())?;

    for entry in entries {
        println!("{}", render(entry));
    }
    Ok(())
}

/// 一行渲染。能读就行，漂亮排版是后面的事。
fn render(entry: ThreadEntry) -> String {
    match entry {
        ThreadEntry::UserText(text) => format!("you> {text}"),
        ThreadEntry::Assistant { text, .. } => format!("agent> {text}"),
        ThreadEntry::ToolCall { id, title, status } => {
            let status = match status {
                ToolStatus::Pending => "pending",
                ToolStatus::InProgress => "running",
                ToolStatus::Completed => "done",
                ToolStatus::Failed => "failed",
                ToolStatus::Cancelled => "cancelled",
            };
            let label = if title.is_empty() { id } else { title };
            format!("tool[{status}] {label}")
        }
        ThreadEntry::ContextCompaction => "--- context compaction ---".to_owned(),
        ThreadEntry::State(ThreadState::Running) => "[running]".to_owned(),
        ThreadEntry::State(ThreadState::RequiresAction) => "[requires action]".to_owned(),
        ThreadEntry::State(ThreadState::Idle { stop_reason }) => {
            format!("[idle: {}]", stop_reason.unwrap_or_else(|| "unknown".into()))
        }
        ThreadEntry::State(ThreadState::Other(state)) => format!("[state: {state}]"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_from_command_carries_cwd_and_env() {
        let spec = AcpAgentSpec::new("agent")
            .cwd("/tmp")
            .env("RUST_LOG", "debug")
            .no_process_group();
        assert_eq!(spec.cwd.as_deref(), Some(std::path::Path::new("/tmp")));
        assert_eq!(spec.env.get("RUST_LOG").map(String::as_str), Some("debug"));
        assert!(!spec.process_group);
    }

    #[test]
    fn renders_the_four_core_entry_kinds() {
        assert_eq!(render(ThreadEntry::UserText("hi".into())), "you> hi");
        assert_eq!(
            render(ThreadEntry::Assistant {
                message_id: "m1".into(),
                text: "hello".into(),
            }),
            "agent> hello"
        );
        assert_eq!(
            render(ThreadEntry::ToolCall {
                id: "t1".into(),
                title: "read_file".into(),
                status: ToolStatus::Completed,
            }),
            "tool[done] read_file"
        );
        assert_eq!(
            render(ThreadEntry::ContextCompaction),
            "--- context compaction ---"
        );
    }
}
