//! `aacode-cli acp`：连一个外部 ACP agent，发一条 prompt，实时打印 thread entries。

use acp_client::{
    AcpAgentSpec, PermissionDecision, PermissionPrompt, ThreadEntry, ThreadState, ToolStatus,
    permission_channels,
};
use tokio::sync::mpsc::unbounded_channel;

pub async fn run_with_spec(spec: &AcpAgentSpec, prompt: &str) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    eprintln!("连接 ACP agent: {} {:?}", spec.command, spec.args);
    eprintln!("发送 prompt: {prompt}");
    eprintln!("Ctrl-C 请求取消当前回合。");

    let (permissions, permission_client) = permission_channels();
    let permission_task = tokio::spawn(async move { answer_permissions(permissions).await });

    let (cancel_tx, cancel_rx) = unbounded_channel();
    let ctrlc_tx = cancel_tx.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("\n取消当前回合…");
            let _ = ctrlc_tx.send(());
        }
    });

    let printed = std::sync::Arc::new(std::sync::Mutex::new(
        std::collections::HashMap::<String, usize>::new(),
    ));
    let callback_printed = std::sync::Arc::clone(&printed);
    acp_client::run_prompt_auto(spec, &cwd, prompt, move |entry| {
        if let ThreadEntry::Assistant { message_id, text } = &entry {
            let mut printed = callback_printed.lock().expect("printed 锁被污染");
            let at = printed.entry(message_id.clone()).or_insert(0);
            if *at < text.len() {
                print!("{}", &text[*at..]);
                use std::io::Write as _;
                let _ = std::io::stdout().flush();
                *at = text.len();
            }
            return;
        }
        println!("{}", render(entry));
    }, std::sync::Arc::new(tokio::sync::Mutex::new(cancel_rx)), Some(std::sync::Arc::new(permission_client)))
    .await
    .map_err(|error| error.to_string())?;
    permission_task.abort();
    println!(); // 增量文本可能没有结尾换行

    Ok(())
}

/// 权限交互：打印选项，读一行用户输入，回送选择。
async fn answer_permissions(mut channels: acp_client::PermissionChannels) {
    while let Some(prompt) = channels.prompt_rx.recv().await {
        show_permission(&prompt);
        let answer = tokio::task::spawn_blocking(read_choice)
            .await
            .unwrap_or_default();
        let decision = match answer.parse::<usize>() {
            Ok(index) if index >= 1 && index <= prompt.options.len() => {
                PermissionDecision::selected(prompt.options[index - 1].id.clone())
            }
            _ => PermissionDecision::cancelled(),
        };
        if channels.decision_tx.send(decision).is_err() {
            break;
        }
    }
}

fn show_permission(prompt: &PermissionPrompt) {
    eprintln!("\n权限请求: {}", prompt.title);
    if let Some(description) = &prompt.description {
        eprintln!("  {description}");
    }
    for (index, option) in prompt.options.iter().enumerate() {
        eprintln!("  [{}] {} ({})", index + 1, option.name, option.kind);
    }
    eprint!("选择 [1-{}]，其它输入=取消: ", prompt.options.len());
}

fn read_choice() -> String {
    use std::io::BufRead as _;
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim().to_owned()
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
