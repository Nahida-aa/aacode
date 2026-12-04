//! server 的 WS 级集成测试：真实起进程、走 WebSocket 验认证边界与订阅语义。
//!
//! 用 `--bind=0.0.0.0 --port=0` 起 server，再从 127.0.0.1 连过去：
//! `RemoteReachable` 策略下 loopback 对端不算可信，等同于「远端首次连接」（R2）。
//! 覆盖：未认证被拒（R2）、配对码错误可区分且不泄漏（R6）、配对成功拿客户端凭据、
//! 凭据重启内复用（R5）、撤销后连接断开（R4），以及协议 v4 的
//! 「订阅 → 快照 → 增量 → 按游标续传 → snapshot-required」。

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aacode_contracts::{
    AgentAddRequest, AuthFailure, AuthRequest, AuthResult, ClientFrame, ClientInfo, ClientKind,
    ClientMethod, ClientRevokeRequest, PROTOCOL_VERSION, ProjectAddRequest, ProjectRemoveRequest,
    ResourceKind, ResponseError, ResponseResult, ResponseValue, ServerConfigItem, ServerFrame,
    ShellStreamItem, StreamItem, SubscribeShellRequest, SubscribeThreadRequest, ThreadCloseRequest,
    ThreadNewRequest, ThreadSetTitleRequest, ThreadStreamItem,
};
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// 临时目录统一放仓库根 `tmp/`（不用系统 /tmp——tmpfs 占物理内存，见 AGENTS.md）。
fn repo_tmp_dir() -> PathBuf {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp");
    std::fs::create_dir_all(&base).expect("创建仓库 tmp 目录");
    base
}

/// 这些测试都真实起子进程、用 `--port=0` 让 OS 分配端口；并发时子进程的
/// 启动/退出时序会互相干扰（偶发的端口解析超时、二进制替换竞争）。
/// 用 async 锁把它们串行化，消除时序竞争。
static WS_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn lock_ws_test() -> tokio::sync::MutexGuard<'static, ()> {
    WS_TEST_LOCK.lock().await
}

/// 测试用 server：随机端口 + 临时 home，drop 时杀进程并清目录。
struct Server {
    child: tokio::process::Child,
    home: PathBuf,
    port: u16,
    /// 启动时终端打印的配对码（只在这里出现一次，用掉即换新）。
    code: String,
    /// 继续排空 stderr：读端一关，server 后续的 eprintln 会写失败。
    _lines: mpsc::UnboundedReceiver<String>,
}

impl Server {
    async fn start() -> Self {
        Self::spawn("0.0.0.0", false).await
    }

    /// `bind` / `managed` 决定认证策略：桌面端拉起 + loopback = `DesktopManagedLocal`。
    async fn spawn(bind: &str, managed: bool) -> Self {
        Self::spawn_with(bind, managed, &[]).await
    }

    /// 同上，额外带环境变量（例如 dev 共享 server 的自退出开关）。
    async fn spawn_with(bind: &str, managed: bool, envs: &[(&str, &str)]) -> Self {
        Self::spawn_full(bind, managed, &[], envs).await
    }

    /// 关掉认证的 server（`--unsafe-no-auth`）：启动打印里没有配对码。
    async fn spawn_unsafe_no_auth() -> Self {
        Self::spawn_full("0.0.0.0", false, &["--unsafe-no-auth"], &[]).await
    }

    async fn spawn_full(
        bind: &str,
        managed: bool,
        extra_args: &[&str],
        envs: &[(&str, &str)],
    ) -> Self {
        let expect_code = !extra_args.contains(&"--unsafe-no-auth");
        let home = repo_tmp_dir().join(format!(
            "aacode-ws-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("系统时间")
                .as_nanos()
        ));
        std::fs::create_dir_all(&home).expect("创建临时 home");

        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_aacode-server"));
        command
            .args(["up", &format!("--bind={bind}"), "--port=0"])
            .args(extra_args)
            .env("AACODE_HOME", &home)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if managed {
            // 与桌面端 `local_server.rs` 拉起的子进程一致。
            command.env("AACODE_SERVER_MANAGED_BY", "desktop");
        }
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("启动 aacode-server");

        let stderr = child.stderr.take().expect("拿到 stderr");
        let mut lines = BufReader::new(stderr).lines();
        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        // 启动打印里认端口与配对码；其余行直接跳过。
        let (mut port, mut code) = (None, None);
        while port.is_none() || (expect_code && code.is_none()) {
            let line = timeout(Duration::from_secs(30), rx.recv())
                .await
                .expect("server 启动超时")
                .expect("server 启动前退出");
            let text = line.trim();
            if let Some(rest) = text.strip_prefix("监听: ") {
                let addr = rest.split('（').next().unwrap_or(rest).trim();
                port = addr.rsplit(':').next().and_then(|value| value.parse().ok());
            } else if let Some(rest) = text.strip_prefix("配对码: ") {
                code = Some(rest.split('（').next().unwrap_or(rest).trim().to_owned());
            }
        }

        Self {
            child,
            home,
            port: port.expect("启动打印里没有监听端口"),
            code: code.unwrap_or_default(),
            _lines: rx,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // 先杀进程再删目录：避免它还在写引导文件。
        let _ = self.child.start_kill();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// 测试客户端：按请求号认领应答，途中到达的流项先进本地队列
/// （server 可能在应答之前就推增量，测试按到达顺序断言）。
struct Client {
    socket: Socket,
    buffered: VecDeque<StreamItem>,
    next_request: u64,
}

impl Client {
    async fn connect(port: u16) -> Self {
        let (socket, response) = connect_async(format!("ws://127.0.0.1:{port}/ws"))
            .await
            .expect("连上 /ws");
        assert_eq!(response.status().as_u16(), 101, "应升级成 WebSocket");
        Self {
            socket,
            buffered: VecDeque::new(),
            next_request: 1,
        }
    }

    /// 带浏览器会话 Cookie 连接（`POST /auth/browser-session` 换来的那一份）。
    async fn connect_with_cookie(port: u16, cookie: &str) -> Self {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = format!("ws://127.0.0.1:{port}/ws")
            .into_client_request()
            .expect("构造 WS 请求");
        request.headers_mut().insert(
            "cookie",
            cookie.parse().expect("Cookie 头可解析"),
        );
        let (socket, response) = connect_async(request).await.expect("连上 /ws");
        assert_eq!(response.status().as_u16(), 101, "应升级成 WebSocket");
        Self {
            socket,
            buffered: VecDeque::new(),
            next_request: 1,
        }
    }

    /// 发一条方法，返回它的请求号（订阅方法拿它当流 id）。
    async fn send(&mut self, method: ClientMethod) -> u64 {
        let request_id = self.next_request;
        self.next_request += 1;
        self.socket
            .send(Message::Text(
                ClientFrame::request(request_id, method).to_json().into(),
            ))
            .await
            .expect("发送 ClientFrame");
        request_id
    }

    async fn next_frame(&mut self) -> ServerFrame {
        loop {
            match timeout(Duration::from_secs(10), self.socket.next()).await {
                Ok(Some(Ok(Message::Text(text)))) => {
                    return ServerFrame::from_json(&text).expect("server 帧可解析");
                }
                Ok(Some(Ok(Message::Close(_))) | None) => panic!("server 提前关闭连接"),
                Ok(Some(Ok(_))) => continue,
                Ok(Some(Err(error))) => panic!("WebSocket 出错: {error}"),
                Err(_) => panic!("等 server 消息超时"),
            }
        }
    }

    /// 发一条一元方法并等它的应答；途中的流项收进队列，不丢。
    async fn request(&mut self, method: ClientMethod) -> ResponseResult {
        let request_id = self.send(method).await;
        loop {
            match self.next_frame().await {
                ServerFrame::Response {
                    request_id: id,
                    result,
                } if id == request_id => return result,
                ServerFrame::Response { .. }
                | ServerFrame::StreamEnd { .. }
                | ServerFrame::Pong => continue,
                ServerFrame::Stream { item, .. } => self.buffered.push_back(item),
            }
        }
    }

    async fn next_stream(&mut self) -> StreamItem {
        if let Some(item) = self.buffered.pop_front() {
            return item;
        }
        loop {
            match self.next_frame().await {
                ServerFrame::Stream { item, .. } => return item,
                ServerFrame::Response { .. }
                | ServerFrame::StreamEnd { .. }
                | ServerFrame::Pong => continue,
            }
        }
    }

    async fn next_shell(&mut self) -> ShellStreamItem {
        match self.next_stream().await {
            StreamItem::Shell(item) => item,
            other => panic!("期望壳流项，实际 {other:?}"),
        }
    }

    async fn next_server_config(&mut self) -> ServerConfigItem {
        match self.next_stream().await {
            StreamItem::ServerConfig(item) => item,
            other => panic!("期望 server 配置流项，实际 {other:?}"),
        }
    }

    /// 等连接被 server 关掉（撤销后该客户端的所有连接都该断）。
    async fn wait_closed(&mut self) {
        let closed = timeout(Duration::from_secs(10), async {
            loop {
                match self.socket.next().await {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(_)) => continue,
                }
            }
        });
        assert!(closed.await.is_ok(), "撤销后连接应被断开");
    }
}

fn client_info(label: &str) -> ClientInfo {
    ClientInfo {
        label: label.to_owned(),
        kind: ClientKind::Cli,
        version: "2027.1.1".to_owned(),
        protocol_version: PROTOCOL_VERSION,
    }
}

fn auth(credential: &str, label: &str) -> ClientMethod {
    ClientMethod::Auth(AuthRequest {
        credential: credential.to_owned(),
        client: client_info(label),
        cwd: None,
    })
}

async fn authenticate(client: &mut Client, credential: &str, label: &str) -> AuthResult {
    match client.request(auth(credential, label)).await {
        ResponseResult::Ok {
            value: ResponseValue::Auth(result),
        } => result,
        other => panic!("认证应答形状不对: {other:?}"),
    }
}

/// 建一个临时目录当项目路径（server 会校验它在自己设备上真实存在）。
fn temp_project_dir() -> PathBuf {
    let path = repo_tmp_dir().join(format!(
        "aacode-ws-project-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("系统时间")
            .as_nanos()
    ));
    std::fs::create_dir_all(&path).expect("创建临时项目目录");
    path
}

/// server 配置流：订阅即推一份完整 agent 列表，之后每次变化整份覆盖（无游标、无重放）。
#[tokio::test]
async fn server_config_stream_pushes_agent_list() {
    let _guard = lock_ws_test().await;
    let server = Server::start().await;
    let mut client = Client::connect(server.port).await;
    assert!(authenticate(&mut client, &server.code, "laptop").await.ok);

    client
        .send(ClientMethod::SubscribeServerConfig)
        .await;
    match client.next_server_config().await {
        // 订阅起点必须是整份配置（不是某种增量）：客户端拿它建立基准。
        ServerConfigItem::Snapshot { config } => {
            // 临时 home 里没有配置，列表通常是空的；要验的是「整份状态」这个形状：
            // 每个条目都必须带标识（不是增量、不是 id 列表）。
            assert!(
                config.providers.iter().all(|agent| !agent.agent_id.is_empty()),
                "配置流给的是完整 agent 描述"
            );
        }
        other => panic!("首项应为 Snapshot，实际 {other:?}"),
    }

    // 与壳流互不影响：配置流订阅后，壳订阅仍按自己的快照/序号走。
    client
        .send(ClientMethod::SubscribeShell(SubscribeShellRequest {
            after_sequence: None,
            request_completion_marker: None,
        }))
        .await;
    assert!(matches!(
        client.next_shell().await,
        ShellStreamItem::Snapshot { .. }
    ));
}

/// R2 + R6：未认证的连接拿不到任何数据；错误配对码只回分类失败，不泄漏凭据。
#[tokio::test]
async fn unauthenticated_connection_gets_no_data() {
    let _guard = lock_ws_test().await;
    let server = Server::start().await;
    let mut client = Client::connect(server.port).await;

    match client.request(ClientMethod::ThreadList).await {
        ResponseResult::Error(ResponseError::Unauthenticated) => {}
        other => panic!("未认证的连接不该拿到数据: {other:?}"),
    }

    // 形如配对码但不是当前值的输入：走配对码分支，回可区分的失败分类。
    let wrong = format!("A{}", &server.code[1..]);
    let result = authenticate(&mut client, &wrong, "intruder").await;
    assert!(!result.ok);
    assert_eq!(result.reason, Some(AuthFailure::InvalidPairingCode));
    assert!(result.client_id.is_none());
    assert!(result.client_token.is_none());
}

/// P1：失败按 `kind` 分类，客户端不必再靠文案判断（这里验「目标不存在」那两档）。
#[tokio::test]
async fn typed_errors_classify_missing_targets() {
    let _guard = lock_ws_test().await;
    let server = Server::start().await;
    let mut client = Client::connect(server.port).await;
    assert!(authenticate(&mut client, &server.code, "laptop").await.ok);

    match client
        .request(ClientMethod::ThreadSetTitle(ThreadSetTitleRequest {
            thread_id: "missing".to_owned(),
            title: "新标题".to_owned(),
        }))
        .await
    {
        ResponseResult::Error(ResponseError::NotFound { resource, id }) => {
            assert_eq!(resource, ResourceKind::Thread);
            assert_eq!(id, "missing");
        }
        other => panic!("未知会话应回 NotFound: {other:?}"),
    }

    // 未知项目在建会话之前就被拦下（不需要 agent，也不该去拉起进程）。
    match client
        .request(ClientMethod::ThreadNew(ThreadNewRequest {
            agent: "any".to_owned(),
            project_id: "missing".to_owned(),
            model_selection: None,
        }))
        .await
    {
        ResponseResult::Error(ResponseError::NotFound { resource, id }) => {
            assert_eq!(resource, ResourceKind::Project);
            assert_eq!(id, "missing");
        }
        other => panic!("未知项目应回 NotFound: {other:?}"),
    }
}

/// R3 + R5 + R4：配对拿每客户端凭据 → 复用它重连 → 撤销后连接断开。
#[tokio::test]
async fn pairing_issues_reusable_client_token_and_revoke_disconnects() {
    let _guard = lock_ws_test().await;
    let server = Server::start().await;
    let mut first = Client::connect(server.port).await;

    let result = authenticate(&mut first, &server.code, "laptop").await;
    assert!(result.ok, "正确配对码应认证成功");
    let client_id = result.client_id.expect("认证应给 client_id");
    let client_token = result.client_token.expect("认证应给 client_token");
    assert!(!result.default_cwd.is_empty(), "认证结果要给出默认 cwd");
    // client_token 是客户端自己的凭据，不是配对码。
    assert_ne!(client_token, server.code, "不该回显全局/配对凭据");

    // 认证后命令可用。
    match first.request(ClientMethod::ThreadList).await {
        ResponseResult::Ok {
            value: ResponseValue::Threads(threads),
        } => assert!(threads.is_empty()),
        other => panic!("认证后应能列会话: {other:?}"),
    }

    // 订阅一个不存在的线程：流不成立，直接回终态（而不是永远挂一条空流）。
    first
        .send(ClientMethod::SubscribeThread(SubscribeThreadRequest {
            thread_id: "s1".to_owned(),
            after_sequence: None,
            request_completion_marker: Some(true),
        }))
        .await;
    match first.next_frame().await {
        ServerFrame::StreamEnd {
            error: Some(ResponseError::NotFound { resource, id }),
            ..
        } => {
            assert_eq!(resource, ResourceKind::Thread);
            assert_eq!(id, "s1");
        }
        other => panic!("未知线程的订阅应以 NotFound 结束: {other:?}"),
    }

    // 凭据复用：第二次连接直接用 client_token，不再消耗配对码，且是同一条记录（R5）。
    let mut second = Client::connect(server.port).await;
    let again = authenticate(&mut second, &client_token, "laptop").await;
    assert!(again.ok);
    assert_eq!(
        again.client_id.as_deref(),
        Some(client_id.as_str()),
        "复用凭据应命中同一条记录"
    );
    assert_eq!(
        again.client_token.as_deref(),
        Some(client_token.as_str()),
        "已登记的凭据不再换新"
    );

    // 撤销：登记表置撤销时间，并断开该客户端的所有连接（R4）。
    match first
        .request(ClientMethod::ClientRevoke(ClientRevokeRequest {
            client_id: client_id.clone(),
        }))
        .await
    {
        ResponseResult::Ok {
            value: ResponseValue::Clients(clients),
        } => {
            let revoked = clients
                .iter()
                .find(|entry| entry.client_id == client_id)
                .expect("登记表里应有该客户端");
            assert!(revoked.revoked_at.is_some(), "撤销后应带撤销时间");
        }
        other => panic!("撤销应回最新客户端列表: {other:?}"),
    }
    first.wait_closed().await;
    second.wait_closed().await;

    // 撤销后的凭据不能再用：分类为 RevokedCredential，提示需要重新配对。
    let mut third = Client::connect(server.port).await;
    let result = authenticate(&mut third, &client_token, "laptop").await;
    assert!(!result.ok);
    assert_eq!(result.reason, Some(AuthFailure::RevokedCredential));
}

/// v4 主链路：订阅壳拿快照 → 增量 → 记下游标续传 → 游标超前回 snapshot-required。
#[tokio::test]
async fn shell_subscription_snapshot_increment_and_resume() {
    let _guard = lock_ws_test().await;
    let server = Server::start().await;
    let mut client = Client::connect(server.port).await;
    assert!(authenticate(&mut client, &server.code, "laptop").await.ok);

    // 1) 首次订阅：快照 + Synchronized，快照序号就是起点。
    let shell_stream = client
        .send(ClientMethod::SubscribeShell(SubscribeShellRequest {
            after_sequence: None,
            request_completion_marker: Some(true),
        }))
        .await;
    let snapshot_sequence = match client.next_shell().await {
        ShellStreamItem::Snapshot { snapshot } => {
            assert!(snapshot.projects.is_empty());
            assert!(snapshot.threads.is_empty());
            snapshot.snapshot_sequence
        }
        other => panic!("首次订阅应先回快照: {other:?}"),
    };
    assert!(matches!(
        client.next_shell().await,
        ShellStreamItem::Synchronized
    ));

    // 2) 加项目：状态变化从壳流来（应答只有 Ack）。
    let project_dir = temp_project_dir();
    match client
        .request(ClientMethod::ProjectAdd(ProjectAddRequest {
            path: project_dir.to_string_lossy().into_owned(),
            title: Some("ws 测试".to_owned()),
        }))
        .await
    {
        ResponseResult::Ack => {}
        other => panic!("ProjectAdd 应回 Ack: {other:?}"),
    }
    let (first_sequence, project_id) = match client.next_shell().await {
        ShellStreamItem::ProjectUpdated { sequence, project } => {
            assert!(sequence > snapshot_sequence, "增量序号要接在快照之后");
            assert_eq!(project.title, "ws 测试");
            (sequence, project.id)
        }
        other => panic!("ProjectAdd 应推 project.updated: {other:?}"),
    };

    // 3) 带着游标续传：已经追平，所以不会重发旧增量；之后的事件接着来。
    client
        .send(ClientMethod::SubscribeShell(SubscribeShellRequest {
            after_sequence: Some(first_sequence),
            request_completion_marker: None,
        }))
        .await;
    match client
        .request(ClientMethod::ProjectRemove(ProjectRemoveRequest { id: project_id }))
        .await
    {
        ResponseResult::Ack => {}
        other => panic!("ProjectRemove 应回 Ack: {other:?}"),
    }
    match client.next_shell().await {
        ShellStreamItem::ProjectRemoved { sequence, .. } => {
            assert!(sequence > first_sequence, "续传后的增量序号继续递增")
        }
        other => panic!("ProjectRemove 应推 project.removed（新流上）: {other:?}"),
    }

    // 4) 游标超前（例如客户端来自另一个进程）：重放不了，回 snapshot-required。
    let shell_stream = client
        .send(ClientMethod::SubscribeShell(SubscribeShellRequest {
            after_sequence: Some(9_999),
            request_completion_marker: None,
        }))
        .await;
    assert!(matches!(
        client.next_shell().await,
        ShellStreamItem::SnapshotRequired
    ));

    // 5) 订阅不存在的线程：流不成立，直接以 NotFound 结束（不留下永远安静的流）。
    client
        .send(ClientMethod::SubscribeThread(SubscribeThreadRequest {
            thread_id: "s1".to_owned(),
            after_sequence: Some(42),
            request_completion_marker: None,
        }))
        .await;
    match client.next_frame().await {
        ServerFrame::StreamEnd {
            error: Some(ResponseError::NotFound { resource, id }),
            ..
        } => {
            assert_eq!(resource, ResourceKind::Thread);
            assert_eq!(id, "s1");
        }
        other => panic!("未知线程的订阅应以 NotFound 结束: {other:?}"),
    }

    // 6) 中断订阅 = 结束这条流（对齐 Effect RPC 的 Interrupt）：收到终态，
    //    之后一元命令照常可用。
    client
        .socket
        .send(Message::Text(
            ClientFrame::Interrupt {
                request_id: shell_stream,
            }
            .to_json()
            .into(),
        ))
        .await
        .expect("发送中断");
    match client.next_frame().await {
        ServerFrame::StreamEnd {
            request_id,
            error: Some(error),
            ..
        } => {
            assert_eq!(request_id, shell_stream);
            assert_eq!(error, ResponseError::Interrupted);
        }
        other => panic!("中断订阅应回流的终态: {other:?}"),
    }
    assert!(matches!(
        client.request(ClientMethod::ClientList).await,
        ResponseResult::Ok {
            value: ResponseValue::Clients(_)
        }
    ));
    let _ = std::fs::remove_dir_all(&project_dir);
}

/// P2：线程关闭 = 订阅它的流收到终态，而不是永远安静地挂着。
#[tokio::test]
async fn closing_a_thread_completes_its_stream() {
    let _guard = lock_ws_test().await;
    let server = Server::start().await;
    let mut client = Client::connect(server.port).await;
    assert!(authenticate(&mut client, &server.code, "laptop").await.ok);

    let project_dir = temp_project_dir();
    assert!(matches!(
        client
            .request(ClientMethod::ProjectAdd(ProjectAddRequest {
                path: project_dir.to_string_lossy().into_owned(),
                title: Some("ws 测试".to_owned()),
            }))
            .await,
        ResponseResult::Ack
    ));
    let project_id = match client.request(ClientMethod::ProjectList).await {
        ResponseResult::Ok {
            value: ResponseValue::Projects(projects),
        } => projects[0].id.clone(),
        other => panic!("应能列出项目: {other:?}"),
    };
    // 建线程要求 agent 已登记：加一个不会被真正拉起的自定义 agent。
    assert!(matches!(
        client
            .request(ClientMethod::AgentAdd(AgentAddRequest {
                agent_id: "noop".to_owned(),
                command: "/bin/true".to_owned(),
                args: Vec::new(),
            }))
            .await,
        ResponseResult::Ack
    ));
    let agent = match client.request(ClientMethod::AgentList).await {
        ResponseResult::Ok {
            value: ResponseValue::Agents(agents),
        } => agents[0].agent_id.clone(),
        other => panic!("应能列出 agent: {other:?}"),
    };
    let thread_id = match client
        .request(ClientMethod::ThreadNew(ThreadNewRequest {
            agent,
            project_id,
            model_selection: None,
        }))
        .await
    {
        ResponseResult::Ok {
            value: ResponseValue::ThreadCreated(created),
        } => created.thread_id,
        other => panic!("建线程应成功: {other:?}"),
    };

    let thread_stream = client
        .send(ClientMethod::SubscribeThread(SubscribeThreadRequest {
            thread_id: thread_id.clone(),
            after_sequence: None,
            request_completion_marker: Some(true),
        }))
        .await;
    assert!(matches!(
        client.next_stream().await,
        StreamItem::Thread {
            item: ThreadStreamItem::Snapshot { .. },
            ..
        }
    ));
    assert!(matches!(
        client.next_stream().await,
        StreamItem::Thread {
            item: ThreadStreamItem::Synchronized,
            ..
        }
    ));

    // 关闭线程：流的终态与 ThreadClose 的 Ack 都到（顺序不保证）。
    let close_id = client
        .send(ClientMethod::ThreadClose(ThreadCloseRequest {
            thread_id: thread_id.clone(),
        }))
        .await;
    let (mut ended, mut acked) = (false, false);
    for _ in 0..2 {
        match client.next_frame().await {
            ServerFrame::StreamEnd {
                request_id,
                error: None,
                ..
            } => {
                assert_eq!(request_id, thread_stream);
                ended = true;
            }
            ServerFrame::Response {
                request_id,
                result: ResponseResult::Ack,
            } if request_id == close_id => acked = true,
            other => panic!("关闭线程只该产生终态与 Ack: {other:?}"),
        }
    }
    assert!(ended && acked);
    let _ = std::fs::remove_dir_all(&project_dir);
}


/// 读引导文件。server 是先打印启动信息再写文件，测试要等一下。
async fn bootstrap(server: &Server) -> aacode_contracts::LocalBootstrap {
    let path = server.home.join("local_server.json");
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(bootstrap) = serde_json::from_str(&text) {
                return bootstrap;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("引导文件未写出: {}", path.display());
}

/// 桌面端拉起的 server（默认参数不指定 `--bind`，即 0.0.0.0 → 对外可达）：
/// 引导文件里带当前配对码，桌面端据此打印 `http://host/#token=CODE`，
/// 浏览器打开即配对，不用手抄终端里的码。
#[tokio::test]
async fn managed_local_bootstrap_carries_a_usable_pairing_code() {
    let _guard = lock_ws_test().await;
    let server = Server::spawn("0.0.0.0", true).await;
    let bootstrap = bootstrap(&server).await;
    let code = bootstrap.pairing_code.clone().expect("需要配对的 server 应写配对码");
    assert_eq!(code, server.code, "写的应是当前配对码");

    let mut client = Client::connect(server.port).await;
    let result = authenticate(&mut client, &code, "browser@127.0.0.1").await;
    assert!(result.ok, "引导文件里的配对码应能通过认证: {result:?}");
    assert!(result.client_id.is_some());
}

/// 用户自己起、只监听 loopback 的 server：loopback 地址即信任，浏览器免配对，
/// 引导文件里不该出现配对码（桌面端也就打印普通地址）。
#[tokio::test]
async fn loopback_trusting_bootstrap_has_no_pairing_code() {
    let _guard = lock_ws_test().await;
    let server = Server::spawn("127.0.0.1", false).await;
    let bootstrap = bootstrap(&server).await;
    assert!(bootstrap.pairing_code.is_none());
}

/// dev 共享 server：多个客户端（多个桌面端）可以同时在线；只断开一个时它继续服务，
/// 全部断开后自己退出，不留孤儿进程。
#[tokio::test]
async fn shared_server_serves_many_clients_and_quits_after_last_leaves() {
    let _guard = lock_ws_test().await;
    let mut server = Server::spawn_with(
        "127.0.0.1",
        true,
        &[("AACODE_SERVER_EXIT_WITH_CLIENTS", "1")],
    )
    .await;
    // 桌面端的凭据来自引导文件（同一 token → 同一个 client 记录），这里照抄。
    let token = bootstrap(&server).await.token;

    let mut first = Client::connect(server.port).await;
    let mut second = Client::connect(server.port).await;
    assert!(authenticate(&mut first, &token, "one@127.0.0.1").await.ok);
    assert!(authenticate(&mut second, &token, "two@127.0.0.1").await.ok);

    // 只断开一个：server 还有客户端，不该退出。
    drop(first);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        server.child.try_wait().expect("查询子进程").is_none(),
        "还有客户端在线时 server 不该退出"
    );

    // 全部断开：等它自己退出。
    drop(second);
    assert!(
        timeout(Duration::from_secs(15), server.child.wait()).await.is_ok(),
        "最后一个客户端断开后 server 应自行退出"
    );
}

/// 心跳：`ping` 立刻回 `pong`（认证前后都一样——它不属于方法调用）。
#[tokio::test]
async fn ping_gets_pong() {
    let _guard = lock_ws_test().await;
    let server = Server::start().await;
    let mut client = Client::connect(server.port).await;

    // 认证前：心跳不该被当成「未认证调用」。
    client
        .socket
        .send(Message::Text(ClientFrame::Ping.to_json().into()))
        .await
        .expect("发送 ping");
    assert!(matches!(client.next_frame().await, ServerFrame::Pong));

    assert!(authenticate(&mut client, &server.code, "laptop").await.ok);
    client
        .socket
        .send(Message::Text(ClientFrame::Ping.to_json().into()))
        .await
        .expect("发送 ping");
    assert!(matches!(client.next_frame().await, ServerFrame::Pong));
}

/// 控制帧不改变连接状态：未知请求的中断、未知流的确认都被忽略，连接继续可用。
#[tokio::test]
async fn unknown_control_frames_are_ignored() {
    let _guard = lock_ws_test().await;
    let server = Server::start().await;
    let mut client = Client::connect(server.port).await;
    assert!(authenticate(&mut client, &server.code, "laptop").await.ok);

    // 请求号 / 流 id 都不存在：没有可取消、可推进的东西，不该有额外应答或断连。
    for frame in [
        ClientFrame::Interrupt { request_id: 9999 },
        ClientFrame::Ack {
            stream: 4242,
            through: 7,
        },
    ] {
        client
            .socket
            .send(Message::Text(frame.to_json().into()))
            .await
            .expect("发送控制帧");
    }

    match client.request(ClientMethod::ThreadList).await {
        ResponseResult::Ok {
            value: ResponseValue::Threads(_),
        } => {}
        other => panic!("控制帧之后连接应照常工作: {other:?}"),
    }
}

/// 用凭据换浏览器会话 Cookie：真发一条 HTTP POST（WS 客户端没有 cookie jar）。
async fn post_browser_session(port: u16, credential: &str) -> (u16, Option<String>, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let body = serde_json::json!({
        "credential": credential,
        "client": {
            "label": "browser",
            "kind": "web",
            "version": "2027.1.1",
            "protocol_version": PROTOCOL_VERSION,
        },
    })
    .to_string();
    let request = format!(
        "POST /auth/browser-session HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("连上 HTTP");
    stream.write_all(request.as_bytes()).await.expect("写请求");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .await
        .expect("读响应");
    let (head, body) = response.split_once("\r\n\r\n").expect("响应含头与体");
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .expect("状态行含状态码");
    let cookie = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("set-cookie")
            .then(|| value.split(';').next().unwrap_or(value).trim().to_owned())
    });
    (status, cookie, body.to_owned())
}

/// R11：浏览器用凭据换 HttpOnly Cookie，之后只凭 Cookie 就能认证 WS。
#[tokio::test]
async fn browser_session_cookie_authenticates_websocket() {
    let _guard = lock_ws_test().await;
    let server = Server::start().await;
    let mut paired_client = Client::connect(server.port).await;
    let paired = authenticate(&mut paired_client, &server.code, "browser").await;
    assert!(paired.ok);
    let token = paired.client_token.clone().expect("认证成功应下发凭据");

    let (status, cookie, body) = post_browser_session(server.port, &token).await;
    assert_eq!(status, 200, "{body}");
    let cookie = cookie.expect("应设置会话 Cookie");
    assert!(
        cookie.starts_with(&format!("aacode_session_{}=", server.port)),
        "{cookie}"
    );

    // 只凭 Cookie：Auth 帧里没有凭据，仍然认证成功，且还是同一个客户端。
    let mut via_cookie = Client::connect_with_cookie(server.port, &cookie).await;
    let result = authenticate(&mut via_cookie, "", "browser").await;
    assert!(result.ok, "{:?}", result.reason);
    assert_eq!(result.client_id, paired.client_id);

    // 没有 Cookie 时同样的空凭据被拒：说明上面不是 loopback 放行。
    let mut plain = Client::connect(server.port).await;
    assert!(!authenticate(&mut plain, "", "browser").await.ok);
}

/// 错误的凭据换不到 Cookie。
#[tokio::test]
async fn browser_session_rejects_bad_credential() {
    let _guard = lock_ws_test().await;
    let server = Server::start().await;
    let (status, cookie, body) = post_browser_session(server.port, "not-a-credential").await;
    assert_eq!(status, 401, "{body}");
    assert!(cookie.is_none());
}

/// 显式关闭认证：空凭据也能直接用。
#[tokio::test]
async fn unsafe_no_auth_accepts_empty_credential() {
    let _guard = lock_ws_test().await;
    let server = Server::spawn_unsafe_no_auth().await;
    let mut client = Client::connect(server.port).await;
    let result = authenticate(&mut client, "", "laptop").await;
    assert!(result.ok, "{:?}", result.reason);
}
