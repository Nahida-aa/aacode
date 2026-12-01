# Agent 连接层重构：连接 / 会话分离 + AgentConnectionStore

> 目标：把「与 server 的连接」和「与 agent 的连接」彻底分开，按 Zed 的
> `AgentConnectionEntry` / `AgentConnectionStatus` 建模 agent 连接，并把连接状态通过协议暴露给客户端。
> 依据：`docs/compare/acp-connection-state.md`（三方对比）。
>
> 本轮已确认：**连 acp_runtime 一起拆**；**连接状态进协议并在 UI 显示**。
>
> 状态：**P1 已完成并提交**（`5431b98`，工作区干净）；**P2–P4 待办**。本版按 review 修订了
> 连接身份、能力类型、路由顺序、P3 保留项、`set_title` 接入、Error 回收，并给 P2 增加路由测试。

## 本版修订点（对照 review）

| review 项 | 落点 |
|---|---|
| 1 计划与现状脱节 | 新增「零、现状」，P1 标为已完成；工作区无未提交改动（`git status` 为空） |
| 2 连接身份不含 env/args | §2.1 身份加 `spec` 指纹（command/args/env/extend_env/process_group） |
| 3 `capabilities: v2::AgentCapabilities` 违背约定 | §2.3 改存 `AcpInitializeResponse` |
| 4 通知路由只按单值 `own_session_id` | §2.5 四级路由顺序 + per-session 通道（cancel/idle/follow-up/config） |
| 5 P3 删除项悬空（fork / config_options / import 去重） | §2.6「保留项」清单，明确各自归属 |
| 6 `set_title` 链路没接 | §2.4 `SessionHandle::set_title`（句柄持连接） |
| 7 Error 永久占身份键 | §2.2 Error 非终态 + 空连接回收规则 |
| 建议 P2 加路由测试 | §三 P2 验证 + §四 风险 1 |

## 零、现状（P1 已完成）

已落地的连接状态（都在 `5431b98` 里，无需重做）：

| 层 | 事实 | 位置 |
|---|---|---|
| 协议 | `AgentConnectionStatus { Disconnected, Connecting, Connected }`（`Default` = Disconnected，snake_case） | [agent_info.rs](file:///home/aa/repos/ide_ls/aacode/packages/acp_types/src/agent_info.rs#L164-L178) |
| 协议 | `ThreadSummary.agent_connection`（无 serde default） | [agent_info.rs](file:///home/aa/repos/ide_ls/aacode/packages/acp_types/src/agent_info.rs#L195-L196) |
| server | 过渡映射 `slots_status`：`Live` → Connected、`Pending`/无 → Disconnected | [thread_store.rs](file:///home/aa/repos/ide_ls/aacode/packages/apps/server/src/thread_store.rs#L111-L119) |
| server | `list()` / `summary()` 填状态；连上 / 退回 Pending 时 `publish_shell_update` | [thread_store.rs](file:///home/aa/repos/ide_ls/aacode/packages/apps/server/src/thread_store.rs#L262-L347) |
| 缓存 | `CACHE_SCHEMA_VERSION = 2`；`restore_shell` 把水合线程的 `agent_connection` 归零为 Disconnected | [cache.rs](file:///home/aa/repos/ide_ls/aacode/packages/client_runtime/state/src/cache.rs#L24) |
| 展示 | 桌面侧边栏圆点（●/◐/○）、Web `connection_label`、CLI `[已连/连接中/未连]` | [projects.rs](file:///home/aa/repos/ide_ls/aacode/packages/apps/desktop/src/projects.rs#L167)、[app.rs](file:///home/aa/repos/ide_ls/aacode/packages/apps/web/src/app.rs#L661)、[remote.rs](file:///home/aa/repos/ide_ls/aacode/packages/apps/cli/src/remote.rs#L826) |

**唯一没实现的语义**：`Connecting` 从来没有被真正产生过——过渡映射只有 Connected / Disconnected。
它要等 P3 的 `AgentConnectionStore`（§2.2）出现才有来源。这是 P3 的验收点之一。

## 一、P2–P3 要拆掉的东西

| 位置 | 现状 | 问题 |
|---|---|---|
| `apps/server/src/thread_store.rs` | `ThreadSlot::{Live, Pending}` + `live: HashMap<thread_id, AcpThread>` + `agent_session_ids` + `config_options` 各自成表 | 「线程元数据 / 会话 / 进程连接」三件事混在一个 store；状态不可见 |
| `acp_runtime/src/session_loop.rs` | `run_session_auto` 一个函数里同时做：spawn 进程、initialize、new/load session、prompt 循环、通知分发；`own_session_id` 是单值 | 一个进程只能服务一个 session；多 session 后单值判定必然错投 |
| 客户端 | 只有开关两态 | `Connecting` 无处显示 |

## 二、目标结构

### 1. 协议（已落地，不再改）

`AgentConnectionStatus` + `ThreadSummary.agent_connection` 的语义保持 P1 的实现：壳流沿用
`ThreadUpdated`（幂等 upsert），状态变化时发一次，不新增事件种类。`Connecting` 由
`AgentConnectionStore` 在 spawn / initialize 期间回调产生。

### 2. `acp_runtime::connection`（P2 新增）

#### 2.1 连接身份

```rust
/// 连接身份：同一身份的请求复用同一个 agent 进程。
pub struct ConnectionIdentity {
    /// agent 描述符 id（状态回调与日志用）。
    pub agent: String,
    /// `session/new` 的工作目录；不同 cwd 视为不同连接。
    pub cwd: PathBuf,
    /// 启动指纹：`AcpAgentSpec` 的确定性渲染（command / args / env / extend_env / process_group）。
    pub spec: String,
}
```

- **必须含 env 与 command/args**：env 里常放 API key / 认证变量（`spawn.rs` 的
  `AcpAgentSpec.env`）。只按 `(agent, cwd)` 复用，会让用户改完 env 后继续用旧凭据。
- 指纹变化 = 新身份 = 新连接。**旧连接不因指纹变化被杀**：它继续服务已经打开的会话，
  等最后一个会话 `close_session` 后由 store 回收（§2.2）。
- `AcpAgentSpec` 已 derive `PartialEq/Eq`，但没 `Hash`；用「渲染成字符串」做 key 最省事，
  不要在 spec 上手工实现 Hash（易漏字段）。

#### 2.2 条目、状态与回收

```rust
/// 连接条目：对齐 Zed 的 `AgentConnectionEntry`。
pub enum AgentConnectionEntry {
    /// spawn + initialize 进行中；并发请求在同一个异步锁上排队，不重复 spawn。
    Connecting,
    /// 已 initialize；v2 可开多会话，v1 独占（见 2.7）。
    Connected(Arc<ConnectedAgent>),
    /// 上次连接失败（spawn 失败 / 握手失败 / 进程崩溃）。
    Error { reason: String },
}

impl AgentConnectionEntry {
    /// Error 映射到 Disconnected（与 Zed 一致：状态栏只有三态）。
    pub fn status(&self) -> AgentConnectionStatus;
}
```

- **Error 不是终态**：下一次 `connection_for` 直接覆盖重建（`Error` → `Connecting`），
  不存在「身份键被永久占用」。
- **回收**：连接下已无会话、且条目处于 `Error`（进程已死），store 在下一次清理时机
  把条目从 map 移除、drop guard（子进程按进程组 kill）。`Connected` 但无会话的连接保留
  （本重构不做 idle 超时回收，见 §四）。
- 并发：身份槽内是 `tokio::sync::Mutex<AgentConnectionEntry>`，发起者在持锁期间完成
  spawn + initialize；排队的请求拿到锁时读到 `Connected`（直接复用）或 `Error`（自己重试）。

#### 2.3 ConnectedAgent

```rust
pub struct ConnectedAgent {
    identity: ConnectionIdentity,
    /// 能力：直接复用协议原生类型（AGENTS.md 约定），v1/v2 都能表达。
    /// 布尔能力位通过 `AcpInitializeResponse::capabilities()` / `session()` 读。
    initialize_response: AcpInitializeResponse,
    /// 连接句柄（见 2.4：`set_title` 等方法需要它）。
    connection: ConnectionHandle,
    /// 连接内会话表：agent session id → 路由（线程、序号回调、per-session 通道）。
    sessions: Mutex<HashMap<String, SessionRoute>>,
    /// 已知子会话 → 父会话（由 `SubagentUpdate` 学到）。
    children: Mutex<HashMap<String, String>>,
    /// 当前开启中的会话（同一连接串行开启，见 2.5 第 3 条）。
    opening: Mutex<Option<PendingOpen>>,
}
```

**不需要「OpenSession 命令循环」**。SDK 5.5.1 的 `ActiveSession` 是 Clone 的命令句柄，
`session/new|resume|fork` 就是普通请求：任意任务都能
`connection.build_session(cwd).start_session().block_task().await`（`block_task` 只禁止在
incoming handler 内 await）。因此连接闭包只做三件事：

```
connect_with(transport, |connection| {
    initialize（v2 失败且 is_v1_only → 标记 v1，按 v1 重新 initialize）
    → 组装 ConnectedAgent（含 connection clone）交给 store，store 把条目置 Connected
    → select!(shutdown_rx, connection.terminated()) 把连接挂住
})
```

闭包返回即关连接，所以挂住是必须的；`shutdown` 由 `AgentConnectionStore::shutdown()`
和最后一条会话关闭后的回收触发。

```rust
impl ConnectedAgent {
    pub fn status(&self) -> AgentConnectionStatus;
    pub fn initialize_response(&self) -> &AcpInitializeResponse;
    pub async fn open_session(&self, request: OpenSessionRequest) -> Result<SessionHandle, String>;
    pub async fn close_session(&self, session_id: &str);
    /// 该连接上属于某线程的会话 id（`summary.agent_session_id` 与 fork 父 id 的来源）。
    pub fn agent_session_ids(&self) -> Vec<String>;
}
```

#### 2.4 SessionHandle（每条线程一份）

```rust
pub struct SessionHandle {
    /// agent 侧 session id（`ThreadSummary.agent_session_id` 的唯一来源）。
    pub session_id: String,
    /// 每会话独立的输入 / 取消 / 配置通道（不再是连接级）。
    pub input_tx: UnboundedSender<Input>,
    pub cancel_tx: UnboundedSender<()>,
    pub config_tx: UnboundedSender<ConfigOptionChoice>,
    /// 能力：复用 `AcpInitializeResponse`（review 第 3 点）。
    pub initialize_response: AcpInitializeResponse,
    /// 连接句柄：`set_title` 等需要 `ConnectionTo<Agent>` 的方法用它。
    connection: ConnectionHandle,
}

/// v1 / v2 连接句柄：两者都是 SDK 原生 `ConnectionTo`，只做版本枚举。
pub enum ConnectionHandle {
    V1(agent_client_protocol::v1::ConnectionTo<agent_client_protocol::Agent>),
    V2(agent_client_protocol::v2::ConnectionTo<agent_client_protocol::Agent>),
}

impl SessionHandle {
    /// 改会话标题（`set_title.rs` 需要 `ConnectionTo<Agent>`）。v1 无此方法 → 返回不支持。
    pub async fn set_title(&self, title: impl Into<String>) -> Result<String, String>;
    pub fn cancel(&self);
    pub async fn close(&self);
}
```

`set_title` 是 0009 决策（三层乐观更新，agent 为权威）的接入点：标题链路从
`SessionHandle` 拿连接，不再需要别处传 `ConnectionTo`。P4 接 UI 时直接调用。

#### 2.5 通知 / 请求路由（最大风险）

连接级 handler 只有一个，每条通知按下列顺序判定归属，**不允许跳步**：

1. **注册表命中**：`notification.session_id` 在 `sessions` 里 → 投给该会话所属线程。
2. **子会话归属**：`SubagentUpdate` 在**父会话流**里到达（schema 事实：外层
   `session_id` 是父，`update.session_id` 是子）。收到时登记 `child → parent`；
   之后 `session_id` 命中 `child` 的通知按父线程的 subagent 更新投递。
   未知子会话不猜父。
3. **开启中**：`open_session` 期间（同一连接**串行**开启，`opening` 记录 pending 线程）
   无法归属的通知归给 pending 线程：resume / fork 用已知 id；`new` 用响应 id 登记，
   响应之前到达的重放更新按 pending 归属。
4. **兜底**：仍不匹配 → 记日志丢弃，**绝不**投给任意线程。
   （旧实现 `own_session_id == None ⇒ 当成自己的会话`，多会话下必然错投。）

per-session 拆分明细：

| 流量 | 路由依据 | 说明 |
|---|---|---|
| `session/update` | 1→2→3→4 | 见上 |
| `session/request_permission` | `session_id`（schema 有该字段） | 命中注册表 / pending |
| `config_option_update` | `session_id` | 归属缺失时丢弃，不缓存到别的线程 |
| cancel | per-session 通道 | `SessionHandle::cancel` 只影响自己 |
| idle / follow-up 队列 | per-session 队列 | 与现在 `idle_seen` 语义一致，只是每会话一份 |
| elicitation | **无 session id**（v1/v2 schema 都没有） | 投给该连接「最近活跃会话」（发 prompt / 收 state update 时更新）；连接上只有一个会话时与现状一致 |

elicitation 这条是协议事实的限制，不做假装精确的路由；在
`docs/compare/acp-connection-state.md` 里记一笔。

#### 2.6 server：thread_store 只留「元数据 + 会话句柄」

**必须保留的（review 第 5 点，删了会断）**：

| 保留项 | 归属 | 谁在用 |
|---|---|---|
| `agent_session_id` | **并入 `ThreadSummary`**（meta 持久化，`StoredThread.agent_session_id` 已有）；不再有独立 map | `ws.rs` fork 父 id（`summary.agent_session_id`）、`persist()`、`on_session` 回调、import |
| `config_options: thread_id → Vec<ConfigOption>` | 留在 `ThreadStore`（客户端投影缓存，与连接无关） | `replay_config_options`（新客户端重放模型档位）、config 回调写入 |
| `imported: agent/session_id → thread_id` | 留在 `ThreadStore`（落盘 `imported_key`） | `import()` 去重 |
| `models` / `next_id` / 落盘 | 不动 | — |

**删除**：`ThreadSlot` / `PendingThread` / `live` / `agent_session_ids` 独立 map。
新增：`sessions: HashMap<thread_id, SessionHandle>`、`connections: Arc<AgentConnectionStore>`。

行为映射：

- `handle(id)`：meta 存在 → `connection_for(identity)`（回调发 Connecting → Connected）→
  `open_session(new | resume | fork)`；已有 session 直接返回。
- 状态回调：store 通知「身份 X 现在是什么状态」→ store 维护的反向索引找到引用该连接的线程
  → 更新 `meta.agent_connection` → `publish_shell_update`。
- `remove(id)`：`close_session` + 删 meta（进程留池）。
- 进程退出：连接条目 → `Error` → 该连接全部会话结束 → 各线程 `ThreadEnded` 且状态回
  Disconnected；线程与 `agent_session_id` 保留，下次打开重连。
- `unload` 概念消失。
- 客户端（P4）：圆点 / 文案已在 P1 就位，P4 只补 `Connecting` 的呈现一致性（呼吸点、面板头部文案）。

### 2.7 v1 回退

v1 不支持一个连接多 session：`ConnectedAgent` 记 `protocol`，v1 连接 `open_session` 只成功一次，
之后再要连接就新建进程（同身份允许并存多个 v1 连接，按有空闲会话位挑选）。
v2 initialize 报 v1-only 时降级到 v1（沿用 `is_v1_only`）。

## 三、实施阶段（每阶段独立可提交）

| 阶段 | 内容 | 验证 |
|---|---|---|
| **P1 已完成** | 协议三态 + 展示 + 缓存 schema 2（`5431b98`） | 已全绿 |
| P2 runtime 拆分 | `acp_runtime::connection`：身份、条目、store、`ConnectedAgent`、`SessionHandle`、路由表、per-session 通道；`run_session_auto` 改为「取连接 → 开会话 → 跑会话 task」的薄封装；CLI `acp.rs` 迁移 | 单测：身份指纹（改 env → 新连接）、`Error` → 可重连、v1 独占、**通知路由四分支**、per-session cancel 不串、子会话归属；CLI 本地 agent 跑通 |
| P3 server 接线 | `AgentConnectionStore` 接进 `thread_store`；删 `ThreadSlot`/`live`/`agent_session_ids`；`agent_session_id` 并入 meta；状态回调发 `ThreadUpdated` | 单测：同 agent+cwd 两线程只 spawn 一次；改 env 后新线程用新连接且旧会话不受影响；进程退出 → Disconnected → 可重连；fork 仍能取父 agent id；`replay_config_options` 仍工作；导入去重不破 |
| P4 收尾 | 客户端三态一致性、`docs/compare/acp-connection-state.md` 与 `docs/plan/refactor-layering.md` 同步、`set_title` 接 UI | 全绿 + `cargo check -p aacode-web --target wasm32-unknown-unknown` |

## 四、风险与边界

1. **通知路由**是最大风险（review 建议的专门测试写进 P2 验收）：注册表 / 子会话 / 开启中 /
   未知 四条分支各一条单测；再补一条「A 线程的通知不会进 B 线程」。
2. **v1 独占**：store 必须显式区分协议版本，否则两个线程会抢同一条 v1 连接。
3. **elicitation 无 session id**（协议限制）：只能按「最近活跃会话」投递，同连接多会话时可能不准。
4. **改 env 不杀在跑会话**：指纹变化只影响新会话；旧连接在最后一个会话关闭后回收。
5. **进程生命周期**：不做 idle 回收（连接活到 server 退出 / 进程崩溃 / 无会话且 Error）；
   idle 回收（t3code 的 2/30 分钟）是后续独立改动。
6. **共享进程的隔离**：同 agent + cwd + spec 的线程共用一个进程后，取消 / 权限 / config
   全按 session 路由；cwd 不同视为不同连接。
7. 开发期无兼容负担：字段、结构、消息直接改，旧缓存靠版本号丢弃，不写迁移分支
   （禁止 `#[serde(alias)]` / 兼容分支）。
8. 提交按 P2–P4 分开，每阶段 `cargo test --workspace` 全绿，web 另跑 wasm check。
