//! aacode-cli：纯 ACP 客户端。
//!
//! 只做一件事：连一个外部 ACP agent，发 prompt，把 `session/update`
//! 投影成 thread entries 打印出来。不读设置、不连自研 agent。
//!
//! ```bash
//! aacode-cli acp [--cwd PATH] [--env K=V]... <agent 命令> <prompt...>
//! ```

mod acp;
mod clients;
mod remote;
mod session_file;

use std::path::PathBuf;

use acp_runtime::AcpAgentSpec;

const USAGE: &str = "\
aacode-cli — ACP 客户端

用法:
  aacode-cli acp [选项] <agent 命令>          # 进入交互式多轮对话

选项:
  --cwd <PATH>          子进程工作目录（与 ACP session cwd 分开）
  --env <K=V>           传给子进程的环境变量，可重复
  --env-clear           不继承当前环境变量，只保留 --env
  --no-process-group    关闭独立进程组（不推荐：wrapper 可能残留 agent）
  --session <NAME>      恢复/保存本地会话记录（agent 的 session id）
  remote --host <ADDR> --code <CODE>   连 aacode-server
  clients [revoke <ID>] [--host <ADDR>] [--code <CODE>]   列出/撤销已配对客户端
  --                    之后的内容全部当作 prompt
";

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // 管理子命令不是 ACP 会话：单独分派，不经过下面的 agent 参数解析。
    if args.first().map(String::as_str) == Some("clients") {
        if let Err(error) = clients::run(&args[1..]).await {
            eprintln!("error: {error}");
            std::process::exit(1);
        }
        return;
    }
    let result = match parse(&args) {
        Ok(Some((spec, session_name, prompt))) => {
            if let Some(rest) = prompt.strip_prefix("remote:") {
                let mut parts = rest.splitn(2, '|');
                let host = parts.next().unwrap_or("");
                let code = parts.next().unwrap_or("");
                remote::run(host, code).await
            } else {
                acp::run_session(&spec, session_name.as_deref()).await
            }
        }
        Ok(None) => {
            print!("{USAGE}");
            return;
        }
        Err(error) => {
            eprintln!("error: {error}\n\n{USAGE}");
            std::process::exit(1);
        }
    };
    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

/// 返回 `None` = 没有参数，打印 usage。prompt 可为空（REPL 模式）。
fn parse(args: &[String]) -> Result<Option<(AcpAgentSpec, Option<String>, String)>, String> {
    if args.is_empty() {
        return Ok(None);
    }
    if args[0] == "remote" {
        let mut host: Option<String> = None;
        let mut code: Option<String> = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--host" => {
                    i += 1;
                    host = args.get(i).cloned();
                }
                "--code" => {
                    i += 1;
                    code = args.get(i).cloned();
                }
                other => return Err(format!("remote 未知参数 `{other}`")),
            }
            i += 1;
        }
        let host = host.ok_or("remote 需要 --host <ADDR>")?;
        let code = code.ok_or("remote 需要 --code <CODE>")?;
        return Ok(Some((AcpAgentSpec::new(""), None, format!("remote:{host}|{code}"))));
    }
    if args[0] != "acp" {
        return Err(format!("未知命令 `{}`（只支持 acp / remote）", args[0]));
    }

    let mut session_name: Option<String> = None;
    let mut spec: Option<AcpAgentSpec> = None;
    let mut prompt_parts: Vec<String> = Vec::new();
    let mut index = 1;
    let mut literal_prompt = false;

    while index < args.len() {
        let arg = &args[index];
        if literal_prompt {
            prompt_parts.push(arg.clone());
            index += 1;
            continue;
        }
        match arg.as_str() {
            "--" => {
                literal_prompt = true;
                index += 1;
            }
            "--cwd" => {
                let value = next_value(args, &mut index, "--cwd")?.to_owned();
                index += 1; // 跳过刚消费的值
                ensure_spec(&mut spec)?.cwd = Some(PathBuf::from(value));
            }
            "--session" => {
                let value = next_value(args, &mut index, "--session")?.to_owned();
                index += 1;
                session_name = Some(value);
            }
            "--env-clear" => {
                ensure_spec(&mut spec)?.extend_env = false;
                index += 1;
            }
            "--no-process-group" => {
                ensure_spec(&mut spec)?.process_group = false;
                index += 1;
            }
            "--env" => {
                let value = next_value(args, &mut index, "--env")?.to_owned();
                index += 1; // 跳过刚消费的值
                let (name, val) = value
                    .split_once('=')
                    .ok_or("--env 需要 K=V 形式".to_owned())?;
                if name.is_empty() {
                    return Err("--env 的键不能为空".to_owned());
                }
                ensure_spec(&mut spec)?.env.insert(name.to_owned(), val.to_owned());
            }
            _ if arg.starts_with('-') => {
                return Err(format!("未知选项 `{arg}`"));
            }
            _ if spec.as_ref().is_none_or(|spec| spec.command.is_empty()) => {
                // 选项可能出现在 agent 命令之前；此时 spec 已存在但 command 为空。
                let parsed = AcpAgentSpec::from_command(arg);
                let current = ensure_spec(&mut spec)?;
                current.command = parsed.command;
                current.args = parsed.args;
                index += 1;
            }
            _ => {
                prompt_parts.push(arg.clone());
                index += 1;
            }
        }
    }

    let spec = spec.ok_or("acp 需要 <agent 命令>")?;
    let prompt = prompt_parts.join(" ");
    Ok(Some((spec, session_name, prompt)))
}

fn next_value<'a>(args: &'a [String], index: &mut usize, name: &str) -> Result<&'a str, String> {
    *index += 1;
    args.get(*index)
        .map(String::as_str)
        .ok_or_else(|| format!("{name} 后面需要一个值"))
}

fn ensure_spec(spec: &mut Option<AcpAgentSpec>) -> Result<&mut AcpAgentSpec, String> {
    // 选项可以出现在 agent 命令之前；此时先建一个空 spec，后面再填 command。
    if spec.is_none() {
        *spec = Some(AcpAgentSpec::new(""));
    }
    Ok(spec.as_mut().expect("刚填过"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn parses_all_options_before_agent() {
        let (spec, _session, prompt) = parse(&argv(&[
            "acp",
            "--cwd",
            "/tmp",
            "--env",
            "RUST_LOG=debug",
            "--env-clear",
            "--no-process-group",
            "rig acp",
            "--",
            "hello world",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(spec.command, "rig");
        assert_eq!(spec.args, ["acp"]);
        assert_eq!(spec.cwd.as_deref(), Some(std::path::Path::new("/tmp")));
        assert_eq!(spec.env.get("RUST_LOG").map(String::as_str), Some("debug"));
        assert!(!spec.extend_env);
        assert!(!spec.process_group);
        assert_eq!(prompt, "hello world");
    }

    #[test]
    fn session_option_is_parsed() {
        let (spec, session, prompt) = parse(&argv(&[
            "acp", "--session", "demo", "rig", "hello",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(spec.command, "rig");
        assert_eq!(session.as_deref(), Some("demo"));
        assert_eq!(prompt, "hello");
    }

    #[test]
    fn options_are_parsed_anywhere_unless_after_double_dash() {
        let (spec, _session, prompt) = parse(&argv(&["acp", "rig", "--cwd", "/tmp", "hello"]))
            .unwrap()
            .unwrap();
        assert_eq!(spec.command, "rig");
        assert_eq!(spec.cwd.as_deref(), Some(std::path::Path::new("/tmp")));
        assert_eq!(prompt, "hello");

        let (spec, _session, prompt) = parse(&argv(&["acp", "rig", "--", "--cwd", "/tmp"]))
            .unwrap()
            .unwrap();
        assert_eq!(spec.cwd, None);
        assert_eq!(prompt, "--cwd /tmp");
    }
}
