//! `aacode-cli acp`：连外部 ACP agent，交互式多轮对话。

use std::sync::{Arc, Mutex};

use acp_runtime::{
    AcpAgentSpec, AgentConnectionStore, ConnectionRequest, SessionCallbacks, SessionInput,
    SessionRequest, elicitation_channels, permission_channels,
};
use acp_types::{ConfigOptionKind,

    AcpThread, ElicitationDecision, ElicitationFieldKind, ElicitationMode, ElicitationPrompt,
    PermissionDecision, PermissionPrompt, ThreadEntry, ThreadState, ToolStatus,
};
use std::path::PathBuf;
use tokio::sync::mpsc::unbounded_channel;

pub async fn run_session(spec: &AcpAgentSpec, session_name: Option<&str>) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;

    // 恢复：用本地记录里的 session id 和 cwd；否则新建并在 agent 报告 id 后保存。
    let resume = match session_name {
        Some(name) => crate::thread_file::load(name)?,
        None => None,
    };
    let resume_id = resume.as_ref().map(|record| record.thread_id.clone());
    let record_cwd = resume.as_ref().map(|record| PathBuf::from(&record.cwd));
    let effective_cwd = record_cwd.as_deref().unwrap_or(&cwd);
    if let Some(record) = &resume {
        eprintln!("恢复会话 {}: {} ({})", session_name.unwrap_or("?"), record.thread_id, record.cwd);
    }

    eprintln!("连接 ACP agent: {} {:?}", spec.command, spec.args);
    eprintln!("输入消息开始对话；/exit 退出；Ctrl-C 取消当前回合。");

    // 连接身份 = agent（CLI 里就是启动命令）；cwd 是会话参数。
    let store = AgentConnectionStore::new();
    let request = ConnectionRequest { agent: spec.command.clone(), spec: spec.clone() };
    let connected = store.connection_for(&request).await?;
    eprintln!("已连接（ACP {}）", connected.protocol().label());

    let (permissions, permission_client) = permission_channels();
    let mut permission_channels = permissions;
    let (elicitation, elicitation_client) = elicitation_channels();
    let mut elicitation = elicitation;
    let session = connected
        .open_session(SessionRequest {
            cwd: effective_cwd.to_path_buf(),
            resume: resume_id,
            fork_from: None,
            permission: Some(permission_client),
            elicitation: Some(elicitation_client),
        })
        .await?;

    if let Some(name) = session_name {
        let command = format!("{} {}", spec.command, spec.args.join(" "));
        let record = crate::thread_file::ThreadRecord {
            agent_command: command,
            thread_id: session.handle.session_id.clone(),
            cwd: crate::thread_file::cwd_string(effective_cwd),
        };
        if let Err(error) = crate::thread_file::save(name, &record) {
            eprintln!("保存 session 记录失败: {error}");
        } else {
            eprintln!("会话已保存为 {name}");
        }
    }

    let input_tx = session.handle.input_tx.clone();
    let cancel_tx = session.handle.cancel_tx.clone();
    let (line_tx, mut line_rx) = unbounded_channel::<String>();
    let line_task = tokio::spawn(read_stdin_lines(line_tx));
    let route_task = tokio::spawn(async move {
        let mut pending_permission: Option<PermissionPrompt> = None;
        loop {
            tokio::select! {
                prompt = permission_channels.prompt_rx.recv() => {
                    match prompt {
                        Some(prompt) => {
                            show_permission(&prompt);
                            pending_permission = Some(prompt);
                        }
                        None => break,
                    }
                }
                elicitation_prompt = elicitation.prompt_rx.recv() => {
                    match elicitation_prompt {
                        Some(prompt) => {
                            let decision = show_elicitation(&prompt);
                            let _ = elicitation.decision_tx.send(decision);
                        }
                        None => break,
                    }
                }
                line = line_rx.recv() => {
                    let Some(line) = line else { break };
                    if let Some(prompt) = pending_permission.take() {
                        let decision = match line.parse::<usize>() {
                            Ok(index) if index >= 1 && index <= prompt.options.len() =>
                                PermissionDecision::selected(prompt.options[index - 1].id.clone()),
                            _ => PermissionDecision::cancelled(),
                        };
                        let _ = permission_channels.decision_tx.send(decision);
                        continue;
                    }
                    let input = if line == "/exit" || line == "/quit" {
                        SessionInput::Stop
                    } else if !line.is_empty() {
                        SessionInput::steer(line)
                    } else {
                        continue;
                    };
                    let stop = input == SessionInput::Stop;
                    if input_tx.send(input).is_err() { break; }
                    if stop { break; }
                }
            }
        }
    });
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("\n取消当前回合…");
            let _ = cancel_tx.send(());
        }
    });

    let printed = Arc::new(Mutex::new(
        std::collections::HashMap::<String, usize>::new(),
    ));
    let callback_printed = Arc::clone(&printed);
    // CLI 只靠 on_entry 回调打印，不要快照；实体仍由这里持有（接口要求调用方持有）。
    let thread = Arc::new(Mutex::new(AcpThread::new()));
    let result = acp_runtime::run_session(
        session,
        thread,
        SessionCallbacks {
            on_entry: Box::new(move |_sequence, entry| {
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
            }),
            on_subagent: None,
            on_config_options: Some(std::sync::Arc::new(|options| {
                // 打印 agent 下发的 model select 完整字段（description / _meta），
                // 便于核对 codebuddy acp 实际提供什么信息。
                for option in &options {
                    if option.category != "model" {
                        continue;
                    }
                    if let ConfigOptionKind::Select { current_value, options } = &option.kind {
                        eprintln!("模型 {} 当前 {:?}:", option.name, current_value);
                        for item in options {
                            eprintln!(
                                "  - value={} name={} description={:?} meta={}",
                                item.value,
                                item.name,
                                item.description,
                                serde_json::to_string(&item.meta).unwrap_or_else(|_| "?".into()),
                            );
                        }
                    }
                }
            })),
        },
        // CLI 不选模型：用 agent 的默认值。
        None,
    )
    .await;

    line_task.abort();
    route_task.abort();
    result.map_err(|error| error.to_string())
}

/// 唯一读取 stdin 的 task：把所有行送进 coordinator。
async fn read_stdin_lines(tx: tokio::sync::mpsc::UnboundedSender<String>) {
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
            Some(line) if line == "/exit" || line == "/quit" => {
                let _ = tx.send(line);
                break;
            }
            Some(line) => {
                if tx.send(line).is_err() {
                    break;
                }
            }
            None => {
                let _ = tx.send("/exit".to_owned());
                break;
            }
        }
    }
}

fn show_elicitation(prompt: &ElicitationPrompt) -> ElicitationDecision {
    use acp_types::ElicitationContentValue;
    match &prompt.mode {
        ElicitationMode::Url { message, url } => {
            eprintln!("\n信息请求: {message}");
            eprintln!("  请在浏览器打开: {url}");
            eprint!("完成后按回车继续，其它输入取消: ");
            let answer = blocking_line();
            if answer.is_empty() {
                ElicitationDecision::Accept(Vec::new())
            } else {
                ElicitationDecision::Cancel
            }
        }
        ElicitationMode::Form { message, fields } => {
            eprintln!("\n信息请求: {message}");
            let mut content = Vec::new();
            for field in fields {
                eprintln!("  {}{}: {}", field.name, if field.required { " *" } else { "" },
                    field.description.as_deref().unwrap_or(""));
                let answer = match &field.kind {
                    ElicitationFieldKind::Enum { values } | ElicitationFieldKind::MultiSelect { values } => {
                        for (i, value) in values.iter().enumerate() {
                            eprintln!("    [{}] {}", i + 1, value);
                        }
                        let answer = blocking_line();
                        match answer.parse::<usize>() {
                            Ok(i) if i >= 1 && i <= values.len() => values[i - 1].clone(),
                            _ => String::new(),
                        }
                    }
                    _ => blocking_line(),
                };
                if answer.is_empty() && field.required {
                    return ElicitationDecision::Decline;
                }
                if !answer.is_empty() {
                    let value = match field.kind {
                        ElicitationFieldKind::Integer => answer.parse::<i64>()
                            .map(ElicitationContentValue::Integer)
                            .unwrap_or_else(|_| ElicitationContentValue::String(answer.clone())),
                        ElicitationFieldKind::Number => answer.parse::<f64>()
                            .map(ElicitationContentValue::Number)
                            .unwrap_or_else(|_| ElicitationContentValue::String(answer.clone())),
                        ElicitationFieldKind::Boolean => ElicitationContentValue::Boolean(
                            matches!(answer.to_lowercase().as_str(), "y" | "yes" | "true" | "1"),
                        ),
                        _ => ElicitationContentValue::String(answer.clone()),
                    };
                    content.push((field.name.clone(), value));
                }
            }
            ElicitationDecision::Accept(content)
        }
    }
}

fn blocking_line() -> String {
    use std::io::BufRead as _;
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim().to_owned()
}

fn show_permission(prompt: &PermissionPrompt) {
    eprintln!("\n权限请求: {}", prompt.title);
    for (index, option) in prompt.options.iter().enumerate() {
        eprintln!("  [{}] {} ({})", index + 1, option.name, option.kind);
    }
    eprint!("选择 [1-{}]，其它输入=取消: ", prompt.options.len());
}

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
        ThreadEntry::Usage(usage) => format!("[usage: {}/{}]", usage.used, usage.size),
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
