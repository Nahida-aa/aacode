//! 桌面端自己拉起本机 aacode-server（t3code DesktopBackend 的 ACP-only 版本）。
//!
//! 只支持 ACP：不内置任何 agent 实现，也不猜用哪个 agent。
//! 必须显式提供 agent 配置（`~/.config/aacode/agents.json` 或 `AACODE_AGENT`），
//! 否则明确报错，让用户配置。

use std::path::PathBuf;

use aacode_protocol::LocalBootstrap;
use aacode_remote_client::local_bootstrap;

/// 我们拉起的 server 子进程，进程存活期间必须持有（kill_on_drop 在 Drop 时杀掉）。
static CHILD: std::sync::Mutex<Option<tokio::process::Child>> = std::sync::Mutex::new(None);

/// server 可执行文件：优先环境变量，其次桌面端同目录（开发时是 target/debug），最后 PATH。
fn server_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("AACODE_SERVER_BIN") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.parent()
            .map(|parent| parent.join("aacode-server"))
            .unwrap_or_default();
        if sibling.exists() {
            return sibling;
        }
    }
    PathBuf::from("aacode-server")
}

fn agents_args() -> Result<Vec<String>, String> {
    if let Some(path) = std::env::var_os("AACODE_AGENTS") {
        let path = PathBuf::from(path);
        if !path.exists() {
            return Err(format!("AACODE_AGENTS 指向的文件不存在: {}", path.display()));
        }
        return Ok(vec![format!("--agents={}", path.display())]);
    }
    let default = dirs::config_dir()
        .map(|dir| dir.join("aacode").join("agents.json"))
        .ok_or("无法定位配置目录")?;
    if default.exists() {
        return Ok(vec![format!("--agents={}", default.display())]);
    }
    if let Ok(command) = std::env::var("AACODE_AGENT") {
        let args: Vec<String> = command.split_whitespace()
            .map(str::to_owned)
            .collect();
        if !args.is_empty() {
            return Ok(args);
        }
    }
    // 没有显式配置也 OK：server 会从 PATH 探测常见 ACP agent。
    // 这里保留 default 变量只为上面的默认路径判断。
    let _ = default;
    Ok(Vec::new())
}

/// 若本机 server 已在跑（引导文件有效），直接返回；否则拉起并等它写出引导文件。
pub async fn ensure_local_server() -> Result<LocalBootstrap, String> {
    if let Some(bootstrap) = local_bootstrap().filter(|b| probe_reachable(&b.host)) {
        return Ok(bootstrap);
    }

    let args = agents_args()?;
    let binary = server_binary();
    let mut child = tokio::process::Command::new(&binary)
        .arg("--port=19999")
        .args(&args)
        // 不继承桌面端的 stdout/stderr：否则子进程会让测试/终端一直等管道 EOF。
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("启动 {} 失败: {error}", binary.display()))?;

    // 等 server 写出引导文件（最多 15s）；期间若子进程提前退出，直接报失败。
    for _ in 0..75 {
        match child.try_wait() {
            Ok(Some(status)) => return Err(format!("本机 server 启动即退出: {status}")),
            Ok(None) => {}
            Err(error) => return Err(format!("检查 server 状态失败: {error}")),
        }
        if let Some(bootstrap) = local_bootstrap().filter(|b| probe_reachable(&b.host)) {
            *CHILD.lock().expect("server child 锁被污染") = Some(child);
            return Ok(bootstrap);
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let _ = child.start_kill();
    Err("本机 server 启动超时（15s 内没有写出可用的引导文件）".into())
}

/// 应用退出时调用：杀掉我们拉起的 server（static 里的 Child 不会自动 Drop）。
pub fn stop_local_server() {
    if let Some(mut child) = CHILD.lock().expect("server child 锁被污染").take() {
        let _ = child.start_kill();
    }
}

/// 引导文件可能陈旧：先确认那个地址真的能拿到描述，再当作「已在运行」。
fn probe_reachable(host: &str) -> bool {
    // 同步探测用 std TcpStream 足够（只看端口是否有人监听），完整校验交给 /environment。
    std::net::TcpStream::connect(host).is_ok()
}

#[cfg(test)]
mod tests {
    use super::agents_args;

    #[test]
    fn missing_agent_config_falls_back_to_discovery() {
        // 测试环境不应设置这些变量；若设置了就跳过，避免误判。
        if std::env::var_os("AACODE_AGENTS").is_some()
            || std::env::var_os("AACODE_AGENT").is_some()
        {
            return;
        }
        let default = dirs::config_dir()
            .map(|dir| dir.join("aacode").join("agents.json"))
            .unwrap_or_default();
        if default.exists() {
            return;
        }
        assert!(agents_args().unwrap().is_empty());
    }
}

#[cfg(test)]
mod spawn_tests {
    use super::ensure_local_server;

    /// 手工跑：先设置 AACODE_SERVER_BIN / AACODE_AGENTS / AACODE_LOCAL_SERVER /
    /// AACODE_SERVER_TOKEN，再 `cargo test -p aacode-desktop -- --ignored`。
    #[tokio::test]
    #[ignore = "需要外部环境变量和空闲的 19999 端口"]
    async fn spawns_local_server_and_reads_bootstrap() {
        let bootstrap = ensure_local_server().await.expect("应能拉起本机 server");
        assert!(!bootstrap.host.is_empty());
        assert!(!bootstrap.token.is_empty());
        eprintln!("bootstrap = {bootstrap:?}");
    }
}
