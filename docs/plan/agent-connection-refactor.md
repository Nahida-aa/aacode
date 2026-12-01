# Agent 连接层重构：连接 / 会话分离 + AgentConnectionStore

> 目标：把「与 server 的连接」和「与 agent 的连接」彻底分开，按 Zed 的
> `AgentConnectionEntry` / `AgentConnectionStatus` 建模 agent 连接，并把连接状态通过协议暴露给客户端。
> 依据：`docs/compare/acp-connection-state.md`（三方对比）。
>
> 本轮已确认：**连 acp_runtime 一起拆**；**连接状态进协议并在 UI 显示**。

## 一、现状（要拆掉的东西）

| 位置 | 现状 | 问题 |
|---|---|---|
| `apps/server/src/thread_store.rs` | `ThreadSlot::{Live, Pending}` + `live: HashMap<thread_id, AcpThread>` + `agent_session_ids` + `config_options` 各自成表 | 「线程元数据 / 会话 / 进程连接」三件事混在一个 store 里；状态不可见 |
| `acp_runtime/src/session_loop.rs` | `run_session_auto` 一个函数里同时做：spawn 进程、initialize、new/load session、prompt 循环、通知分发 | 一个进程只能服务一个 session，无法按 agent 复用连接 |
| `acp_types::ThreadSummary` | 没有连接状态字段 | 客户端只能靠 `agent_session_id` 猜「连过没有」 |
| 客户端 | 桌面 / Web / CLI 都没有连接状态展示 | 看不出「连接中 / 已连 / 断开」 |

## 二、目标结构

### 1. 协议（`acp_types`，`contracts` 直接复用）

```rust
/// 与 agent 进程的连接状态（协议可见，UI 直接消费）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentConnectionStatus {
    /// 没有连接（未打开 / 已断开 / 上次失败）。
    Disconnected,
    /// 正在 spawn / initialize。
    Connecting,
    /// 已 initialize，可开 session。
    Connected,
}
```

`ThreadSummary` 增加字段：

```rust
/// 该线程的 agent 连接状态；`None` 视为 Disconnected（老数据/无连接）。
pub agent_connection: AgentConnectionStatus,
```

`ThreadShell` 是 `ThreadSummary` 的别名，自然带上。壳流沿用 `ThreadUpdated`（upsert），
状态变化时发一次；不新增事件种类。

缓存：`aacode_client_state::cache::CACHE_SCHEMA_VERSION` 1 → 2（开发期不做迁移，旧缓存直接丢）。

### 2. acp_runtime：连接 / 会话分离

新模块 `packages/acp_runtime/src/connection.rs`：

```rust
use std::sync::Arc;

/// 连接条目：对齐 Zed 的 `AgentConnectionEntry`。
pub enum AgentConnectionEntry {
    /// spawn + initialize 进行中；并发打开同一连接共享同一个 Task。
    Connecting { connect: Shared<Task<Result<ConnectedAgent, String>>> },
    /// 已 initialize 的进程；可开多个 session（v2）。
    Connected(ConnectedAgent),
    /// 上次连接失败（进程崩溃 / 握手失败）；下次打开重新 Connecting。
    Error { reason: String },
}

impl AgentConnectionEntry {
    pub fn status(&self) -> AgentConnectionStatus { /* Disconnected / Connecting / Connected */ }
}

/// 连接池：按连接身份复用进程。
/// 身份 = `(agent 描述符 id, cwd)`；v2 可多 session，v1 独占（见下）。
pub struct AgentConnectionStore { /* entries + by_identity 索引 + on_status 回调 */ }

impl AgentConnectionStore {
    pub fn new(on_status: Arc<dyn Fn(&str /*agent_id*/, AgentConnectionStatus) + Send + Sync>) -> Self;
    /// 取一条可用的连接：已 Connected 直接复用；否则进入 Connecting 并 spawn。
    pub async fn connection_for(&self, target: AgentConnectionTarget)
        -> Result<Arc<ConnectedAgent>, String>;
    pub async fn shutdown(&self);
}

/// 一条已建立的连接：持有子进程、驱动任务与 session 表。
pub struct ConnectedAgent { /* SessionId -> SessionSlot + 命令通道 */ }

impl ConnectedAgent {
    pub fn status(&self) -> AgentConnectionStatus;
    /// 打开一条 session（new / resume / fork），返回该线程的会话句柄。
    pub async fn open_session(&self, request: OpenSessionRequest) -> Result<SessionHandle, String>;
    pub fn close_session(&self, session_id: &str);
}

/// 会话句柄：每条线程一份，替代现在 `run_session_auto` 里的全部通道。
pub struct SessionHandle {
    pub session_id: String,
    pub input_tx: UnboundedSender<Input>,
    pub cancel_tx: UnboundedSender<()>,
    pub config_tx: UnboundedSender<ConfigOptionChoice>,
    pub capabilities: Option<v2::AgentCapabilities>,
}
```

实现要点：

- **连接驱动**：`Client.v2().connect_with(transport, async move |connection| { initialize; 通知 store 已 Connected;
  进入命令循环（OpenSession / Prompt / Cancel / SetConfig / CloseSession / Shutdown） })`。
  通知与请求 handler 改成**按 `session_id` 路由**：`Arc<Mutex<HashMap<SessionId, SessionSlot>>>`，
  `SessionSlot` 持有该线程的 `AcpThread`、序号分配回调、permission / elicitation 通道；
  未注册的 session id 仍按 subagent 路由（沿用现有逻辑）。
- **v1 回退**：ACP v1 不支持一个连接多 session，`run_session_v1` 保留为「独占连接」实现；
  `AgentConnectionStore` 对 v1-only agent 每次 `connection_for` 都新建进程，且该连接 `open_session` 只允许一次。
  v2 初始化失败且报 v1-only 时，`ConnectedAgent` 标记 `protocol: v1`。
- **进程退出**：驱动任务结束 → store 把条目置 `Error`（进程主动退出/崩溃）→ 该连接下所有 session
  发 `ThreadEnded`，对应线程回到 `Disconnected`；下次 `connection_for` 重新 Connecting。
- **关闭线程**：`SessionHandle::close` → 发 `CloseSession`（v2 有 `session/close` 就调用，没有就取消并注销路由），
  进程保留在池里。

### 3. server：thread_store 只留「元数据 + 会话」

`apps/server/src/thread_store.rs`：

- 删除 `ThreadSlot` / `PendingThread` / `live` / `agent_session_ids` / `config_options` 四个连接相关结构。
- 保留 `meta: HashMap<thread_id, ThreadSummary>`、`imported`、`models`、`next_id`、落盘逻辑。
- 新增 `sessions: HashMap<thread_id, SessionHandle>`（线程级）与 `connections: Arc<AgentConnectionStore>`。
- `handle(thread_id)`：`meta` 存在 → `connections.connection_for(agent, cwd)` → `open_session(new | resume)`；
  已有 session 直接返回。
- 连接状态回调：`AgentConnectionStore::new(callback)` 里更新 `meta[thread].agent_connection` 并 `publish_thread_shell`；
  只对「引用该连接的线程」发事件（连接 → 线程集合由 store 维护）。
- `remove()`：`sessions.remove` + `close_session` + 删 meta（进程不动）。
- `unload` 概念消失：连接崩溃走 store 的 Error 回调；线程保留，下次打开重连。

### 4. 客户端

- `aacode_client_state`：`ThreadShell` 新字段自动随 `ThreadUpdated` 更新，不改投影逻辑。
  桌面端 `Threads` 增加「当前线程连接状态」读取入口（渲染用）。
- 桌面端侧边栏：线程行右侧在 `ThreadStatus`（活动）之外增加 agent 连接指示（点/文字）：
  `Disconnected` 灰点、`Connecting` 呼吸点、`Connected` 绿点；面板头部显示状态文案。
- Web：侧边栏同样三态；CLI `/sessions` 增加一列。
- 缓存：版本 +1；启动时先把缓存里的状态画成 `Disconnected`（缓存不代表连接），连上后由流纠正。
  为此 `restore_shell` 把缓存中的 `agent_connection` 归零为 `Disconnected`（缓存只存「曾经连过」的元数据）。

## 三、实施阶段（每阶段独立可提交）

| 阶段 | 内容 | 验证 |
|---|---|---|
| P1 协议与展示 | `AgentConnectionStatus` + `ThreadSummary.agent_connection`；server 先用现有 slot 映射（Pending→Disconnected、Live→Connected）填充；客户端三态显示；缓存 schema → 2 | `cargo test --workspace`；桌面/Web 手测 |
| P2 runtime 拆分 | 新 `acp_runtime::connection`（ConnectedAgent / SessionHandle / 命令循环 / session 路由）；`run_session_auto` 改为基于连接的薄封装；CLI `acp.rs` 迁移 | acp_runtime 单测（状态机、session 路由）；CLI 本地 agent 跑通 |
| P3 server 接线 | `AgentConnectionStore` 接入 thread_store，删除 `ThreadSlot`/`live`/`agent_session_ids`；状态回调发 `ThreadUpdated`；同 agent 两线程共享一个进程 | 单测：两个线程同 agent 只 spawn 一次；进程退出后状态回 Disconnected 且可重连；v1-only agent 独占 |
| P4 收尾 | 客户端细节（点/文案一致性）、`docs/compare/acp-connection-state.md` 与 `docs/plan/refactor-layering.md` 更新、缓存版本说明 | 全绿 + wasm check |

## 四、风险与边界

- **通知路由**是最大风险：v2 的 permission / elicitation / config update 都带 session id，
  必须全部走 per-session 路由；漏一处就会把 A 线程的权限弹窗投到 B 线程。
- **v1**：不支持多 session，只能独占；store 必须显式区分，否则两个线程会抢同一个 v1 连接。
- **进程生命周期**：本重构不做 idle 回收（保持现状：连接活到 server 退出或进程崩溃）；
  idle 回收是后续独立改动（t3code 有 2/30 分钟回收，可作为下一步）。
- **共享进程的隔离**：同 agent + cwd 的多线程共用一个进程后，取消 / 权限 / config 都按 session 路由；
  `cwd` 不同视为不同连接（避免把不同工作目录的会话混在一个进程里）。
- 开发期无兼容负担：字段、结构、消息直接改，旧缓存靠版本号丢弃，不写迁移分支。
- 提交按 P1–P4 分开，每阶段 `cargo test --workspace` 全绿、web 另跑
  `cargo check -p aacode-web --target wasm32-unknown-unknown`。
