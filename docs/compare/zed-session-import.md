# Zed 的会话导入实现（对照）

调研对象：`/home/aa/repos/ide_ls/learn_ls/zed`（官方克隆，2026-11-29）。

## 结论

Zed 确实有「从 agent 查询会话列表并导入」：`crates/agent_ui/src/thread_import.rs`
的 `ThreadImportModal`。导入的只是元数据 `ThreadMetadata`，**不导入消息正文**；
历史由 agent 在恢复时用 ACP `load_session`（回放历史）/ `resume_session`（不回放）推送。

## 关键实现点

| 点 | Zed 做法 | 我们 |
|---|---|---|
| 入口 | Archive 视图下载图标 → modal；侧边栏 banner | CLI `/import`；未来 GUI 调 server |
| agent 选择 | modal 里每个 agent 一个 checkbox，默认全选；用户选 **agent** 不是逐条选会话 | 用户选 agent 后逐条选会话（按你的要求） |
| 能力门槛 | 不支持 `session/list` 的 agent 显示不可用 | 查询失败明确报错，不伪造 |
| 拉取 | `list_sessions` 分页 `cursor`，**不按 cwd 过滤**，拉全部 | 已对齐（分页 + 不过滤） |
| 元信息 | `session_id, work_dirs(cwd 在前) + additional_directories, title, updated_at, created_at, meta` | `id, cwd, additional_directories, title, updated_at` |
| 去重 | 按 `session_id` 全局去重（第一个 agent 胜出） | 已对齐 |
| 本地存储 | `ThreadMetadataStore::save_all`，`archived: true` | server 注册表 + `agent/session_id → 内部 id` 映射 |
| 恢复 | 用**导入时保存的** folder paths 作为 agent session cwd（不是当前 workspace 默认目录） | 用 `SessionInfo.cwd` 原样传给 `session/load` |
| cwd 语义 | cwd = 会话工作目录 = Zed workspace folder path = ACP session cwd；通过请求参数传，不设进程 `current_dir` | 同（server 进程 cwd 与 session cwd 分离） |

关键代码位置：

- `crates/agent_ui/src/thread_import.rs:794-820`：分页 `collect_all_sessions`
- `crates/agent_ui/src/thread_import.rs:855-889`：`ThreadMetadata { session_id, worktree_paths, archived: true }`
- `crates/acp_thread/src/connection.rs:471-503`：`AgentSessionListRequest/Response/AgentSessionInfo`
- `crates/agent_servers/src/acp.rs:78-92`：`work_dirs` 第一项必须是 cwd
- `crates/agent_servers/src/acp/v2.rs:1879-1915`、v1.rs:303-333：wire → `AgentSessionInfo`
- `crates/agent_ui/src/conversation_view.rs:1438-1482`：load（回放历史）/ resume（不回放）分支
- `crates/agent_servers/src/acp/v2.rs:1090-1095`：`replayFrom: Start` 的 `ResumeSessionRequest`

## 我们与 Zed 的差距（有意不做 / 待做）

- Zed 一次导入 agent 的全部会话并标记 archived；我们逐条选择并立即连回 agent。
  这是按需求选择的交互差异，不是能力缺失。
- Zed 的 `ThreadMetadataStore` 是本地 DB，我们刻意不存会话内容，只存连接元信息。
- Zed 有 `created_at` / `meta`；我们的 `DiscoveredSession` 暂不带这两个字段（当前 UI 用不到）。

## 子 agent 会话（补充核实）

Zed **会**把子 agent 会话一起导入：`thread_import.rs:855-889` 只按 session_id 去重、
要求有 work_dirs，标题原样保存、全部 `archived: true`；`thread_import.rs` 全文无
`subagent` / `parent` / `@explore` 检查。ACP v2 `SessionInfo`（schema `v2/agent.rs:3493`）
没有 parent 字段，只有 `_meta`（协议禁止赋予未识别 key 含义）。opencode ACP
`session/list`（`packages/cli/src/acp/service.ts:181-208`）不过滤 parentID，title 原样带
`(@explore subagent)`；Zed 不解析该后缀。

Zed 自己的 `agent::ThreadStore` 有 `parent_session_id` 过滤
（`crates/agent/src/thread_store.rs:118-120`），但导入路径写的是 `ThreadMetadataStore`，
绕开了它。
