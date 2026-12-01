# 0009. 会话标题同步：三层乐观更新，agent 为权威

> 状态：accepted
> 日期：2026-12-01
> 关联：[`0002-agent-is-session-source-of-truth.md`](0002-agent-is-session-source-of-truth.md)、
> [`0008-draft-thread-client-side-with-zed-timing.md`](0008-draft-thread-client-side-with-zed-timing.md)

## 背景与问题

标题是会话元数据，不是会话历史：三方（aacode / Zed / T3 Code）都保留本地副本，
用于冷启动列表、草稿态、以及"用户命名不被 agent 自动生成覆盖"。因此 0002
「agent 是会话状态唯一真相源」在标题上有一个例外——**消息正文以 agent 为准，
标题允许本地有一份副本**，但副本的权威性仍由 agent 决定（agent 有能力时，
agent 存下的规范化 title 是最终值）。

当前 aacode 的同步链路没有接通：

- server 的 `StoredThread.title: Option<String>` 已有字段（`packages/apps/server/src/thread_store.rs:64`），
  列表投影也带着它（`:184,223,334,360,378-402`）；
- `set_session_title()` 已实现，但位于 `packages/acp_runtime/src/set_title.rs:1-26`，
  目前**零调用**——没有任何人把改名消息接到它；
- contracts 没有改名消息；桌面改名只是 TODO 骨架
  （`packages/apps/desktop/src/chrome.rs:172-177`：`TitleCommit` 只关掉编辑态，不改会话数据）。

问题：用户改名时要不要写 agent、写失败怎么办、agent 不支持时如何表现。
本决策拍板这条链路的完整语义，后续按此实施。

## 验证（已核实的事实）

- ACP v2 `session/set_title` 是 **UNSTABLE** feature（`unstable_session_set_title`，
  已在 `packages/acp_types/Cargo.toml:15`、`packages/acp_runtime/Cargo.toml:12` 开启）。
  请求 `SetSessionTitleRequest{session_id, title, meta}`、响应 `SetSessionTitleResponse{title, meta}`：
  agent 可规范化标题（trim / 截断），**客户端应显示响应里的 title，而不是发出去的那个**
  （schema `agent-client-protocol-schema-1.21.2/src/v2/agent.rs:3615-3699`，
  权威定义在 `~/.cargo/registry/src/` 下）。
- 能力位 `SessionCapabilities.title: Option<SessionTitleCapabilities>`
  （`v2/agent.rs:6468`），`Some({})` 表示支持、`None`/null 表示不支持；
  aacode 的 `AcpSessionCapabilitiesView` 已有 `load/list/resume/close/delete/fork`
  helper（`packages/acp_types/src/agent_info.rs:226-282`），新增 `set_title()` 与它们同风格。
- Zed：`ThreadMetadata` 同时有 `title` 与 `title_override`
  （`learn_ls/zed/crates/agent_ui/src/thread_metadata_store.rs:350-358`）——
  用户改名写 `title_override` 优先，agent 支持时发 set_title，不支持则仅本地。
- T3 Code：标题完全本地生成，由 `ThreadTitleRegenerationService`
  （`learn_ls/t3code/apps/server/src/orchestration-v2/ThreadTitleRegenerationService.ts:34-51`）
  按消息生成/重生成，不依赖 ACP 的 set_title。
- aacode 当前 `set_session_title()` 接收 connection 直接发请求并返回规范化 title
  （`packages/acp_runtime/src/set_title.rs:11-26`），可作为实施基础。

## 决策

**三条链路叠加：客户端乐观更新 + 服务端乐观写入 + agent 权威回填。
agent 有能力时以 `session/set_title` 成功响应里的规范化 title 为最终值；
调用失败则回滚服务端的乐观写入；agent 无能力时不做乐观写入、只本地显示。**

### 1. 三层乐观更新流程（agent 有能力时）

1. 客户端改名**立即更新本地显示**（乐观），不等往返；
2. server 收到改名消息，**乐观写入 `meta.title`**，并广播给各客户端；
3. server 调 `set_session_title()`；
4. 成功后用**响应里的规范化 title** 回写 server（覆盖乐观值），并广播给客户端；
5. 失败则按第 4 节回滚。

### 2. 能力检测

统一通过 `AcpInitializeResponse.capabilities().session().set_title()` 检查
`session.title` capability（协议原生 `SessionCapabilities.title: Option<SessionTitleCapabilities>`，
`Some({})` 即支持）。方法名定为 **`set_title`**，与现有 `load/list/delete/fork`
协议方法名风格一致；**不用 `can_set_title`**。
（`acp_types/src/agent_info.rs:306-314` 的 `capabilities().session()` 层级链已就位。）

### 3. agent 无 `session/set_title` 能力时

- server **不做乐观写入**（即不改 `meta.title`）；
- 直接告知客户端"该 ACP 不支持标题同步"；
- 本地标题（如 server meta 已有值）照常显示，但**不写 agent**；
- **明确不做"同步时机"功能**（周期性对账推送）——因为 agent 是权威，
  同步在改名时一次性完成，不存在需要定时对账的场景。

### 4. 失败回滚（严格 agent 权威）

`set_session_title` 调用失败（网络错误 / agent 报错 / 超时）时：

1. **撤销**服务端 `meta.title` 的乐观写入（恢复到改名前的标题）；
2. 广播回滚后的状态给客户端；
3. 告知客户端"同步失败，标题未改"。

不允许"agent 写失败但保留本地新标题"——那样本地副本会与 agent 真相源永久分叉。

### 5. 不变量总结

- agent 有能力时：**规范化 title（成功响应） > 乐观 title > 改名前的旧 title（回滚态）**；
- agent 无能力时：本地副本自洽，agent 侧不变；
- 标题始终是元数据副本，不进入消息历史投影（不违反 0002 的消息正文权威）。

## 三方对照

| 维度 | aacode（本决策） | Zed | T3 Code |
|---|---|---|---|
| 本地副本 | `StoredThread.title`（已有，链路未接通） | `title` + `title_override` 双字段，用户改名优先 | 仅本地标题 |
| 用户改名是否写 agent | 有能力时写 `session/set_title` | 支持时写 | 不写，完全本地生成 |
| 权威来源 | agent 响应里的规范化 title | agent 更新受 `title_override` 保护 | 本地 regeneration 服务 |
| 无能力处理 | 不写 server、不写 agent，提示不支持 | 仅本地 `title_override` | 天然不适用 |
| 同步时机 | 改名时一次性完成，不做周期对账 | 事件驱动（SessionInfoUpdate / 用户改名） | 消息驱动生成 |

三方的共同点：标题是会话元数据，本地副本用于冷启动列表 / 草稿态 / 防止用户命名被覆盖；
分歧只在"是否回写 agent"以及"用户命名的保护方式"（Zed 用 `title_override`，
aacode 用乐观写入 + agent 规范化回填，T3 完全本地）。

## 影响清单（后续实施，本次不改代码）

- `packages/acp_types/src/agent_info.rs`：`AcpSessionCapabilitiesView` 加 `set_title()` helper，
  读 v2 `SessionCapabilities.title.is_some()`；v1 返回 false（v1 无此能力）。
- `packages/contracts/src/lib.rs`：新增改名消息（如 `ClientMessage::ThreadSetTitle` /
  `HostMessage::ThreadTitleChanged`），携带 thread id + title + 状态（成功 / 回滚 / 不支持）。
- `packages/apps/server/src/ws.rs`、`thread_store.rs`：处理改名消息——能力检测、
  乐观写入 `meta.title`、调 `set_session_title()`、成功回填规范化 title / 失败回滚、
  广播状态；`thread_store.rs:64` 的 `title` 字段成为真正的同步目标。
- `packages/acp_runtime/src/set_title.rs`：已有 `set_session_title()`，保持不变（或接次数统计）；
  由 server 调用。
- 桌面客户端（`packages/apps/desktop/src/chrome.rs:172-177`）：把 `TitleCommit` TODO
  接成改名消息；乐观显示改名结果，收到回滚 / 不支持时恢复显示并提示。
- web 客户端：对称实现桌面端的改名交互与状态处理。

## 后果

- 正面：改名交互即时（客户端乐观），agent 侧与本地最终一致（规范化 title 回填）；
  不支持的 agent 有明确降级路径（仅本地显示），不做无意义的后台对账。
- 代价：server 侧需要"乐观写入 + 成功回填 / 失败回滚"三态处理，比纯本地改名复杂；
  失败路径必须可靠广播回滚，否则客户端会短暂显示错误标题。
- 触发重新评估的条件：若未来 agent 侧标题会被外部频繁改写且客户端需要跟进，
  才考虑引入订阅 / 对账机制——届时另写 ADR 讨论，而不是在本决策上直接加定时器。

## 实施记录（2026-12-02）

链路已接通，**回执形状与上面「影响清单」的设想有一处不同**：回滚 / 不支持不再塞进
成功载荷的三态字段，而是走类型化的错误通道（P1）：

- 成功只表示 agent 接受了改名：`ResponseValue::ThreadTitleChanged { thread_id, title }`
  （`title` 是 agent 规范化后的值）；
- 回滚 → `ResponseError::TitleRolledBack { title }`（带回滚后的标题）；
- 无能力 / 未连上会话 → `ResponseError::Unsupported { detail }`；
- 未知会话 → `ResponseError::NotFound { resource: Thread, id }`。

原 `ThreadTitleStatus { Applied, RolledBack, Unsupported }` 已删除。客户端按 `kind` 分支：
桌面端把回滚 / 不支持当提示（不动线程状态），其它错误才把失败落到当前线程。
