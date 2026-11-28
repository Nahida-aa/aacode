//! `aacode-cli acp`：连外部 ACP agent，交互式多轮对话。

use std::sync::{Arc, Mutex};

use acp_client::{
    AcpAgentSpec, PermissionDecision, PermissionPrompt, SessionInput, ThreadEntry, ToolStatus,
    permission_channels,
};
use tokio::sync::mpsc::unbounded_channel;

pub async fn run_session(spec: &AcpAgentSpec) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    eprintln!("连接 ACP agent: {} {:?}", spec.command, spec.args);
    eprintln!("输入消息开始对话；/exit 退出；Ctrl-C 取消当前回合。");

    let (input_tx, input_rx) = unbounded_channel();
    let input_task = tokio::spawn(read_user_input(input_tx));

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

    let printed = Arc::new(Mutex::new(
        std::collections::HashMap::<String, usize>::new(),
    ));
    let callback_printed = Arc::clone(&printed);

    // 先用 v1 会话循环（opencode 等稳定 agent）；v2 agent 后续接入。
    let result = acp_client::run_session_v1(
        spec,
        &cwd,
        input_rx,
        move |entry| {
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
        },
        Arc::new(tokio::sync::Mutex::new(cancel_rx)),
        Some(Arc::new(permission_client)),
    )
    .await;

    input_task.abort();
    permission_task.abort();
    result.map_err(|error| error.to_string())
}

/// 从 stdin 读行，发给会话循环。
async fn read_user_input(tx: tokio::sync::mpsc::UnboundedSender<SessionInput>) {
    loop {
        let line = tokio::task::spawn_blocking(|| {
            use std::io::BufRead as _;
            let mut line = String::new();
            match std::io::stdin().lock().read_line(&mut line) {
                Ok(0) => None,
                Ok(_) => Some(line.trim_end().to_owned()),
                Err(_) => None,
            }
        })
        .await
        .ok()
        .flatten();

        match line {
            None => {
                let _ = tx.send(SessionInput::Stop);
                break;
            }
            Some(line) if line == "/exit" || line == "/quit" => {
                let _ = tx.send(SessionInput::Stop);
                break;
            }
            Some(line) if line.is_empty() => continue,
            Some(line) => {
                if tx.send(SessionInput::Prompt(line)).is_err() {
                    break;
                }
            }
        }
    }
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

fn render(entry: ThreadEntry) -> String {
    match entry {
        ThreadEntry::UserText(text) => format!("you> {text}"),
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
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_core_entries() {
        assert_eq!(render(ThreadEntry::UserText("hi".into())), "you> hi");
        assert_eq!(
            render(ThreadEntry::ToolCall {
                id: "t1".into(),
                title: "read".into(),
                status: ToolStatus::Completed,
            }),
            "tool[done] read"
        );
    }
}
