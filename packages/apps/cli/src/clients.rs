//! `aacode-cli clients`：列出 / 撤销已配对的客户端（需求 R4）。
//!
//! 走的是和 REPL 同一条已认证连接：server 端才持有客户端登记表，
//! 撤销也由 server 执行（并断开该客户端的现有连接）。凭据来源与 `remote` 一致：
//! 本机引导文件、目录里保存的凭据，或显式 `--code`。

use std::time::Duration;

use aacode_contracts::{
    ClientKind, ClientMethod, ClientSummary, ResponseResult, ResponseValue, ServerFrame,
};
use aacode_connection::{
    ClientConnector, ConnectRequest, ConnectionCatalog, ConnectionHandle, ConnectionManager,
    ConnectionProfiles, ConnectionState, Credentials, Event as RuntimeEvent, RetryPolicy, Started,
    local_client,
};
use aacode_storage::FileStorage;

const USAGE: &str = "\
用法:
  aacode-cli clients [选项]                      # 列出已配对的客户端
  aacode-cli clients revoke <CLIENT_ID> [选项]   # 撤销某个客户端（断开它的连接）

选项:
  --host <ADDR>   server 地址；省略时用本机引导文件
  --code <CODE>   配对码（还没有保存的凭据时用）
";

/// 等待 server 响应的上限：管理命令是一次性交互，不该卡住终端。
const TIMEOUT: Duration = Duration::from_secs(15);

pub async fn run(args: &[String]) -> Result<(), String> {
    let mut revoke: Option<String> = None;
    let mut host: Option<String> = None;
    let mut code: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "--host" => {
                index += 1;
                host = args.get(index).cloned();
            }
            "--code" => {
                index += 1;
                code = args.get(index).cloned();
            }
            "revoke" if revoke.is_none() => {
                index += 1;
                revoke = Some(
                    args.get(index)
                        .cloned()
                        .ok_or_else(|| format!("revoke 后面需要 CLIENT_ID\n\n{USAGE}"))?,
                );
            }
            other => return Err(format!("clients 未知参数 `{other}`\n\n{USAGE}")),
        }
        index += 1;
    }

    let home = aacode_util::home();
    let store = FileStorage::new(home.clone());
    let catalog = match ConnectionCatalog::load(store.clone()).await {
        Ok(catalog) => catalog,
        Err(error) => {
            eprintln!("warning: {error}；按空目录启动");
            ConnectionCatalog::empty(store.clone())
        }
    };
    let profiles = match ConnectionProfiles::load(store.clone()).await {
        Ok(profiles) => profiles,
        Err(error) => {
            eprintln!("warning: {error}；按空配置启动（需要重新配对）");
            ConnectionProfiles::empty(store.clone())
        }
    };
    let credentials = match Credentials::load(store).await {
        Ok(credentials) => credentials,
        Err(error) => {
            eprintln!("warning: {error}；需要重新配对");
            Credentials::empty(aacode_storage::FileStorage::new(home.clone()))
        }
    };
    let target = resolve_target(&home, host, code, &catalog, &credentials)?;
    let command = match &revoke {
        Some(client_id) => ClientMethod::ClientRevoke(aacode_contracts::ClientRevokeRequest {
            client_id: client_id.clone(),
        }),
        None => ClientMethod::ClientList,
    };

    let started = ConnectionManager::start(
        ClientConnector,
        target,
        catalog,
        profiles,
        credentials,
        RetryPolicy::default(),
    );
    let handle = started.handle.clone();
    let clients = tokio::time::timeout(TIMEOUT, wait_for_list(started, handle, command))
        .await
        .map_err(|_| "等待 server 响应超时".to_owned())??;

    if revoke.is_some() {
        println!("已撤销；该客户端的现有连接会被断开，其它客户端不受影响。\n");
    }
    print_clients(&clients);
    Ok(())
}

/// 地址与凭据的来源：优先显式参数，其次本机引导文件，最后目录里保存的凭据。
fn resolve_target(
    home: &std::path::Path,
    host: Option<String>,
    code: Option<String>,
    catalog: &ConnectionCatalog<FileStorage>,
    credentials: &Credentials<FileStorage>,
) -> Result<ConnectRequest, String> {
    let bootstrap = aacode_connection::local_bootstrap(home);
    let (host, credential, expected) = match (host, code) {
        (Some(host), Some(code)) => (host, code, None),
        (Some(host), None) => {
            let environment = catalog
                .entries()
                .into_iter()
                .find(|entry| entry.direct_hosts().any(|saved| saved == host))
                .ok_or_else(|| {
                    format!("{host} 没有保存的凭据：请加 --code <配对码> 再试一次")
                })?;
            // 凭据按接入配置 id 落库；主环境没有 id，退回 environment_id。
            let key = environment
                .route_for_host(&host)
                .and_then(|route| route.target.connection_id())
                .map(str::to_owned)
                .unwrap_or_else(|| environment.environment_id.clone());
            let credential = credentials.token(&key).ok_or_else(|| {
                format!("{host} 没有保存的凭据：请加 --code <配对码> 再试一次")
            })?;
            (host, credential, Some(environment.environment_id))
        }
        (None, Some(code)) => {
            let bootstrap = bootstrap.ok_or("没有本机引导文件：请用 --host 指定地址")?;
            (bootstrap.host, code, Some(bootstrap.environment_id))
        }
        (None, None) => {
            let bootstrap = bootstrap.ok_or("没有本机引导文件：请用 --host 指定地址")?;
            (bootstrap.host, bootstrap.token, Some(bootstrap.environment_id))
        }
    };
    let mut target = ConnectRequest::pairing(host, credential)
        .identifying(local_client(ClientKind::Cli, env!("CARGO_PKG_VERSION")));
    if let Some(environment_id) = expected {
        target = target.expecting(environment_id);
    }
    Ok(target)
}

/// 连上 → 发一条管理命令 → 等列表；拿到就结束（drop manager 即断开）。
async fn wait_for_list(
    started: Started<ClientConnector, FileStorage>,
    handle: ConnectionHandle,
    command: ClientMethod,
) -> Result<Vec<ClientSummary>, String> {
    let mut events = started.events;
    let mut manager = Box::pin(started.manager.run());
    let mut sent = false;
    loop {
        tokio::select! {
            _ = manager.as_mut() => {
                // manager 退出（不可重试失败）：把排队的事件读完，给出原因。
                let mut reason = "连接已停止".to_owned();
                while let Ok(event) = events.try_recv() {
                    if let RuntimeEvent::Failed { reason: failed, .. } = event {
                        reason = failed;
                    }
                }
                return Err(reason);
            }
            event = events.recv() => {
                let Some(event) = event else { return Err("连接已停止".to_owned()) };
                match event {
                    RuntimeEvent::StateChanged(ConnectionState::Ready { .. }) => {
                        if !sent {
                            sent = true;
                            handle.send(command.clone())?;
                        }
                    }
                    RuntimeEvent::Host(frame) => match frame {
                        // v4 的一元方法应答只走 `Response`；客户端列表是 `Clients` 载荷。
                        ServerFrame::Response {
                            result:
                                ResponseResult::Ok {
                                    value: ResponseValue::Clients(clients),
                                },
                            ..
                        } => return Ok(clients),
                        ServerFrame::Response {
                            result: ResponseResult::Error(error),
                            ..
                        } => return Err(error.message()),
                        _ => {}
                    },
                    RuntimeEvent::Failed { reason, .. } => return Err(reason),
                    RuntimeEvent::Warning(message) => eprintln!("warning: {message}"),
                    _ => {}
                }
            }
        }
    }
}

fn print_clients(clients: &[ClientSummary]) {
    if clients.is_empty() {
        println!("还没有客户端配对过");
        return;
    }
    for client in clients {
        let label = if client.label.is_empty() {
            "(未命名)"
        } else {
            &client.label
        };
        let status = match &client.revoked_at {
            Some(revoked_at) => format!("已撤销（{revoked_at}）"),
            None => "有效".to_owned(),
        };
        println!(
            "{}  {} {} v{}  {status}",
            client.client_id,
            client.kind.label(),
            label,
            client.version
        );
        println!(
            "    来源 {} · 对端 {} · 配对 {} · 最近 {}",
            client.source.label(),
            if client.peer.is_empty() {
                "未知"
            } else {
                &client.peer
            },
            client.created_at,
            client.last_seen_at
        );
    }
}
