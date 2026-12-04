//! 启动引导：解析 `up` 参数、准备共享状态、打印接入信息，最后交给 HTTP 服务。
//!
//! 启动顺序按「先占资源再读配置」：先拿 home 锁并绑定端口，避免同 home 起两只
//! server 时互相覆盖引导文件。

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::net::TcpListener;

use crate::agents::AgentRegistry;
use crate::auth::{self, Auth};
use crate::capability_cache::AcpEnrichmentCache;
use crate::environment::{
    ServerDescriptor, descriptor, load_or_create_local_token, write_local_bootstrap,
};
use aacode_rpc::Hub;
use crate::http;
use crate::lock::ServerLock;
use crate::project_registry::ProjectRegistry;
use crate::thread_store::ThreadStore;
use crate::state::ServerState;

// 避开 t3code 的 3773，aacode 用自己的默认端口。
const DEFAULT_PORT: u16 = 19999;

pub(crate) const USAGE: &str = "\
用法: aacode-server up [选项]

起一个本机 server（ACP agent 在本机跑，客户端通过 WebSocket 接入）。
启动后打印 environment_id、监听地址、认证策略与一次性配对码。

选项:
  --port=<N>       监听端口，默认 19999（0 = 随机空闲端口）
  --local          只监听 loopback：同机客户端免配对，其它设备连不进来
  --bind=<ADDR>    绑定具体地址，默认 0.0.0.0（LAN / tailnet 可达）
  --unsafe-no-auth 关闭认证：任何能连上来的客户端都直接可用（仅开发/封闭环境）
  --web-dir=<DIR>  托管 Web 客户端的构建产物（默认找 packages/apps/web/dist，
                   可用环境变量 AACODE_WEB_DIST 覆盖）
";

/// 启动参数。
pub(crate) struct UpOptions {
    port: u16,
    bind: String,
    web_dir: Option<PathBuf>,
    /// 显式关闭认证（`--unsafe-no-auth`）。
    unsafe_no_auth: bool,
}

/// 解析 `up [--port=…] [--local | --bind=…] [--unsafe-no-auth] [--web-dir=…]`。
pub(crate) fn parse_args(args: &[String]) -> Result<UpOptions, String> {
    if args.first().map(String::as_str) != Some("up") {
        return Err(match args.first() {
            Some(other) => format!("未知子命令 `{other}`\n\n{USAGE}"),
            None => USAGE.to_owned(),
        });
    }
    let mut port = DEFAULT_PORT;
    let mut bind: Option<String> = None;
    let mut web_dir: Option<PathBuf> = None;
    let mut local = false;
    let mut unsafe_no_auth = false;
    for arg in &args[1..] {
        if let Some(value) = arg.strip_prefix("--port=") {
            port = value.parse().map_err(|_| format!("非法端口 {value}"))?;
            continue;
        }
        if arg == "--local" {
            local = true;
            continue;
        }
        if arg == "--unsafe-no-auth" {
            unsafe_no_auth = true;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--bind=") {
            bind = Some(value.to_owned());
            continue;
        }
        if let Some(value) = arg.strip_prefix("--web-dir=") {
            web_dir = Some(PathBuf::from(value));
            continue;
        }
        return Err(format!("未知参数 `{arg}`\n\n{USAGE}"));
    }
    let bind = match (local, bind) {
        // 两个都写就说不清听谁的：直接拒绝，别猜。
        (true, Some(bind)) => {
            return Err(format!("--local 与 --bind={bind} 只能选一个\n\n{USAGE}"));
        }
        (true, None) => "127.0.0.1".to_owned(),
        (false, Some(bind)) => bind,
        (false, None) => "0.0.0.0".to_owned(),
    };
    Ok(UpOptions {
        port,
        bind,
        web_dir,
        unsafe_no_auth,
    })
}

pub(crate) async fn run(options: UpOptions) -> Result<(), String> {
    let UpOptions {
        port,
        bind,
        web_dir,
        unsafe_no_auth,
    } = options;
    // 同一 home 只允许一个 server：先拿锁，再读配置/绑定端口。
    // 锁跟着进程走（flock），崩溃也不会留下陈旧锁。
    let home = aacode_util::home();
    let _lock = ServerLock::acquire(&home)?;

    // 配置读不到也照常启动：空列表是合法状态，客户端可随时下发配置。
    // 只读本地（含 registry 缓存），不在这里联网等索引。
    let agents = Arc::new(AgentRegistry::load()?);

    let listener = TcpListener::bind(format!("{bind}:{port}"))
        .await
        .map_err(|error| format!("监听 {bind}:{port} 失败: {error}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|error| format!("读取监听地址失败: {error}"))?;

    // 认证强度只由「实际监听地址 + 谁拉起的」决定（ADR 0006）；显式开关压过地址分档。
    let managed_by_desktop = auth::policy::managed_by_desktop();
    let unsafe_no_auth = unsafe_no_auth || auth::policy::unsafe_no_auth_from_env();
    let policy = auth::policy::resolve(local_addr, managed_by_desktop, unsafe_no_auth);
    let descriptor = descriptor(auth::policy::descriptor(
        policy,
        local_addr.port(),
        managed_by_desktop,
    ))?;
    let local_token = load_or_create_local_token()?;
    let (clients, warning) = auth::registry::ClientRegistry::load(home.join("clients.json"));
    if let Some(warning) = warning {
        eprintln!("warning: {warning}");
    }
    let auth = Arc::new(Auth::new(policy, local_token.clone(), clients));
    let projects = Arc::new(ProjectRegistry::load()?);
    eprintln!("aacode-server 已启动");
    // 版本戳来自编译期（`build-support/stamp.rs`）：排查「这会儿跑的是哪一次构建」时
    // 最直接的依据，所以启动就打印。它只表示构建时刻，不参与兼容性判断（那是协议版本）。
    let channel = match descriptor.environment.channel {
        aacode_contracts::ServerChannel::Stable => "stable",
        aacode_contracts::ServerChannel::Dev => "dev",
    };
    eprintln!(
        "版本: {}（{channel}，协议 {}，pid {}）",
        descriptor.environment.version,
        descriptor.environment.protocol_version,
        std::process::id()
    );
    eprintln!("environment_id: {}", descriptor.environment.environment_id);
    eprintln!("监听: {local_addr}（认证策略: {}）", policy.label());
    if !policy.requires_auth() {
        eprintln!(
            "警告: 已关闭认证（--unsafe-no-auth）：任何能连到 {local_addr} 的客户端都能直接操作本机 agent"
        );
    }
    if policy.requires_auth() {
        eprintln!(
            "配对码: {}（一次性，10 分钟内有效；用掉或过期后自动更换）",
            auth.pairing_code()
        );
    }
    // 接入方式：本机走引导文件；对外给一条能直接抄的命令。
    eprintln!("接入:");
    eprintln!(
        "  本机: 自动（{}）",
        home.join("local_server.json").display()
    );
    let reachable = if local_addr.ip().is_unspecified() {
        outbound_address()
    } else {
        Some(local_addr.ip())
    };
    match reachable {
        Some(ip) if policy.pairing_required() => eprintln!(
            "  其它设备: aacode-cli remote --host {ip}:{} --code {}",
            local_addr.port(),
            auth.pairing_code()
        ),
        _ => eprintln!("  其它设备: 未开启（只监听 loopback，改用 --bind=<ADDR> 重启）"),
    }
    // 浏览器要凭据的两种策略：对外可达（RemoteReachable）与桌面端拉起的本机
    // （DesktopManagedLocal 不信任 loopback）。把当前配对码写进引导文件，桌面端
    // 才能打印「打开即配对」的链接；用户自己起、信任 loopback 的 server 不需要。
    let web_pairing_code = Some(auth.pairing_code()).filter(|_| {
        policy.requires_auth()
            && (policy.pairing_required()
                || policy == auth::policy::ServerAuthPolicy::DesktopManagedLocal)
    });
    // Web 客户端：同一台 server 托管页面，浏览器拿到的是带配对码的 fragment 链接。
    let web_dir = web_dir.or_else(http::default_web_dir);
    match (&web_dir, reachable) {
        (Some(_), Some(ip)) if web_pairing_code.is_some() => eprintln!(
            "  浏览器: http://{}#token={}",
            host_port(ip, local_addr.port()),
            auth.pairing_code()
        ),
        (Some(_), Some(ip)) => eprintln!(
            "  浏览器（免配对）: http://{}",
            host_port(ip, local_addr.port())
        ),
        (Some(_), None) => eprintln!(
            "  浏览器（本机，免配对）: http://127.0.0.1:{}",
            local_addr.port()
        ),
        (None, _) => eprintln!(
            "  浏览器: 未构建 Web 客户端（cd packages/apps/web && trunk build --release）"
        ),
    }
    let configured = agents.list();
    if configured.is_empty() {
        eprintln!(
            "没有 ACP agent：server 正常启动，可在客户端用 AgentProviderInstancesSet 配置"
        );
    }
    for agent in configured {
        // 启动命令只在 server 内部：投影里没有，需要时从解析结果取一次。
        match agent.status_detail {
            None => match agents.spec(&agent.agent_id) {
                Ok(spec) => {
                    eprintln!("agent: {} -> {} {:?}", agent.agent_id, spec.command, spec.args)
                }
                Err(error) => eprintln!("agent: {} 不可用：{error}", agent.agent_id),
            },
            Some(detail) => eprintln!("agent: {} 不可用：{detail}", agent.agent_id),
        }
    }

    // 写完引导文件，同机 GUI 才知道真实 host 和身份，不会去猜默认端口。
    // 用实际绑定的端口（--port=0 时也能写对）；绑 0.0.0.0 时本机走 127.0.0.1。
    let bootstrap_host = if local_addr.ip().is_unspecified() {
        format!("127.0.0.1:{}", local_addr.port())
    } else {
        local_addr.to_string()
    };
    write_local_bootstrap(
        &descriptor.environment.environment_id,
        &bootstrap_host,
        &local_token,
        web_pairing_code.as_deref(),
    )?;
    // 运行态文件：给「同 home 已有 server」的报错和排查提供 pid/端口/版本。
    write_server_runtime(&home, &descriptor, local_addr.port())?;

    let hub = Arc::new(Hub::new());
    let log = Arc::new(aacode_rpc::EventLog::new());
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    // Web 客户端在 wasm 里没有系统字体：把宿主机的某个中文字体原样发给它，
    // 否则页面上的中文全是方块。找不到就照常启动（只是缺字）。
    let web_font = http::find_system_font();
    if let Some((path, font)) = &web_font {
        eprintln!("web 字体: {path}（{} KB）", font.len() / 1024);
    } else if web_dir.is_some() {
        eprintln!("web 字体: 未找到支持中文的系统字体，Web 端中文会缺字");
    }
    let state = Arc::new(ServerState {
        auth,
        descriptor,
        projects,
        threads: Arc::new(
            ThreadStore::load(Arc::clone(&hub), Arc::clone(&log), Arc::clone(&agents))
                .map_err(|error| format!("加载线程元数据失败: {error}"))?,
        ),
        agents: Arc::clone(&agents),
        settings: std::sync::RwLock::new(
            crate::settings::load().map_err(|error| format!("加载用户设置失败: {error}"))?,
        ),
        // 能力只走一元应答：请求方自己就拿得到，其它客户端在 AgentList 之后会各自再问。
        capabilities: Arc::new(
            AcpEnrichmentCache::load(None).map_err(|error| format!("加载能力缓存失败: {error}"))?,
        ),
        hub,
        log,
        cwd,
        web_font: web_font.map(|(_, font)| font),
    });

    // dev 共享 server（桌面端拉起，允许多开）：按在线客户端数决定何时退出。
    if std::env::var_os(EXIT_WITH_CLIENTS_ENV).is_some() {
        watch_clients_and_exit(Arc::clone(&state.hub));
    }
    // dev：二进制被替换（cargo build）就自己退出，由桌面端用新构建重新拉起。
    if std::env::var_os(WATCH_BINARY_ENV).is_some() {
        watch_binary_and_exit();
    }

    http::serve(listener, state, web_dir).await
}

/// 多个桌面端共享一个本机 server 时，server 的寿命取所有客户端的并集。
const EXIT_WITH_CLIENTS_ENV: &str = "AACODE_SERVER_EXIT_WITH_CLIENTS";

/// 等第一个客户端连上之后，连续这么久一个客户端都没有就自己退出。
const IDLE_EXIT: std::time::Duration = std::time::Duration::from_secs(5);

/// 二进制被替换后自己退出（dev）：`cargo build` 不需要手动重启 server 就能生效。
const WATCH_BINARY_ENV: &str = "AACODE_SERVER_WATCH_BINARY";

/// 判断二进制是否变化：mtime 从有到不同 ⇒ 变化；读不到（替换瞬间）⇒ 没变，不误退。
///
/// 抽成纯函数是为了单测：端到端起进程测 mtime 轮询会被启动时序与文件系统精度
/// 干扰（tmpfs vs overlayfs），不适合放在 WS 集成测试里。
fn binary_changed(
    baseline: Option<std::time::SystemTime>,
    current: Option<std::time::SystemTime>,
) -> bool {
    current.is_some() && current != baseline
}

/// 盯住自己的可执行文件：mtime 变了（重新构建）就退出，交给桌面端用新构建拉起。
///
/// 路径在启动时取一次：Linux 上 `/proc/self/exe` 在文件被替换后会带 "(deleted)"，
/// 那时再取就查不到新文件了。
fn watch_binary_and_exit() {
    let Ok(path) = std::env::current_exe() else {
        return;
    };
    let baseline = std::fs::metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok());
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let current = std::fs::metadata(&path)
                .ok()
                .and_then(|meta| meta.modified().ok());
            if binary_changed(baseline, current) {
                eprintln!("可执行文件已更新，退出（dev）");
                std::process::exit(0);
            }
        }
    });
}

/// dev 共享 server 的生命周期：多开桌面端没问题，全部关掉也不留孤儿进程。
///
/// 不跟着某个桌面端进程走（那会让先启动的那个变成唯一「主人」），而是看在线客户端：
/// 从没见过客户端时不退出（桌面端可能还在启动），见过之后等 [`IDLE_EXIT`] 仍为空就退。
fn watch_clients_and_exit(hub: Arc<Hub>) {
    tokio::spawn(async move {
        let mut seen_client = false;
        let mut empty_since: Option<std::time::Instant> = None;
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            if hub.connection_count() > 0 {
                seen_client = true;
                empty_since = None;
                continue;
            }
            if !seen_client {
                continue;
            }
            let since = *empty_since.get_or_insert_with(std::time::Instant::now);
            if since.elapsed() >= IDLE_EXIT {
                eprintln!("没有客户端了，退出（dev 共享 server）");
                // 直接退：agent 子进程的 stdio 随之关闭，不必另走清理路径。
                std::process::exit(0);
            }
        }
    });
}

/// 本机对外地址：UDP `connect` 只让内核选出口网卡，不会真的发包。
///
/// 用来告诉用户「另一台设备该连哪个地址」；选不出来就不猜（返回 None）。
fn outbound_address() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // TEST-NET-1 只用于选路，不会真的发出去。
    socket.connect("192.0.2.1:80").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// `ip:port`（IPv6 加方括号），给打印出来的 URL / 命令用。
fn host_port(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V6(ip) => format!("[{ip}]:{port}"),
        ip => format!("{ip}:{port}"),
    }
}

/// 写 `{home}/server.json`：pid / 端口 / 版本 / 通道。
/// 只是诊断信息（锁才是权威），所以失败不致命。
fn write_server_runtime(
    home: &Path,
    descriptor: &ServerDescriptor,
    port: u16,
) -> Result<(), String> {
    let runtime = serde_json::json!({
        "pid": std::process::id(),
        "port": port,
        "version": descriptor.environment.version,
        "channel": descriptor.environment.channel,
        "environment_id": descriptor.environment.environment_id,
    });
    let text = serde_json::to_string_pretty(&runtime)
        .map_err(|error| format!("序列化运行态失败: {error}"))?;
    std::fs::write(home.join("server.json"), text)
        .map_err(|error| format!("写入运行态文件失败: {error}"))
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_PORT, binary_changed, parse_args};

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn defaults_to_reachable_on_the_default_port() {
        let options = parse_args(&args("up")).unwrap();
        assert_eq!(options.port, DEFAULT_PORT);
        assert_eq!(options.bind, "0.0.0.0");
    }

    #[test]
    fn local_flag_binds_loopback() {
        let options = parse_args(&args("up --port=0 --local")).unwrap();
        assert_eq!(options.port, 0);
        assert_eq!(options.bind, "127.0.0.1");
        assert!(!options.unsafe_no_auth);
    }

    /// 关认证是显式开关：默认不开，写了就认。
    #[test]
    fn unsafe_no_auth_is_opt_in() {
        assert!(!parse_args(&args("up")).unwrap().unsafe_no_auth);
        assert!(
            parse_args(&args("up --unsafe-no-auth"))
                .unwrap()
                .unsafe_no_auth
        );
    }

    #[test]
    fn bind_overrides_the_address() {
        let options = parse_args(&args("up --bind=192.168.1.10")).unwrap();
        assert_eq!(options.bind, "192.168.1.10");
    }

    /// 子命令是必须的：裸跑二进制不该悄悄起一个对外的 server。
    #[test]
    fn requires_the_up_subcommand() {
        assert!(parse_args(&[]).is_err());
        assert!(parse_args(&args("--port=19999")).is_err());
        assert!(parse_args(&args("serve")).is_err());
    }

    #[test]
    fn local_and_bind_conflict() {
        match parse_args(&args("up --local --bind=0.0.0.0")) {
            Ok(_) => panic!("--local 与 --bind 应冲突"),
            Err(error) => assert!(error.contains("只能选一个"), "{error}"),
        }
    }

    #[test]
    fn web_dir_is_optional_and_parsed() {
        assert!(parse_args(&args("up")).unwrap().web_dir.is_none());
        assert_eq!(
            parse_args(&args("up --web-dir=/tmp/aacode-web"))
                .unwrap()
                .web_dir,
            Some(std::path::PathBuf::from("/tmp/aacode-web"))
        );
    }
    #[test]
    fn binary_changed_detects_new_mtime() {
        let base = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(100);
        assert!(binary_changed(Some(base), Some(base + std::time::Duration::from_secs(10))));
    }

    #[test]
    fn binary_changed_ignores_same_mtime() {
        let base = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(100);
        assert!(!binary_changed(Some(base), Some(base)));
    }

    #[test]
    fn binary_changed_ignores_unreadable_file() {
        let base = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(100);
        // 替换瞬间 metadata 读不到（None）：当作没变，不要误退。
        assert!(!binary_changed(Some(base), None));
    }

    #[test]
    fn binary_changed_handles_missing_baseline() {
        let now = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(200);
        // baseline 读不到但后来读到了：视为变化（新文件出现）。
        assert!(binary_changed(None, Some(now)));
    }

}
