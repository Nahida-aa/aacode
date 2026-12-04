# 客户端 / 服务端分层重构计划

> 性质：计划文档（怎么改、按什么顺序）。
> 需求判据见 [`../requirements/remote-auth-and-storage.md`](../requirements/remote-auth-and-storage.md)；
> 决策依据见 [ADR 0006](../decisions/0006-auth-policy-and-credentials.md)、[ADR 0007](../decisions/0007-acp-types-runtime-and-client-layering.md)。
> 前提：**未发布标准版**，不做兼容层、不留 re-export 过渡，旧路径直接删。

## 1. 重构前的现状问题（事实）

| 问题 | 证据 |
|---|---|
| 类型库与 agent 运行时同包 | `acp_client` 同时导出 `entries`（纯投影）与 `spawn` / `session_loop`（`std::process` + `blocking`）：`packages/acp_client/src/lib.rs:5-45`、`spawn.rs:86-141` |
| 协议层被进程栈污染 | `aacode_contracts` 依赖 `acp_client`，浏览器端被迫绕过 tokio/uuid 限制才能编译 |
| 连接状态没有 owner | desktop 在 `server_client.rs:96-113` 自己退避、`connection.rs:239-270` 自己维护重试状态；CLI `remote.rs` 另写一套且没有重连；`aacode_transport` 只给裸通道 |
| 传输与持久化耦合 | `packages/client`（现 `client_runtime/transport`）的 `src/lib.rs` 601 行：`ConnectionTarget` + 目录 + 文件存储 + 浏览器存储 + 握手 + `RemoteConnection` 全在一个文件 |
| server 连接语义集中在一个文件 | `server/src/main.rs` 697 行：启动、WS 循环、Auth、分发、广播、HTTP；认证是循环里的 `code == state.code || code == state.access_token` |

## 2. 目标包图

```text
acp_types ──────────────► aacode_contracts ──────────────┐
   ▲                                                     │
   └── acp_runtime ─────► server                         │
                                                         │
aacode_storage ◄── aacode_connection ──► desktop / cli / web / mobile
                        ▲
                aacode_transport

aacode_contracts ──► aacode_client_state ──► desktop / cli / web / mobile
                              ▲
                      aacode_storage（只取 Storage 接口，用于环境缓存信封）
```

依赖单向，**不允许反向**：`aacode_contracts` 不认识 `acp_runtime`；`aacode_transport` 不认识目录与凭据；`aacode_connection` 不认识任何平台 API。

| 包（目录） | 只负责 | 禁止 |
|---|---|---|
| `acp_types`（`packages/acp_types`） | 纯 serde DTO、线程投影、permission/elicitation 提示结构 | 进程、stdio、tokio runtime |
| `acp_runtime`（`packages/acp_runtime`） | spawn agent、session loop、`probe_capabilities`、`list_agent_sessions` | 被 client / protocol 依赖 |
| `aacode_contracts`（`packages/contracts`） | wire 枚举与 DTO，只依赖 `acp_types` | 任何运行时依赖 |
| `aacode_rpc`（`packages/rpc`） | 两端共用的连接层运行时：服务端 `Hub`（流注册表 / 订阅 / 背压）+ `EventLog`（可重放的应用事件、有界裁剪）、客户端 `ClientRpc`（请求号 + 等待者） | 定时器（native tokio / 浏览器 gloo 由 transport 决定）、业务字段 |
| `aacode_storage`（`packages/storage`） | 异步 `Storage` trait + File / IndexedDB 实现 | 知道任何业务字段 |
| `aacode_transport`（`packages/client_runtime/transport`） | `ConnectionTarget`（不含凭据）、descriptor 探测与校验、WS 握手；native/browser 两实现 | 目录、凭据持久化、重连 |
| `aacode_connection`（`packages/client_runtime/connection`） | 连接目录、凭据库、连接 supervisor、事件流、命令队列 | 平台 API、UI、`cfg(target_arch)` 分支 |
| `aacode_client_state`（`packages/client_runtime/state`） | 客户端共享的状态投影：壳（项目 / 线程表）、server 配置（agent provider 列表）、每条线程的游标；`apply(StreamItem)` 给出「下一件要做的事」（含要不要重订阅）；`cache` 模块是环境缓存（缓存优先渲染）的接口与落盘信封 | UI、渲染、平台分支；具体存储后端（由客户端注入 `aacode_storage` 的实现） |

目录上按层分组：`packages/client_runtime/{transport, connection, state}`（对齐 t3code `client-runtime` 的
`rpc/` + `connection/` + `state/`）；Cargo 不产生命名空间，crate 名是 `aacode_transport` / `aacode_connection`
/ `aacode_client_state`。
`runtime` 一词只保留给 `acp_runtime`（agent 进程），客户端这层一律叫 connection。

协议（`aacode_contracts`）一变就牵连所有客户端，是因为各端原先各自手写「帧 → 状态」。这份投影把
序号推进、快照 / 增量、`snapshot-required`、server 配置的整份 Snapshot 与去重收成一份，桌面端 / CLI / Web 只消费
`Outcome`；各端留下的只有渲染（条目怎么画成聊天记录）。

壳与 server 配置还会按 server 身份（`server_id`）落到本地（`client_state::cache`，对齐 t3code 的
`EnvironmentCacheStore`）：启动先用缓存上屏，订阅带缓存游标只补增量；数据来源由 `Source`（cache / live）标出，
缓存只作初值，live 先到时不会被盖回去。

RPC 的运行时是**两端共有**的，所以不放在 `client_runtime` 下：`aacode_contracts` 是 schema
（`ClientFrame` / `ClientMethod` / `ServerFrame` / `StreamItem`），`aacode_rpc` 是两端各自的机制
（服务端 `Hub` 的流注册表 + `EventLog` 的事件日志、客户端 `ClientRpc`）；`aacode_transport` 只管
一条连接的 wire 机制。对应 Zed 的 `crates/proto` + `crates/rpc`。

## 3. 关键接口

### 3.1 ConnectionTarget 不带凭据

```rust
// 连接层（aacode_connection::ConnectionTarget）：只描述「怎么到达」，不含凭据
pub enum ConnectionTarget {
    Primary { host: String },                 // 主环境：地址与凭据由宿主/页面给，不承诺本机
    Bearer  { connection_id: String },        // 存档直连：地址在 profile，凭据按同一个 id 取
    Relay { environment_id: String },         // TODO：云端中转，未实现
    Ssh   { connection_id: String },          // TODO：SSH 隧道，未实现
}
// 传输层（aacode_transport）只接收 Connection 层解析出的 Endpoint { host }，不认识 target。
```

凭据由 `CredentialStore` 按 `connection_id` 提供（`Primary` 的凭据不落库，每次由引导文件
提供）；连接顺序固定为「拉 descriptor → 校验 `server_id` 与协议版本 → 才发送凭据」。

### 3.2 异步存储

```rust
pub trait Storage {
    async fn load(&self, key: &str) -> Result<Option<String>, String>;
    async fn save(&self, key: &str, value: &str) -> Result<(), String>;
}
```

不做 `Send` 约束（浏览器的 future 不 `Send`）；native 用 `tokio::fs` + 临时文件 rename（0600）。

### 3.3 连接 supervisor（唯一重试 owner）

```text
Disconnected → Connecting → Authenticating → Ready
                    ↑              │
                    └── Reconnecting{attempt, reason} ←┘
```

对外只暴露 `Event::StateChanged` / `Event::Host(ServerFrame)` 与 `send(ClientMethod)`；
凭据失效（不可重试）与网络断开（可重试）必须分开（需求 R6）。

### 3.4 认证协议

```text
ClientMethod::Auth(AuthRequest { credential, client: ClientInfo, cwd })   // label / kind / version
ResponseValue::Auth(AuthResult { ok, reason, client_id, client_token, default_cwd })
```

`client_token` 是**该客户端自己的**长期凭据，不再是 server 全局 token；server 侧新增
`ClientRegistry`（0600）支持列出与撤销。

## 4. 阶段

### P1 拆 `acp_types` / `acp_runtime`（已完成）

- `acp_types`（`packages/acp_types`）：`entries` / `config_options` / `compat`、permission 与
  elicitation 的提示结构、`agent_info` 的 DTO、`DiscoveredSession`。只依赖
  `agent-client-protocol-schema`（wire 类型，不经过 SDK）、`serde`、`indexmap`。
- `acp_runtime`（`packages/acp_runtime`）：`agent_handle`（`AgentHandleStore`：agent 句柄 / 会话分离、
  响应前暂存与会话路由）、`spawn`、`session`、`session_v1`、`session_loop`、
  `probe_capabilities`、`list_agent_sessions`、权限 / elicitation 交互通道；
  `AcpAgentSpec::from_descriptor` 取代 `AgentDescriptor::spec()`。
- `aacode_contracts` 只依赖 `acp_types`；desktop / agents / CLI / server 按需分别依赖两个包。
- 验收：`cargo check --workspace --all-targets`、`cargo test --workspace` 通过；
  `cargo tree -p aacode_contracts --target wasm32-unknown-unknown` 里没有
  `blocking` / `async-process` / `tokio` / `libc` / `uuid`——协议层已完全脱离进程栈与随机源。

### P2 拆 `aacode_storage` / `aacode_connection`（已完成）

- `Storage`、`FileStorage`、`LocalStorage`、`ConnectionCatalog` 从 `aacode_transport` 迁出。
- 目录与凭据分成两个 store（需求 R8）；存储接口异步化（R9）。
- 引入 `ConnectionManager`，用假 transport + 内存 storage 写状态机单测。
- 验收：`packages/client_runtime/transport` 只剩 `ConnectionTarget`、`fetch_descriptor`、`connect` 和 `RemoteConnection`；
  目录/凭据代码零 `cfg(feature)`。

### P3 desktop / CLI 改用 `aacode_connection`（已完成）

- 删除 `desktop/src/server_client.rs` 的退避与 `connection.rs` 里的重试状态机。
- CLI 的 `remote.rs` 只保留 REPL 命令解析，连接与重连交给 `aacode_connection`。
- 验收：全仓只剩一份退避实现；两端行为不变。

### P4 server 认证重构（已完成）

- 新增 `server/src/auth/`：`policy`（`DesktopManagedLocal` / `LoopbackBrowser` / `RemoteReachable` /
  `UnsafeNoAuth`）、一次性配对码（TTL + 尝试次数，用掉/过期自动换新）、
  `ClientRegistry`（0600，只存摘要）、`revoke`。
- `AuthResult` 不再回传全局 token；`/environment` 返回 `ServerAuthDescriptor`
  （策略 + 引导/会话方式）供客户端选择交互。
- 浏览器会话：`POST /auth/browser-session` 用凭据换 HttpOnly Cookie，WS 握手接受 Cookie。
- 新增 CLI 管理命令（列出 / 撤销客户端）。
- 验收：需求 R1–R6 的验收判据逐条可测。WS 级端到端（真实起进程，loopback 当远端首次连接）
  见 `packages/apps/server/tests/ws_auth.rs`：未认证被拒、配对码错误分类、配对发凭据、
  凭据复用、撤销断连。

落地细节：`Auth.credential` 按「本机引导凭据 → 已登记凭据 → 一次性配对码 → loopback 信任」
的顺序判定；失败分类见协议里的 `AuthFailure`（错误码/文案可区分且不含凭据）。
客户端侧：`ConnectTarget.client` 自报类型/名称/版本，`aacode-cli clients [revoke <ID>]`
走同一条已认证连接列出/撤销；撤销会通过广播通知该客户端的现有连接断开。

### P5 Web / 移动接入（Web 已完成，移动端待实现）

- Web（`packages/apps/web`）：iced wasm 入口 + IndexedDB 存储 + fragment 配对；
  `aacode-server up --web-dir=<dist>` 托管静态资源，启动信息里给出「浏览器」地址。
  - 配对码只从 `#token=` 进，读到即用 `history.replaceState` 剥离（需求 R3）；
    同源托管时 host 取 `location.host`，跨源托管可在 fragment 里带 `host=`。
  - 浏览器跟随页面协议选 `http/https` 与 `ws/wss`（`aacode_transport` 的 browser 实现），
    这样 Tailscale serve / 隧道下的 HTTPS 页面不会被当成混合内容拦掉。
  - `aacode_storage::IndexedDbStorage` 取代 localStorage：接口仍是异步 `Storage`（R9），
    目录损坏时按空目录启动并告警（R10）。
  - 连接仍由 `aacode_connection::ConnectionManager` 唯一 owner：浏览器没有 tokio runtime，
    时钟与 sleep 在 `aacode_connection::clock` 里按平台分叉（native = std + tokio，
    wasm = `js_sys::Date` + `setTimeout`）。
  - 验收路径：浏览器打开带配对码的地址 → 会话列表 → 新建/进入会话 → 发消息看流式条目。
- 移动端（`packages/apps/mobile`）：仍是骨架。TODO：配对流程、会话/消息 UI、
  权限与 elicitation 弹层、Android / iOS 构建工程（复用 `aacode_connection`，只换
  storage 与布局）。
- Web 首版的已知缺口（都保留入口，不删）：
  - TODO(server)：没有「取某会话已有条目」的请求，刷新/重连后看不到历史消息。
  - TODO(web)：权限请求与 elicitation 弹层未接，只提示去桌面端处理。
  - TODO(web)：模型 / 思考档位选择（`ThreadConfigOptions`）未展示。

验收：浏览器完成「配对 → 会话列表 → 进会话看消息」。

### P6 server 模块化收尾（已完成）

- `packages/apps/server/src` 的划分：
  - `main.rs`：只做 wiring（mod 声明 + 解析参数 → `bootstrap::run`），39 行。
  - `bootstrap.rs`：`up` 参数解析、启动打印、home 锁 / 监听 / 引导文件 / 运行态文件，最后交给 `http::serve`。
  - `state.rs`：`ServerState`（含 `Hub` + `EventLog`）+ `publish_shell` / `publish_project` /
    `publish_thread_shell` / `broadcast_agents` / `spawn_agent_refresh`。
  - `http.rs`：HTTP 路由（`/healthz`、`/environment`、`/font`、`/ws` 升级入口）、
    `ServeDir` 静态托管、`default_web_dir`、`find_system_font`。
  - `ws.rs`：`ws_upgrade` + `handle_client`（认证、应答帧写回、撤销断连）与订阅入口。
  - `domains/`：认证后方法的实现按领域分（`threads` / `projects` / `agents` /
    `settings` / `clients` / `subscriptions`）。每个方法是一个零大小类型，同时实现
    `aacode_rpc::Method`（请求 / 应答类型绑定）与本模块 `Handler`（行为）；`dispatch`
    对 `ClientMethod` 的穷尽 match 用一行 `call::<M>` 完成接线，新增方法漏写任一处都
    编译不过。
  - `auth/`：策略、配对码、客户端登记表与撤销（不含命令分发）。
- 删除 `server/src/protocol.rs`，全部引用直接用 `aacode_contracts`。
- 验收：`main.rs` < 150 行（实际 39 行）；单文件不再同时持有认证与命令分发。

### P7 命名对齐（已完成）

- 应用层对话实体统一叫 **Thread**（对齐 Zed 的 `Thread`、t3code 的 `Thread`）：
  `ThreadMetadata` / `ThreadStore` / `ThreadImport` / `ThreadsImported` / `ImportedThread`，
  本机 id 字段统一为 `thread_id`；server 的 `SessionRegistry` 改为 `ThreadStore`，
  桌面端 `sessions` 模块改为 `threads`。
- **`session` 只用于 ACP 协议事实**：`session/list`、`session/load`、`session/resume`、
  `agent_session_id`、`DiscoveredAgentSession`、`ImportSelection.session_ids`。
- 会话导入不是 ACP 能力，是 server 行为：`ThreadImport { selections }` 一次覆盖
  多个 agent，每个 agent 可带多条（`opencode:*` / `*`）；能否导入由目标 agent 的
  `list`（发现）与 `load`/`resume`（续聊）决定，没有独立的能力位。
- 连接目录按 t3code 的 environment 模型：`ConnectionCatalog` 存 `Environment`
  （`server_id` + 展示字段 + `routes`），一条路由是 `ConnectionTarget` +
  最近地址 + `RouteKind`；同一 server 的直连 / SSH / relay 不再互相覆盖。
  `RouteKind` 顺序 `Loopback < Lan < Tailnet < Public < Ssh < Relay`，
  自动选路（按顺序探测）仍是 `TODO(routes)`。
  `cargo check -p aacode-server --all-targets`、`cargo test -p aacode-server`（39 项）通过。

### P8 事件日志 + 按游标订阅（已完成）

对齐 t3code 的「应用事件日志 + 按游标订阅」，替换掉 v3 的「按 request_id 应答 +
按 EventScope 推送」：

- **帧**：`ClientRequest { request_id, method }` + `ServerFrame::{Response, Stream}`。
  删除 `ClientFrame` / `HostFrame` / `HostMessage` / `EventScope`。
  （v10 又把客户端帧收成 `ClientFrame` 枚举以承载控制帧：`Request` / `Interrupt` /
  `Ack` / `Ping`；v11 加 `ServerFrame::StreamEnd` 表达流终态，v12 给终态加作用域、
  慢订阅只结束该流，见
  `docs/compare/communication-architecture-and-default-model.md` §1.2.1。）
- **流**：`SubscribeShell` / `SubscribeThread` / `SubscribeServerConfig`。
  壳与线程是有游标、可重放的流：订阅是两段式的（`Hub::subscribe` 进缓冲 → 准备历史
  （快照或重放）→ `Hub::flush` 一次放进队列），顺序永远是「快照 → 重放 → 实时」；
  同一连接对同一作用域只保留一条流（重订阅替换旧流，旧流收到 `StreamEnd`）。
  结束订阅走 RPC 级 `Interrupt`（v11 删掉了业务方法 `Unsubscribe`）。`SubscribeServerConfig` 对齐
  t3code 的 `subscribeServerConfig`：**整份覆盖**（订阅即推一份 `configured`，
  变化再推一份），没有游标、不落事件日志，客户端按 `revision` 丢旧。
- **事件日志**（`aacode_rpc::EventLog`）：壳与每线程两条游标命名空间。线程序号由
  `AcpThread::revision` 在锁内分配（与条目同源），日志只按原样落库；线程实体重建
  （spawn / unload）时作废该线程日志，续传的客户端因此回 `snapshot-required`。
- **预算**：壳缺口 ≤ 1000 条且 ≤ 8MB；线程 ≤ 128 条且 ≤ 2MB；超出、游标超前或已被裁剪
  都回 `snapshot-required`。日志只在内存、有界裁剪（有意偏离 t3code 的落盘）。
- **放弃的字段**：壳事件不再带 `origin`（发起方语义由「应答只回请求方」表达），
  `ThreadCreated` / `WorktreeCreated` 改为一元应答的 `ResponseValue`。
- 验收：`cargo test --workspace` 全绿，含「订阅 → 快照 → 增量 → 续传 → snapshot-required」
  的 WS 级集成测试。

## 5. 删除清单（不做兼容）

- `acp_client` 的 `process/stdio` 全局开启（P1 已删：只有 `acp_runtime` 打开）。
- `server/src/protocol.rs`。
- `ConnectionCatalog` 的同步接口与 `aacode_transport` 里的目录代码。
- `HostMessage::AuthResult.access_token`（全局 token 回显）。
- desktop 的 `backoff` 与 CLI 的伪连接状态。
- 浏览器端对 `uuid` 的依赖与 wasm 随机源补丁（P1 已删：`acp_types` 只依赖 schema crate，
  SDK 的 `unstable_protocol_v2 → schema/uuid` 不会再被打开，`IdempotencyKey` 在线上只是字符串）。

## 6. 顺序理由

P1 是机械拆分、风险最低且立刻让协议层变轻；P2/P3 把"重连只有一份"变成结构保证；
P4 依赖 P2 的凭据模型（否则要做两遍）；P5 依赖 P2 的异步存储与 P1 的轻协议层。
