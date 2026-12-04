//! 桌面端自己拉起本机 aacode-server（t3code DesktopBackend 的 ACP-only 版本）。
//!
//! 只支持 ACP：不内置任何 agent 实现，也不猜用哪个 agent。
//! 数据根目录由 home 决定（`--user-data-dir` / `$AACODE_HOME`，见 `crate::home`），
//! 拉起子进程时通过 `AACODE_HOME` 传下去，两端共用同一份 settings / environment_id / 引导文件。
//! 同一个 home 只允许一个 server：由 server 侧的 flock 保证，这里只负责给出处置提示。

use iced::widget::Widget;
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

/// 确保有一个可用的本机 server。
///
/// **dev：最新启动的桌面端接管 server** —— 已有的 dev server 一律停掉，用当前二进制
/// 起一份新的。验收标准就是「新开的 `just dev` 连到的 server 一定是新构建」；之前那个
/// 桌面端断线后走 [`rejoin_local_server`] 连过来。server 重启不等于工作丢失：
/// agent 会话由 ACP 侧 resume，客户端重连后按需取回。
///
/// stable：有就复用，没有才起（用户手动起的 stable server 不该被抢）。
/// attach 模式（dev）要求 server 必须已经在跑。
pub async fn ensure_local_server() -> Result<StartedServer, String> {
    let existing = existing_server();
    if is_dev() && !attach_requested() {
        if let Some(bootstrap) = &existing {
            stop_server(bootstrap).await;
        }
        // 引导文件可能是残留的（进程已死 / 刚被停掉）：先删，避免 spawn 读到旧内容。
        let _ = std::fs::remove_file(bootstrap_path());
        return spawn_or_join(true).await;
    }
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
    let _ = std::fs::remove_file(bootstrap_path());
    spawn_or_join(false).await
}

/// 起 server；抢不到 home 锁（另一个桌面端同时启动并赢了）就等它的引导文件连过去。
async fn spawn_or_join(dev: bool) -> Result<StartedServer, String> {
    match spawn(dev).await {
        Ok(started) => Ok(started),
        Err(error) => match wait_for_bootstrap().await {
            Some(bootstrap) => {
                eprintln!(
                    "[desktop] 另一个桌面端已拉起本机 server，连过去: {} pid={:?}",
                    bootstrap.host, bootstrap.pid
                );
                Ok(StartedServer {
                    bootstrap,
                    reused: true,
                })
            }
            None => Err(error),
        },
    }
}

/// 停掉一个在跑的本机 server（dev 接管用）。
///
/// 不引 libc：和 `just stop` 一样走 `kill` 命令，先 TERM，端口不释放再 KILL。
/// 必须等端口释放：新进程抢不到 home 锁会直接退出。
async fn stop_server(bootstrap: &LocalBootstrap) {
    let Some(pid) = bootstrap.pid else {
        return;
    };
    eprintln!(
        "[desktop] 接管本机 server，先停掉旧的: pid={pid} host={}",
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

/// 断线后重新找 server：先等接管者刚起的新 server，等不到才自己起。
pub async fn rejoin_local_server() -> Result<StartedServer, String> {
    if let Some(bootstrap) = wait_for_bootstrap().await {
        eprintln!(
            "[desktop] 已连上新的本机 server: {} pid={:?}",
            bootstrap.host, bootstrap.pid
        );
        return Ok(StartedServer {
            bootstrap,
            reused: true,
        });
    }
    ensure_local_server().await
}

/// 等别的桌面端写出可用的引导文件（最多 10s）。
async fn wait_for_bootstrap() -> Option<LocalBootstrap> {
    for _ in 0..50 {
        if let Some(bootstrap) = existing_server() {
            return Some(bootstrap);
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    None
}

/// 拉起 server 并等它写出引导文件。
async fn spawn(dev: bool) -> Result<StartedServer, String> {
    let binary = server_binary();
    let mut command = tokio::process::Command::new(&binary);
    // 子命令固定是 `up`：它负责「起服务 + 报告接入方式」。
    command.arg("up");
    // dev 用 0 端口：和同机稳定版 server 的 19999 不冲突。
    command.arg(if dev { "--port=0" } else { "--port=19999" });
    // 子进程与桌面端共用 home：settings / environment_id / 引导文件都在这里推导。
    command.env("AACODE_HOME", crate::home());
    // 标记「由桌面端拉起」：配合 --bind=127.0.0.1 时认证策略升级为本机专用
    // （DesktopManagedLocal，变量名见 server 的 auth/policy.rs）。
    command.env("AACODE_SERVER_MANAGED_BY", "desktop");
    if dev {
        // dev 的 server 被多个桌面端共享：寿命交给它自己（最后一个客户端断开后退出）。
        command.env("AACODE_SERVER_EXIT_WITH_CLIENTS", "1");
        // 二进制被替换（cargo build）就自己退出，由某个桌面端用新构建重新拉起。
        command.env("AACODE_SERVER_WATCH_BINARY", "1");
    }
    let mut child = command
        // 不继承桌面端的 stdout/stderr：否则子进程会让测试/终端一直等管道 EOF。
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        // dev 不跟某个桌面端绑死：关掉一个桌面端不等于没人用了（其余客户端还在连）。
        .kill_on_drop(!dev)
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
pub fn stop_local_server() {
    // dev 的 server 是多个桌面端共享的：关掉一个桌面端不代表没人用了，
    // 交给它自己在最后一个客户端断开后退出（server 的 EXIT_WITH_CLIENTS）。
    if is_dev() {
        *CHILD.lock().expect("server child 锁被污染") = None;
        return;
    }
    if let Some(mut child) = CHILD.lock().expect("server child 锁被污染").take() {
        let _ = child.start_kill();
    }
    if std::mem::replace(&mut *SPAWNED.lock().expect("spawned 锁被污染"), false) {
        let _ = std::fs::remove_file(bootstrap_path());
    }
}

/// 引导文件可能陈旧：先确认那个地址真的能拿到描述，再当作「已在运行」。
fn probe_reachable(host: &str) -> bool {
    // 同步探测用 std TcpStream 足够（只看端口是否有人监听），完整校验交给 /environment。
    std::net::TcpStream::connect(host).is_ok()
}

#[cfg(test)]
mod spawn_tests {
    use super::{ensure_local_server, rejoin_local_server};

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

    /// 自愈：杀掉 server 后 rejoin 等不到接管者，会自己重新拉起。
    #[tokio::test]
    #[ignore = "需要外部环境变量和可用的 aacode-server 二进制"]
    async fn rejoins_by_spawning_when_nobody_took_over() {
        let first = ensure_local_server().await.expect("应能拉起本机 server");
        let pid = first.bootstrap.pid.expect("dev server 应带 pid");
        // 模拟「被别的桌面端换掉」：只杀进程，不另起新的。
        let killed = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .expect("执行 kill 失败");
        assert!(killed.success(), "kill 未成功");

        let second = rejoin_local_server().await.expect("应能重新拉起");
        assert_ne!(second.bootstrap.pid, Some(pid), "pid 应该不同");
        assert!(!second.bootstrap.host.is_empty());
        eprintln!("rejoined = {second:?}");

        if let Some(pid) = second.bootstrap.pid {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
    }
}
