# 会话恢复与切换：从 agent 重新发现会话

> 日期：2026-11-29
>
> 需求来源：客户端误删了会话视图、或本地状态丢失，但会话在 agent 侧仍然存在。
> 希望先列出 agent 中的会话，再选择并切回原会话继续对话。

## 1. 需求

作为 ACP 客户端，用户可以在**不依赖本地会话缓存**的情况下：

1. 列出 agent 已知的全部会话（`session/list`）
2. 选中其中一个会话，加载并继续对话（`session/load` / `session/resume`）

典型场景：

- 客户端本地误删了 thread，但 agent 侧会话还在；
- 换了一个客户端实例 / 换台机器，本地没有会话记录；
- 进程重启后本地缓存损坏。

## 2. 为什么是高级需求

不少 ACP 客户端把会话列表当作**本地 UI 状态**：创建 session 后把 `sessionId` 存在本地，
退出后靠本地持久化恢复；它们不会主动向 agent 查询"你都有什么会话"。
（注意：头部实现 Zed / T3 Code 已经做对了，见第 6 节；这里说的是"多数"而非全部。）

这样做的问题：

- 本地状态一旦丢失或被误删，客户端就"看不见" agent 里的会话；
- 不同客户端实例之间无法共享会话；
- 这类客户端通常也**不声明** `sessionCapabilities.list`，导致 agent 根本不暴露会话发现能力。

我们要做的是反过来：**把 agent 当作会话的权威来源**，本地只做投影和缓存，
丢了也能从 agent 重新拉回来——这正是 Zed / T3 Code 采用的模型。

## 3. ACP 协议支持情况

结论：**支持，且是标准能力**。会话发现与会话激活在 ACP 中是两个分离的步骤。

### 3.1 能力探测（都在 `initialize` 响应里）

| 想做的事 | 需要检查的 capability |
|---|---|
| 列出会话 | `agentCapabilities.sessionCapabilities.list` |
| 加载并回放历史 | `loadSession: true` |
| 不回放、仅恢复上下文 | `agentCapabilities.sessionCapabilities.resume` |
| 关闭活动会话（不删历史） | `agentCapabilities.sessionCapabilities.close` |
| 删除会话 | `agentCapabilities.sessionCapabilities.delete` |

这些都是**可选能力**。agent 没声明 `list` 时，客户端不能调用 `session/list`；
此时只能靠本地持久化的 `sessionId` 恢复。

**v1 / v2 视角差异**（实测 Zed 两套栈后确认，见 6.1）：

| 能力 | ACP v1 | ACP v2 |
|---|---|---|
| `load` | 顶层 `loadSession: bool` | baseline：`capabilities.session` 存在即支持，`session/load` = `ResumeSessionRequest + replayFrom: Start` |
| `list` / `resume` / `close` | `sessionCapabilities.{list,resume,close}` 子能力 | baseline `capabilities.session` 存在即可 |
| `delete` | `sessionCapabilities.delete` 子能力 | `capabilities.session.delete` 子能力 |

即 v2 把大部分会话能力打包成 baseline，只有 delete 仍是显式子能力。

### 3.2 `session/list` —— 发现

请求（所有参数可选，空 `params` 返回第一页）：

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "method": "session/list",
  "params": { "cwd": "/home/user/project", "cursor": "..." }
}
```

响应：

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "result": {
    "sessions": [
      {
        "sessionId": "sess_abc123",
        "cwd": "/home/user/project",
        "title": "Implement session list API",
        "updatedAt": "2025-10-29T14:22:15Z"
      }
    ],
    "nextCursor": "..."
  }
}
```

- `cwd` 过滤；游标分页（`cursor` / `nextCursor`，游标视为不透明 token）；
- `SessionInfo` 含 `sessionId` / `cwd` / `title` / `updatedAt` / `_meta`；
- agent 可用 `session_info_update` 通知实时推标题变更，客户端无需轮询；
- 官方定位："Clients use it to show session history and **let users switch between sessions**"。

### 3.3 `session/load` —— 切换并回放

```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "method": "session/load",
  "params": {
    "sessionId": "sess_abc123",
    "cwd": "/home/user/project",
    "mcpServers": []
  }
}
```

agent 通过一连串 `session/update` 通知**回放完整历史**，全部流完后才响应
`session/load`。设计目标之一就是"跨重启持久化 + **不同客户端实例之间共享会话**"。

### 3.4 `session/resume` —— 无回放恢复

同样传 `sessionId`，但 agent **不回放历史**，只恢复上下文、重连 MCP servers。
适合客户端本地已有历史缓存、只想重新接管活动会话的场景。

### 3.5 与删除的关系

- `session/close`（`sessionCapabilities.close`）：取消工作、释放资源，**不删历史**，之后仍可 load；
- `session/delete`（`sessionCapabilities.delete`）：把会话从 `session/list` 中移除。
  规范明确：agent **可做软删除或硬删除**，ACP 只规定对外的 list 行为；
  对已删除会话 `session/load` 的行为是 **implementation-defined**。

因此"客户端误删后还能找回"取决于：

- 只删了本地视图（没调 `session/delete`）→ 一定可以：`session/list` 重新发现 + `session/load`；
- 调了 `session/delete` → 看 agent 实现：软删除可能还能找，硬删除不行。

## 4. 客户端设计要点

1. **双来源**：本地持久化 `sessionId` 作为快路径；`session/list` 作为权威/兜底来源。
2. **能力降级**：agent 不声明 `list` 时，UI  disabled "列出远程会话"，并说明原因；
   不声明 `loadSession` 时，列出也只能看不能切。
3. **误删保护**：本地删除 thread 提供"仅从本地移除"与"同时 `session/delete`"两个选项，
   默认前者；真正的 `session/delete` 需要二次确认。
4. **回放投影**：`session/load` 回放的 `session/update` 必须复用与实时相同的 append-only
   entries 投影，不写专用回放路径。
5. **回放完成判定要鲁棒**：不要死等 `session/load` 的 RPC 响应。借鉴 T3 Code 的
   "回放静默即完成 + 迟到响应兼容"处理（`AcpSessionRuntime.ts:2058-2235`），
   某些 agent 回放完就不回响应。
6. **分页穷举**：`session/list` 必须循环 `nextCursor` 直到取完，不能只显示第一页。
   OpenCode 每页上限 100，几十个会话就要翻页。

## 5. 验收判据

- [ ] 连一个支持 `sessionCapabilities.list` + `loadSession` 的 agent，能列出其会话；
- [ ] 删除本地 thread（不调 `session/delete`）后，`session/list` 仍能发现该会话，
      `session/load` 能回放历史并继续 prompt；
- [ ] 换一个客户端实例（本地无缓存）后，仍能从 agent 发现并切回会话；
- [ ] agent 不支持 `list` 时，UI 明确降级，不报错；
- [ ] 真正调用 `session/delete` 后，该会话不再出现在 `session/list`。

## 6. 竞品实测：客户端（T3 Code / Zed）与 agent（OpenCode）

> 调查日期：2026-11-29，基于本地克隆源码。
>
> **结论**：客户端与 agent 两端**都完整支持** list + load/resume。所以这不算
> "别人完全没有"的需求，而是"多数实现都做了，我们要做对"。
>
> **最关键的新发现**：以 OpenCode 为代表的 agent 把 `session/delete` 实现成**硬删除**
> （真的从存储里 remove），`session/close` 才是"detach 但保留会话"。因此：
>
> - 只是客户端本地视图误删 / 用了 `session/close` → **可恢复**：`session/list` + `session/load`。
> - 真的调了 `session/delete` → **不可恢复**（至少 OpenCode 如此）。
>
> 这把本文第 3.5 节"看 agent 实现"的模糊结论落实成了具体事实，也直接决定了
> 第 4 节"误删保护"的设计必须把 `session/delete` 当作不可逆操作。

### 6.0 agent 端实测：OpenCode

OpenCode 作为 ACP agent（`opencode acp`）在 `initialize` 里声明（`packages/cli/src/acp/service.ts:135-141`）：

```json
{
  "loadSession": true,
  "sessionCapabilities": {
    "additionalDirectories": {},
    "close": {},
    "delete": {},
    "fork": {},
    "list": {},
    "resume": {}
  }
}
```

方法注册见 `packages/cli/src/acp/agent.ts:81-97`：`session/load`、`session/list`、
`session/delete`、`session/resume`、`session/close` 全部有 handler。

具体语义（官方文档 `services/site/src/docs/content/cli/acp.mdx:118-133`）：

| 方法 | OpenCode 行为 |
|---|---|
| `session/load` | **回放**已保存消息 |
| `session/resume` / `session/fork` | 不回放 |
| `session/list` | 每页最多 **100** 条，支持 `cwd` 过滤 + `cursor` |
| `session/close` | 中断工作并 **detach**，**保留已保存会话** |
| `session/delete` | 像 cancel 一样结束 prompt，然后**移除会话**；删除不存在的会话也成功 |

实现证据：

- `service.ts:164` `loadSession` → `ACPReplay.history(...)` 回放（`:170`）。
- `service.ts:181` `listSessions` → `client.session.list`，`limit: 100`、`order: "desc"`、
  `cursor` 透传（`:182-190`），响应带 `nextCursor`（`:206`）。
- `service.ts:209` `deleteSession` → `input.turn.cancel` + `client.session.remove(...)`（`:211-213`），
  再 `detach`（`:217`）——**硬删除**。
- 测试覆盖：`packages/cli/test/acp/session.test.ts:76-89`（load/resume/错误 cwd/未知 session）、
  `:214-215`（list 的相对 cwd 报错）、`:236`（close 后仍可操作）；
  `replay.test.ts:8` 验证回放顺序；`error.test.ts:47` 验证不支持时报错。

**对我们需求的一个额外约束**：OpenCode 的 `load`/`resume`/`fork` 要求传入的 `cwd`
必须与会话创建时的目录一致，否则 invalid params（`acp.mdx:125-126`，代码 `getSession(params.sessionId, params.cwd)`）。
因此从 `session/list` 重新发现会话后，`SessionInfo.cwd` 必须**原样**用于 `session/load`，不能自己重写路径。

### 6.1 Zed：完整支持，还有专门的「导入 thread」UI

Zed 把会话管理抽象成两个 trait，所有能力都有 capability 开关：

- `crates/acp_thread/src/connection.rs:129` `supports_load_session()` /
  `:134` `load_session()`；`:145` `supports_close_session()` / `:171` `close_session()`；
  `:179` `supports_resume_session()` / `:184` `resume_session()`；
  `:199` `supports_session_history()` = `load || resume`。
- `crates/acp_thread/src/connection.rs:597` `AgentSessionList` trait：
  `list_sessions()` / `supports_delete()` / `delete_session()` / `watch()` / `notify_refresh()`。
- v1 实现：`crates/agent_servers/src/acp/v1.rs:1565` `supports_load_session()` 直接读
  `self.agent_capabilities.load_session`；`:1874` `list_sessions()`。
- v2 实现：`crates/agent_servers/src/acp/v2.rs:1526` / `:1874`。
- 专门的 UI：`crates/agent_ui/src/thread_import.rs` 是 `ThreadImportModal`——
  "从 agent 把远程会话导入成本地 thread"。`:123` 明确提示不支持的 agent：
  *"Importing threads from this agent is not possible as it doesn't support ACP's session/list capability."*
- `thread_import.rs:794` `collect_all_sessions()` **循环 `next_cursor` 穷举分页**，
  正好对应本文验收判据第 5 条。
- `agent_ui/src/agent_panel.rs:4418` 在 thread 满足 `supports_load_session() && is_idle_for_retention()`
  时才做保留/重连。

补充细节（子代理复核）：

- **v1 / v2 门控差异**：v1 的 `supports_load_session()` 直接读顶层
  `agent_capabilities.load_session`（`v1.rs:1565`），`list/resume/delete` 读
  `session_capabilities` 子字段（`v1.rs:714-729, 1573, 708`）；
  v2 统一看 `initialize_response.capabilities.session.is_some()`（`v2.rs:1527,1531,1557,1852`），
  delete 看 `capabilities.session.delete`（`v2.rs:1857`）。
- **v2 的 load 也是 `ResumeSessionRequest + replayFrom(Start)`**
  （`v2.rs:1090-1095`），和 T3 Code 的适配完全一致——这是 v2 baseline 的通行实现。
- **`session/close` 在 v1 只是内部清理辅助函数**（`v1.rs:58-74, 964-966`），
  v2 才作为 UI 可调用的显式 `close_session()`（`v2.rs:1565-1605`），
  且 `should_close_sessions_on_release()` 恒为 false（`v2.rs:1716-1719`）——
  UI 释放视图只解绑、不关闭 agent 会话。
- **实时更新通道**：v1 的 `AcpSessionList` 实现了 `watch/notify_refresh`（`v1.rs:375-384`），
  并把 agent 的 `session_info_update` 转成 `SessionInfo`（`v1.rs:283-292`）；
  **v2 的 `V2SessionList` 没有实现 watch/notify_refresh**（`v2.rs:1866-1952`），
  即 v2 外部 agent 的列表靠导入时主动 list，无实时刷新。
- **本地持久化两套 SQLite**：完整线程内容在 `crates/agent/src/db.rs:403-474` 的
  `threads.db`（`threads(id, summary, updated_at, data BLOB, ...)`）；
  侧栏/归档元数据在 `crates/agent_ui/src/thread_metadata_store.rs:1413-1509` 的
  `ThreadMetadataDb`（`sidebar_threads`，含 `threads_by_session: HashMap<SessionId, ThreadId>` 索引）。
- `open_thread`（`agent_panel.rs:1772-1812`）按 `session_id` 查本地元数据决定走
  `load_agent_thread` 还是 `external_thread_by_session`；启动时按
  `resume_session_id` 恢复上次线程（`agent_panel.rs:6887-6907`）。

启示：Zed 的"会话列表"是**从 agent 拉**（`AgentSessionList`），不是纯本地；
它用 `existing_sessions` 去重（`thread_import.rs:829` `count_importable_threads_by_agent`），
避免把已有 thread 重复导入。这正是我们要借鉴的双来源模型——而且它把
"完整内容"和"侧栏元数据"分成两套存储，值得我们参考。

### 6.2 T3 Code：完整支持，且有删除竞态的 E2E

- `packages/provider-acp/src/server/AcpSessionRuntime.ts:2762` `listSessions`：
  先检查 `agentCapabilities.sessionCapabilities.list != null`，否则报 -32601；
  `:2777` 才 `runLoggedRequest("session/list", ...)`。
- 同文件 `:2453` `setupSession` 按能力选择恢复方式：有 `loadSession` 就 `session/load`
  （`:2472` 走 replay-idle 特殊处理），否则有 `sessionCapabilities.resume` 就 `session/resume`
  （`:2480`），都没有报 "does not advertise session/load or session/resume support"（`:2488`）。
- 同文件 `:2781` `closeSession`、`:2794` `deleteSession` 也都实现了。
- `packages/provider-acp-registry/src/server/probe.ts:866` `listAcpRegistrySessions`，
  `:903` 记录 `canLoad: loadSession === true`；`driver.ts:1260` `listSessions({cwd, cursor})`。
- `apps/server/src/ws.ts:1665` `ws.acpRegistry.listSessions` 把列表能力暴露到前端 RPC。
- E2E：`scripts/scenarios/acp-refresh-keeps-deleted-session-removed.e2e.ts` 完整覆盖
  "List sessions → Refresh → Delete → Confirm"，并专门处理
  **"gated `session/list` 等待期间到达的 `session/delete` 不能被刷新带回来"** 的竞态（`:39`、`:117-135`）。
  另有 `scripts/scenarios/hermes-wrapper-keeps-background-reply.e2e.ts:29` 声明 `loadSession: true`。

补充细节（子代理复核）：

- **协议定义与门控**：`packages/effect-acp/src/rpc.ts:55-83` 定义 list/load/resume/close/delete；
  `packages/effect-acp/src/client.ts:590-627,1095-1121` 解析并规范化 agent 的
  `loadSession` / `sessionCapabilities`（list/resume/close/delete），各调用点据此门控；
  `client.ts:1171-1220` 是实际调用；`compat.ts:83-107` 是兼容类型。
- **v2 适配**：`client.ts:570-580` 把 v2 的 `session/load` 映射为
  `session/resume` + `replayFrom: { type: "start" }`；v1 则直发 `session/load`。
- **回放完成判定**：`AcpSessionRuntime.ts:2058-2235` 有"回放静默即完成"和
  "迟到 session/load 响应"的处理——agent 的 load 响应可能迟迟不来，不能死等。
  这对我们客户端实现回放投影是直接可借鉴的鲁棒性设计。
- **「切换」= Import 模型**：设置页
  `apps/web/src/components/settings/AcpSessionManagementSection.tsx:157-295,464-552`
  提供 List / Refresh / Load more / Import / Delete；用户选中 agent 会话后通过
  **Import 把它绑定成 T3 thread 并回放历史**
  （`apps/server/src/provider/AcpRegistrySessions.ts:147-266`）。
  **聊天界面里没有会话下拉切换器**——这点与 Zed 的 ThreadImportModal 是同款思路。
- **sessionId 持久化**：作为 `nativeThreadRef.nativeId` 存在服务端事件投影表
  `orchestration_v2_projection_provider_threads.payload_json`（`ProjectionStore.ts:2937-2964`、
  `adapter.ts:1188-1219`），用 SQL `json_extract(..., '$.nativeThreadRef.nativeId')`
  查归属（`AcpRegistrySessions.ts:90`）。即列表来自 agent，绑定关系存本地。
- `session/fork` 有协议与 runtime 实现（`AcpSessionRuntime.ts:2743-2761`），但**未在 UI 暴露**。

启示：T3 Code 的会话列表是 **agent 权威 + 实时刷新**，绑定关系存本地（双来源）；
并且认真处理了删除与刷新并发时的一致性。我们的"误删保护/二次确认"设计与它的
Delete+Confirm 流程一致；"Import 为本地 thread"也验证了我们第 4 节"双来源 + 投影"的思路。

### 6.3 差异化点（相对头部实现还剩什么）

既然头部客户端和 agent 都已支持 list + load，本需求不再是"没人做"，而是"我们也要做对"。
可继续差异化的点：

1. **本地删除 vs agent 删除的显式区分（最重要）**：T3 Code/Zed 的删除直接作用于 agent，
   而 OpenCode 把 `session/delete` 实现成硬删除——删了就找不回。我们默认"仅本地移除"，
   真正的 `session/delete` 必须二次确认并明确告知"不可恢复"，这是实际的安全差异。
2. **把 `session/close` 当作"安全 detach"**：OpenCode 的 `session/close` 保留会话，
   是比 delete 安全得多的"从 UI 移除"手段。我们的"仅本地移除"应优先映射到 `session/close`
   （若 agent 声明 `close`），而不是什么都不做或直接 delete。
3. **能力缺失时的 UX 降级**：明确告知用户"此 agent 不支持列出远程会话，请依赖本地缓存"。
4. **cwd 原样透传**：从 `session/list` 发现的会话，`SessionInfo.cwd` 必须原样用于
   `session/load`（OpenCode 会校验目录一致性），不能重写或规范化路径。
5. **不假设软删除可找回**：规范说 delete 可能是软/硬删除且 load 行为 implementation-defined；
   实测 OpenCode 是硬删除。UI 不应承诺"删除后还能恢复"。
6. **列表实时性**：Zed v1 用 `watch/notify_refresh` + `session_info_update` 做实时更新，
   但 v2 没有——即使头部实现也做不到全版本实时。我们可把"监听 `session_info_update`
   更新标题 + 用户主动 Refresh"作为基线，不承诺 agent 列表的强实时。

## 7. 用户视角：在 Zed / T3 Code 里到底怎么操作

> 前面几节讲的是"代码支不支持"，这一节讲"作为用户去哪里点"。
> 两者完全不同——能力存在不等于入口好找。

### 7.1 Zed：Thread History → Import Threads

前置条件：目标 agent 必须已作为 External Agent 配置好（Settings → External Agents →
Add Agent，或 ACP Registry 安装），否则导入弹窗里不会出现它（`external-agents.md:165-180,196`）。
Zed 当前不要求 `acp-beta` flag——Registry 和外部 agent 都已正式化。

Zed 官方文档 `docs/src/ai/external-agents.md:188-196`（`## Importing Threads`）原文路径：

1. 打开 Threads Sidebar（快捷键 `{#kb multi_workspace::ToggleWorkspaceSidebar}`）；
2. 打开 **Thread History**：侧栏底部**时钟图标**按钮（tooltip "Show Thread History"，
   `sidebar.rs:7781-7794`），或快捷键 `cmd-g`（macOS）/ `ctrl-g`（Linux/Windows），
   或命令面板运行 `agents sidebar: toggle thread history`
   （action `agents_sidebar::ToggleThreadHistory`，`sidebar.rs:91-99`）。
   **注意：命令面板没有"打开导入弹窗"的命令**，只能先到这里。
3. 点 **Import Threads** 按钮（Thread History 工具栏的下载图标，
   `threads_archive_view.rs:1000-1007`，tooltip 就是 "Import Threads"）。
4. 在弹窗里勾选要导入的 agent（`ThreadImportModal`），再点一次 **Import Threads**；
   弹窗标题是 "Import External Agent Threads"（`thread_import.rs:573`），
   每个 agent 一行带 checkbox 和 "N threads" / "No threads"。
5. Zed 通过 ACP 连到这些 agent，把不在历史里的 session 加进来。
6. 导入的 thread 是**归档状态**（`thread_import.rs:884`），不在活跃线程列表；
   回到 Thread History 找到它、点开才 restore 并继续（`external-agents.md:194`，
   `sidebar.rs:4360-4440` 的 `open_thread_from_archive` → `unarchive`）。

**另一个更容易发现的入口**：首次使用且已配置 external agent 时，侧栏底部会自动出现
onboarding 横幅："Looking for threads from external agents?" / "Import threads from agents
like Claude Agent, Codex, and more, whether started in Zed or another client."，
按钮 "Import Threads"（`sidebar.rs:7853-7891,8038-8101`）。点它会同时打开 Thread History
和导入弹窗（`:7874-7877`）。dismiss 状态存在 KVP `dismissed-acp-thread-import`
（`thread_import.rs:48-50`）。

限制（官方明说，`external-agents.md:196`）：只有已配置的 External Agent 出现在弹窗；
没有关联工作目录的 session 会被跳过；重复导入是安全的（已有的会跳过）。
agent 不支持 `session/list` 时弹窗里该 agent 显示提示
"Importing threads from this agent is not possible as it doesn't support ACP's session/list capability."
（`thread_import.rs:123`）。

**这个入口的位置决定了很多人找不到**：它不在聊天界面，也不在"新建会话"菜单，
而在 **Thread History（归档视图）** 里，需要先切到那个视图才能看到 Import 按钮。

### 7.2 T3 Code：Settings → Providers → 实例卡片 → Native sessions

T3 Code 官方文档 `docs/user/providers-acp.md:97-110`（`## Native sessions`）原文路径：

1. 进入 **Settings → Providers**（设置侧栏 Agents 分组下的 "Providers"；
   也可在设置内按 `/` 搜索 "native sessions"，searchTerms 含
   `native sessions import resume`，`settingsSearch.ts:1087-1095`）。
   点目标 ACP agent 的卡片（`aria-label="Select {provider}"`）进入实例详情；
   或用 URL 直达 `/settings/providers?instanceId=<id>`。
2. 在实例详情里找 **Native sessions** 区块（描述："Resume agent-owned conversations as T3 threads."，
   `AcpSessionManagementSection.tsx:417-418`）。**这个区块不是总会出现**，必须同时满足：
   - provider 的 `driver === "acpRegistry"`（`ProviderInstanceCard.tsx:1477`）——
     内建 provider（如 Codex / Claude 的专用实现）不走这个区块；
   - 有 `environmentId`（同上）；
   - agent 在 `initialize` 声明了 `sessionCapabilities.list`
     （`nativeSessions.canList === true`，`AcpSessionManagementSection.tsx:176,191`），
     或至少声明了 logout / configurableProviders，否则整个 section 返回 null（`:191`）。
   所以"没看到 Native sessions"通常意味着 agent 没有声明 `session/list` 能力，
   或者你用的是非 acpRegistry 类型的 provider——这正是 §7.3 说的入口隐藏问题的一个具体表现。
3. 选一个 project（下拉框 `aria-label="Project for ACP sessions"`），点 **List sessions**
   （列表非空后按钮变成 **Refresh**）；
4. 会话列表出现：每行显示 `session.title ?? sessionId` 和灰色小字 sessionId，
   右侧有 **Import** 按钮；已导入的显示 **Imported**。
5. 点 Import → toast **`ACP session imported`**；重复导入显示
   **`ACP session already imported`**（幂等）。导入创建一个**确定性 threadId**
   （按 driver + providerInstanceId + sessionId 派生，`AcpRegistrySessions.ts:30-39`），
   同一 session 永远映射到同一 thread，换客户端导入也一样。
6. 列表有 **Load more** 按钮翻页；**Delete** 按钮删除 agent 侧会话
   （确认框："Permanently delete native ACP session ...?"，需谨慎，见 6.3）。
7. **导入后不会自动跳转**（组件里没有 navigate）：用户要自己回主界面左侧栏
   Threads 列表按会话标题找到并打开那个 thread；首条消息会 **resume 原生会话**
   而不是重放历史（`ProviderSwitch.integration.test.ts:1661-1667`）。

按钮文案来自 `AcpSessionManagementSection.tsx:464-552`：
"List sessions" / "Refresh" / "Loading" / "Import" / "Imported" / "Importing" / "Delete" / "Load more"。
E2E 脚本也用这些名字定位（`acp-refresh-keeps-deleted-session-removed.e2e.ts:113`）。

**无 feature flag / 实验开关**：区块是否出现完全由能力探测决定——
`provider.nativeSessions.canList === true`（`AcpSessionManagementSection.tsx:176-191`），
`canLoad || canResume` 决定 Import 按钮是否可用（`:177-179`）；
探针读 `sessionCapabilities.list` / `loadSession` / `sessionCapabilities.resume`
（`probe.ts:359-361`）。设置内没有相关开关键。权限门槛是
ReadScope（列表）/ OperateScope（导入），不是功能开关。

**这个入口同样不在聊天界面**，而在设置页的 provider 实例卡片里——所以"列表/导入"
被当作**配置/管理操作**，而不是日常对话操作。

### 7.3 对我们的启示

两家的共同点：

- 会话发现是**管理/导入入口**，不是主聊天流里的下拉切换器；
- 用户要先"导入"才能"切换"，导入后成为本地 thread；
- 入口都藏得比较深（Zed 在 Thread History，T3 Code 在 Settings → Providers）。

如果我们想做得更好，可以考虑：

1. 在聊天界面提供"从 agent 打开会话…"的直接入口（命令面板 + 按钮），
   减少用户去找入口的成本；
2. 把"列出"做成按需（用户点才拉），而不是启动即拉全部；
3. 明确区分三个动作：**打开本地 thread** / **从 agent 导入（保留原会话）** /
   **删除 agent 会话（不可逆）**，别把它们混在一个"删除"按钮里。

## 参考

- <https://agentclientprotocol.com/protocol/v1/session-list.md>
- <https://agentclientprotocol.com/protocol/v1/session-setup.md>
- <https://agentclientprotocol.com/protocol/v1/session-delete.md>
- v2 对应页面：`/protocol/v2/session-list.md`、`/protocol/v2/session-setup.md`，机制一致；
  另有 session cursors / archive-unarchive 等 RFD，核心 list + load 流程不变。
