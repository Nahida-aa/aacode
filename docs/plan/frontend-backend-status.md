# 前后端分离并行开发：当前状态（2026-11-30）

> 事实来源：源码核对 + `cargo check` 实测。
>
> 结论：**架构已收敛、主体已实现、双端正并行联调 worktree 功能**。
> 核心链路（desktop / server / protocol / remote_client / worktree / acp_client / CLI）
> 全部编译通过；两个旁路问题见文末。

## 1. 架构形态（已经不是最初的"纯本地 ACP 客户端"了）

现在的实现按 [../architecture-boundaries.md](../architecture-boundaries.md) 和
[0004](../decisions/0004-ws-serde-over-fnrpc.md) 收敛为 **server 持有状态、多客户端连接**：

```text
desktop (iced GUI)  ─┐
aacode-cli remote   ─┼─ WebSocket + serde enum (aacode_contracts) ─→ aacode-server
远端 CLI/手机(未来) ─┘                                              │
                                                                    │ ACP
                                                                    ▼
                                                          外部 agent 进程
                                                     (opencode acp / glm-acp-agent ...)
```

- **职责边界**：server spawn/discover agent、持有会话/项目注册表、按订阅推送 `ServerFrame`；
  desktop / CLI remote 只发 `ClientMethod`、消费 `ServerFrame`（应答 + 订阅流项），不碰 ACP
  （`docs/architecture-boundaries.md:12-16`）。
- **传输**：axum Router 承载 `GET /healthz`、`GET /environment`、`GET /ws`
  （`packages/apps/server/src/main.rs:120-127`）；不再有裸 `TcpStream`。
- **协议**：`aacode_contracts`（`packages/contracts/src/lib.rs`）是唯一 wire 契约，
  server / CLI / desktop 共用；载荷复用 `acp_client` 领域类型（有意的技术债，
  `docs/plan/remote-minimal-design.md:189`）。ADR 0004 决定不迁 fnrpc。
- **desktop 只走 server 一条路径**：没有本地直连 agent 的并存路径；
  唯一 `Command::new` 在 `local_server.rs:67`，拉起的是 `aacode-server` 子进程。
  CLI 仍保留 `acp` 子命令本地直连（测试/本地模式）与 `remote` 子命令并存。

## 2. 后端：主体完整，当前在做 worktree

### 已实现（代码完整可跑）

| 模块 | 能力 | 关键位置 |
|---|---|---|
| 传输 / 认证 | axum 三端点；认证强度按监听地址分档（`remote-reachable` 需一次性配对码），每客户端一份可列出/撤销的凭据（只存摘要）、`client_id` / `origin` 广播归属 | `server/src/main.rs`、`server/src/auth/` |
| agent 管理 | 多 agent 配置（文件/命令行/PATH 自动探测）、运行时 `AgentAdd` 持久化、能力探测、跨 agent 会话发现与导入、**惰性登记** | `server/src/agents.rs:20-126,160-245` |
| 会话生命周期 | 每 session 独立 agent 进程 + 五通道；fork、导入、取消、steering、权限/elicitation 闭环、subagent 路由、config options 缓存与重放、`ThreadEnded` | `server/src/session_registry.rs:15-344` |
| 项目注册表 | `sequence` 增量 + 断线续传快照、Add/Update/Remove/Browse、按 cwd 自动建项目、原子落盘 | `server/src/project_registry.rs:20-205` |
| 身份 / 设备 | 稳定 server_id、`/environment` descriptor、环境名与设备类型探测、同机引导文件（权限均 0600） | `server/src/environment.rs:21-378` |
| 连接可靠性 | desktop 自动连同机 server（引导文件零输入）或目录里的远端凭据；退避/重连全仓只有一份 | `packages/client_runtime/connection/src/manager.rs`、`desktop/src/server_client.rs` |

`server` / `protocol` / `remote_client` 中 TODO/FIXME/todo!/not implemented **零命中**，不是半成品骨架。

### 进行中（未提交）

**git worktree 端到端**：新增 `packages/worktree/`（未跟踪），协议加 `RepositorySummary` /
`Project.repository` / `WorktreeCreate` / `WorktreeCreated`，server 下发项目前实时探测仓库摘要、
处理 WorktreeCreate；desktop 加 Zed 式 "Create New Worktree…" 子菜单 + 命名浮层 +
`WorktreeCreated` 处理（切项目 + 自动开会话）。这是一次内聚的功能切片，不是散落改动。

## 3. 前端：iced 0.14 已深度组件化，UI 骨架完成，细节在打磨

- iced 0.14（`Cargo.toml:35`），因多窗口（主窗口 + 独立设置窗口）自实现 `iced::Program`
  而非用 builder（`desktop/src/main.rs:31-87`）。
- `app.rs:1-5` 明确约定：`App` 只组装状态，`update` 只做 match 转发，每个模块处理自己的消息；
  19 个源文件约 7100 行按状态所有权拆分（chrome/connection/overlays/projects/sessions/
  right_sidebar/sidebar/settings/pane/theme/toast）。
- 已实现：自绘标题栏与边框缩放、左右侧栏拖拽、按项目分组的会话列表与状态计时、
  Add Project / 连接 server / New Thread In… 浮层、Agent 面板（消息气泡、@// 补全、
  编辑器折行）、右栏文件树、设置窗口、16 种 `HostMessage` 分发、权限/elicitation 决策回传。
  约 30 个单测（含 `iced_test` 布局断言）。
- 打磨中 / 未做：模型选择 UI 还是硬编码 3 项（`ThreadConfigOptions` 已下发但没读）、
  聊天记录仍是 `Vec<String>` 纯文本（无工具卡片/流式渲染）、`ProjectMore` 菜单、
  全局 Search、Changes Panel / Pane 内容、`@` 菜单非文件类上下文无数据源。
- 协议未接线的命令：`AgentAdd` / `Capabilities` / `ThreadFork` / `ThreadImport` /
  `ConfigOptionSelect` / `Cancel` / `ThreadClose` / `ProjectUpdate` / `ProjectRemove` /
  `ProjectBrowse`；未处理的事件：`CapabilitiesResult` / `ThreadsImported` / `ProjectEntries`。
  即**后端能力已具备、前端尚未消费**——这是并行开发的正常水位差。

## 4. 会话导入/恢复（我们之前讨论的需求）已经落地

`docs/requirements/thread-import.md` 记录并已实现：

- `session/list` 分页发现、不按 cwd 过滤、按 `session_id` 跨 agent 去重（对齐 Zed）；
- `ThreadImport { selections }` 支持一条/多条/跨 agent/`opencode:*`/`*`；
- **惰性登记**：导入只记元数据、不 spawn agent（实测 995 个会话零进程），首次交互才
  `session/load`（v1）/ `session/resume`（v2）连回 agent——正是 [0002](../decisions/0002-agent-is-session-source-of-truth.md)
  的"本地只存指针、运行时加载"；
- cwd 原样用 `SessionInfo.cwd`（OpenCode 会校验目录匹配）；归档语义 + `/use <id>` 切换；
- 实测发现：opencode 的 `session/load` 不回放历史上下文（直接用 CLI 复现，
  是 agent 侧行为），我们如实使用标准方法、不伪造上下文（`requirements/thread-import.md:85-97`）。

## 5. 编译实测（2026-11-30）

```sh
cargo check -p aacode-desktop -p aacode-server -p aacode_contracts \
  -p aacode_transport -p aacode_worktree -p acp_types -p acp_runtime -p aacode-cli
# Finished —— 核心链路与 CLI 全部通过
```

两个旁路问题：

1. **已修**：worktree 改动新增 `HostMessage::WorktreeCreated` 后，`cli/src/remote.rs:86`
   的 match 未覆盖导致 `aacode-cli` 编译失败；已补分支（打印 + 刷新项目列表），
   `cargo check -p aacode-cli` 通过。**并行开发提示：协议加变体时记得同步所有消费者。**
2. **未修、也不在本仓库最终形态内**：`aa-agent-cli`（自研 agent CLI）有 11 个错误——
   `CompletionEvent` 找不到、`Tool::run` trait 签名不匹配、`CompactionError::Cancelled` /
   `AgentError::Cancelled` 不存在。这是自研 agent 与 `aa-ai` 库版本漂移；
   按 [0001](../decisions/0001-pure-acp-client.md)，自研 agent 在独立项目、是测试载体不是前置条件，
   不阻塞前后端主线。`cargo check --workspace` 会因此失败，日常验证请用上面的 `-p` 列表。

## 6. 一句话总结

后端主体稳定、前端骨架完成，双端正并行做 worktree（未提交）；协议/连接/会话/项目/导入
都已打通且有实测，前端还有一批"后端已有能力、UI 未消费"的水位差。核心链路编译通过；
`aa-agent-cli` 的库漂移是独立遗留问题，不纳入本仓库主线。
