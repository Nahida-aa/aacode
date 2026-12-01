//! 桌面端自己拉起本机 aacode-server（t3code DesktopBackend 的 ACP-only 版本）。
//!
//! 只支持 ACP：不内置任何 agent 实现，也不猜用哪个 agent。
//! 数据根目录由 home 决定（`--user-data-dir` / `$AACODE_HOME`，见 `crate::home`），
//! 拉起子进程时通过 `AACODE_HOME` 传下去，两端共用同一份 settings / server_id / 引导文件。
//! 同一个 home 只允许一个 server：由 server 侧的 flock 保证，这里只负责给出处置提示。

use std::path::PathBuf;

use aacode_contracts::LocalBootstrap;
use aacode_connection::read_bootstrap;

/// 我们拉起的 server 子进程，进程存活期间必须持有（kill_on_drop 在 Drop 时杀掉）。
static CHILD: std::sync::Mutex<Option<tokio::process::Child>> = std::sync::Mutex::new(None);

/// 是否由我们拉起：只有自己起的才能在退出时删引导文件（复用的那个不能删）。
static SPAWNED: std::sync::Mutex<bool> = std::sync::Mutex::new(false);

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

/// dev 构建：默认自己起一份，避免连到上一次构建的旧进程。
pub(crate) fn is_dev() -> bool {
    crate::version::channel() == aacode_contracts::ServerChannel::Dev
}

/// `AACODE_ATTACH_LOCAL=1`：dev 下改为连已有 server（手动在另一个终端起的那个）。
fn attach_requested() -> bool {
    matches!(
        std::env::var("AACODE_ATTACH_LOCAL").ok().as_deref(),
        Some("1") | Some("true")
    )
}

/// 本机 server 的来源：新拉起的，还是复用了已有进程。
#[derive(Debug, Clone)]
pub struct StartedServer {
    pub bootstrap: LocalBootstrap,
    /// true = 连的是已经在跑的 server（稳定版默认 / dev 的 attach 模式）。
    pub reused: bool,
}

/// 引导文件位置：`$AACODE_LOCAL_SERVER` 优先，否则 `{home}/local_server.json`。
fn bootstrap_path() -> PathBuf {
    aacode_connection::bootstrap_path(&crate::home())
}

/// 本 home 里已经在跑的 server（引导文件有效且端口可达）。
fn existing_server() -> Option<LocalBootstrap> {
    read_bootstrap(&bootstrap_path()).filter(|bootstrap| probe_reachable(&bootstrap.host))
}

/// 若本机 server 已在跑（引导文件有效），直接返回；否则拉起并等它写出引导文件。
///
/// dev 默认例外：自己起一份（随机端口），因为「已在跑的那个」可能不是这次构建的；
/// 想连手动启动的 server 时用 `AACODE_ATTACH_LOCAL=1`（`just dev-attach`）。
pub async fn ensure_local_server() -> Result<StartedServer, String> {
    let existing = existing_server();
    if !is_dev() || attach_requested() {
        if let Some(bootstrap) = existing {
            eprintln!(
                "[desktop] 复用已有的本机 server: {} pid={:?}",
                bootstrap.host, bootstrap.pid
            );
            log_web_url(&bootstrap);
            return Ok(StartedServer {
                bootstrap,
                reused: true,
            });
        }
        if is_dev() {
            // 显式要求 attach 却找不到：报错，而不是悄悄起一个新的让你以为连上了。
            return Err(
                "AACODE_ATTACH_LOCAL=1 但没有可用的本机 server：先在另一个终端启动 aacode-server"
                    .into(),
            );
        }
        return spawn(false).await;
    }

    // dev 默认：自己起。同 home 还有上一轮的 server 就直接换掉——dev 下「复用它」
    // 正是改完代码看不到效果的根源（见 justfile 顶部注释）：先按 pid 停掉，再起新的。
    if let Some(bootstrap) = existing {
        stop_stale_server(&bootstrap).await;
    }
    // 引导文件可能是残留的（进程已死）：先删掉，避免下面 spawn 的等待循环读到旧内容。
    let _ = std::fs::remove_file(bootstrap_path());
    spawn(true).await
}

/// 停掉同 home 上一轮留下的 server（dev 换新用）。
///
/// 不引 libc：和 `just stop` 一样走 `kill` 命令，先 TERM，等不到端口释放再 KILL。
/// 等端口释放是必要的：新进程抢不到 home 锁会直接退出。
async fn stop_stale_server(bootstrap: &LocalBootstrap) {
    let Some(pid) = bootstrap.pid else {
        return;
    };
    eprintln!(
        "[desktop] 换掉上一轮的 server: pid={pid} host={}",
        bootstrap.host
    );
    let terminated = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if !terminated {
        return;
    }
    for _ in 0..25 {
        if !probe_reachable(&bootstrap.host) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let _ = std::process::Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status();
    // 给它一点时间释放端口与 flock。
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
}

/// 拉起 server 并等它写出引导文件。
async fn spawn(dev: bool) -> Result<StartedServer, String> {
    let binary = server_binary();
    let mut command = tokio::process::Command::new(&binary);
    // 子命令固定是 `up`：它负责「起服务 + 报告接入方式」。
    command.arg("up");
    // dev 用 0 端口：和同机稳定版 server 的 19999 不冲突。
    command.arg(if dev { "--port=0" } else { "--port=19999" });
    // 子进程与桌面端共用 home：settings / server_id / 引导文件都在这里推导。
    command.env("AACODE_HOME", crate::home());
    // 标记「由桌面端拉起」：配合 --bind=127.0.0.1 时认证策略升级为本机专用
    // （DesktopManagedLocal，变量名见 server 的 auth/policy.rs）。
    command.env("AACODE_SERVER_MANAGED_BY", "desktop");
    let mut child = command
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
        if let Some(bootstrap) = read_bootstrap(&bootstrap_path())
            .filter(|bootstrap| probe_reachable(&bootstrap.host))
        {
            *CHILD.lock().expect("server child 锁被污染") = Some(child);
            *SPAWNED.lock().expect("spawned 锁被污染") = true;
            log_web_url(&bootstrap);
            return Ok(StartedServer {
                bootstrap,
                reused: false,
            });
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let _ = child.start_kill();
    Err("本机 server 启动超时（15s 内没有写出可用的引导文件）".into())
}

/// 打一行 Web 客户端的地址（引导文件里有配对码时附上，浏览器打开即配对）。
///
/// 页面由 server 托管，地址 = 引导文件里的 host；桌面端丢掉了子进程的
/// stdout/stderr（见 [`spawn`]），不在这里说一声，用户就无从知道浏览器该开哪个地址。
/// 配对码放在 URL **fragment** 而不是 query：不会被 server 访问日志 / `Referer`
/// 带出去，web 端读到后立刻 `history.replaceState` 抹掉（`packages/apps/web/src/pairing.rs`）。
fn log_web_url(bootstrap: &LocalBootstrap) {
    if !web_dist_built() {
        eprintln!("[desktop] web: 未构建（cd packages/apps/web && trunk build）");
        return;
    }
    match &bootstrap.pairing_code {
        Some(code) => eprintln!("[desktop] web: http://{}/#token={code}", bootstrap.host),
        None => eprintln!("[desktop] web: http://{}/", bootstrap.host),
    }
}

/// Web 构建产物在不在：规则与 server 一致（`AACODE_WEB_DIST`，否则源码树默认位置）。
fn web_dist_built() -> bool {
    if let Some(dir) = std::env::var_os("AACODE_WEB_DIST") {
        return std::path::Path::new(&dir).is_dir();
    }
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../web/dist")
        .is_dir()
}

/// 应用退出时调用：杀掉我们拉起的 server（static 里的 Child 不会自动 Drop）。
pub fn stop_local_server() {    if let Some(mut child) = CHILD.lock().expect("server child 锁被污染").take() {
        let _ = child.start_kill();
    }
    if std::mem::replace(&mut *SPAWNED.lock().expect("spawned 锁被污染"), false) {
        let _ = std::fs::remove_file(bootstrap_path());
    }
}

/// 我们拉起的 server 是否已经退出（决定要不要自动重启）。
pub fn owned_server_exited() -> bool {
    let mut child = CHILD.lock().expect("server child 锁被污染");
    match child.as_mut() {
        Some(child) => matches!(child.try_wait(), Ok(Some(_))),
        // 没持有 child = 复用了别人的 server，不归我们重启。
        None => false,
    }
}

/// 重启我们拉起的 dev server：退避重试，最多 3 次（对齐 t3code 的启动失败策略）。
///
/// 只处理「我们拉起、进程自己没了」的情况；复用/attach 的 server 由用户决定是否重启。
pub async fn restart_owned_server() -> Result<StartedServer, String> {
    // 已退出的 child 不再持有锁和引导文件，但句柄要丢掉，避免 try_wait 反复命中。
    *CHILD.lock().expect("server child 锁被污染") = None;

    let mut last = String::new();
    for attempt in 0..3u32 {
        if attempt > 0 {
            // 500ms → 1s：太密会和端口/锁竞争，太慢则用户感觉卡死。
            tokio::time::sleep(std::time::Duration::from_millis(500 * 2u64.pow(attempt - 1)))
                .await;
        }
        match spawn(true).await {
            Ok(started) => return Ok(started),
            Err(error) => last = error,
        }
    }
    Err(format!("已尝试 3 次：{last}"))
}

/// 引导文件可能陈旧：先确认那个地址真的能拿到描述，再当作「已在运行」。
fn probe_reachable(host: &str) -> bool {
    // 同步探测用 std TcpStream 足够（只看端口是否有人监听），完整校验交给 /environment。
    std::net::TcpStream::connect(host).is_ok()
}

#[cfg(test)]
mod spawn_tests {
    use super::{ensure_local_server, owned_server_exited, restart_owned_server};

    /// 手工跑：先设置 AACODE_HOME（建议临时目录）/ AACODE_SETTINGS / AACODE_SERVER_BIN，
    /// 再 `cargo test -p aacode-desktop -- --ignored`。
    #[tokio::test]
    #[ignore = "需要外部环境变量和可用的 aacode-server 二进制"]
    async fn spawns_local_server_and_reads_bootstrap() {
        let started = ensure_local_server().await.expect("应能拉起本机 server");
        let bootstrap = started.bootstrap;
        assert!(!bootstrap.host.is_empty());
        assert!(!bootstrap.token.is_empty());
        eprintln!("bootstrap = {bootstrap:?}");
    }

    /// 崩溃恢复：杀掉自己拉起的 server 后能重启出新的 pid。
    #[tokio::test]
    #[ignore = "需要外部环境变量和可用的 aacode-server 二进制"]
    async fn restarts_after_owned_server_exits() {
        let first = ensure_local_server().await.expect("应能拉起本机 server");
        let pid = first.bootstrap.pid.expect("dev server 应带 pid");
        // 用 kill 命令模拟崩溃（不为此给桌面端加 libc 依赖）。
        let killed = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .expect("执行 kill 失败");
        assert!(killed.success(), "kill 未成功");
        for _ in 0..50 {
            if owned_server_exited() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(owned_server_exited(), "子进程应已退出");

        let second = restart_owned_server().await.expect("应能自动重启");
        assert_ne!(second.bootstrap.pid, Some(pid), "pid 应该不同");
        assert!(!second.bootstrap.host.is_empty());
        eprintln!("restarted = {second:?}");

        if let Some(pid) = second.bootstrap.pid {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
    }
}
