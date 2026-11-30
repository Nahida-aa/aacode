# 会话导入（从 agent 查询，server 生成元数据）

## 定义

**会话内容始终归 agent 所有；我们只持有「如何连接」的元信息。**

「导入会话」不是导入文件或转换历史，而是：

```text
用户: /import
  → server 连上某个 agent，发 session/list
  → 列出该 agent 设备上的会话（id + cwd + title）
  → 用户选择其中一个
  → server 自动生成元数据（我们内部的 session id + agent 命令 + agent 的 session id）
  → 用 session/load（v1）或 session/resume（v2）连接回去继续聊
```

所以元信息是 server 自动生成的结果，不是输入。这同时覆盖两个场景：

1. 在别处聊过的会话，想在我们软件里继续；
2. 我们自己的元信息丢了，重新从 agent 那边发现并登记。

## ACP 依据

- `session/list`：v1/v2 都有，返回 `SessionInfo { session_id, cwd, title, ... }`
- `session/load`（v1）：client 请求 agent 把它存的一个会话加载进内存
- `session/resume`（v2）：等价语义，带 history replay
- 方向：**client → agent「请加载你的会话 X」**，不是把我们的会话塞给 agent

agent 不支持 `session/list` 时明确报错，不伪造列表（严格 ACP + 能力降级原则）。

## cwd 是什么

ACP 的 `SessionInfo.cwd` 是**会话的工作目录**（「The working directory for this session.
Must be an absolute path」），不是「会话存储在哪个路径」。它是 agent 解析相对路径的基准，
也是 `session/new` / `session/load` / `session/resume` 必须传的参数。

有些 agent（如 opencode）把会话存在全局数据库里，用 cwd 做作用域，所以列表里同一个
id 的会话只在其 cwd 下可加载。我们导入时把 `SessionInfo.cwd` 原样交给 server，
server 用它启动会话——这是「会话所在的工作目录」，不是元信息文件路径。

## 多 agent

server 可以同时配置多个 agent（`--agents agents.json`，格式见 `agents.example.json`）：

```json
[
  { "name": "opencode", "command": "opencode", "args": ["acp"] },
  { "name": "glm", "command": "glm-acp-agent", "args": [] }
]
```

用户先 `/agents` 看有哪些 agent，再 `/import opencode,glm` 选要查哪些 agent 的会话
（不给参数 = 全部）。列表里每条带 agent 名。

**导入端点的表达力**：`SessionImport { selections: Vec<ImportSelection> }`，每个
selection = `agent + session_ids`：

- 一条：`1`
- 多条：`1,3,5`（可跨 agent）
- 某 agent 的多条：`opencode:1,2`
- 某 agent 的全部会话：`opencode:*`（session_ids 为空，覆盖 Zed 的选法）
- 所有 agent 的全部会话：`*`（selections 为空）

server 按选择解析 cwd、生成内部元数据、去重；不存在的会话 id 明确报错。

**惰性登记**：导入只登记元信息，不启动 agent 进程。一次导入几百个会话如果全 spawn
不可接受（实测 opencode 有 995 个会话）。首次交互（prompt / cancel / permission /
elicitation）才经 `handle()` 连回 agent，走 `session/load`。这与 Zed 一致。

能力（`probe_capabilities`）也是连上 agent 只做 initialize 读声明，不给任何 agent 写分支。

## 实现

- `acp_client/src/discovery.rs`：独立 API，连上 agent → initialize → `session/list` → 断开；
  先试 v1，v2-only agent 重启后走 v2；分页拉全部、不按 cwd 过滤（对齐 Zed）
- `acp_client/src/agent_info.rs`：`AgentDescriptor` / `DiscoveredAgentSession` / 能力探测
- server `agents.rs`：`AgentRegistry`，配置、选 agent、查列表、探能力
- 协议：`AgentList` / `Agents` / `AgentListSessions { agents }` / `AgentSessions` /
  `Capabilities { agent }` / `SessionImport { agent, ... }`
- server：`SessionRegistry::import(spec, agent_session_id, cwd)`，用会话自己的 cwd（ACP
  `session/load` 要求匹配原工作目录）
- CLI：`/agents`、`/import [agent1,agent2]` → 编号列表 → 输入序号导入

## 实测发现（2026-11-29）

用 opencode ACP 实测：

- `session/list` 正常返回 37+ 个会话（真实 id / cwd / title），导入后 server 能创建 session
  并继续收发 prompt ✓
- **opencode 的 `session/load` 不重放历史上下文**：导入「记住数字 42」会话后问「我说过数字几」，
  agent 回答「你没说过数字——这是对话里的第一条消息」。直接用 `aacode-cli acp --session <id>`
  复现同样结果，所以是 agent 侧行为，不是我们的导入代码问题
- opencode 只支持 ACP v1；v2-only 路径（subagent 路由、fork、session/resume）需要其它 agent 实测

结论：导入机制正确，但「继续聊时是否带原上下文」取决于 agent 对 `session/load` /
`session/resume` 的实现质量。我们如实使用标准 ACP 方法，不伪造上下文。

## 可用 agent

- `opencode acp`：v1，已实测
- `glm-acp-agent`（`/home/aa/.bun/bin/glm-acp-agent`，v1.13.0）：待用于 v2 路径实测
- `codebaddy` / `codebaddy-acp`：GitHub / npm 均搜不到，名字可能有误，待确认

## 与 Zed 对照

见 `docs/compare/zed-session-import.md`。我们已对齐：分页拉取、不按 cwd 过滤、
`cwd + additional_directories` 一起保存、按 `session_id` 跨 agent 去重、用导入时的
cwd 恢复（不是当前工作目录）。有意不同：Zed 选 agent 后批量导入并标记 archived，
我们逐条选会话并立即连回 agent（按需求）。

## 子 agent 会话

`session/list` 会把子 agent 会话一起返回——ACP `SessionInfo` **没有 parent/subagent 字段**，
opencode 也不在 ACP 层过滤，只在 title 里带 `(@explore subagent)` 后缀。

核实 Zed：它的导入路径不会过滤这些会话。`collect_importable_threads` 只按
`session_id` 去重、要求有 `work_dirs`，然后把标题原样存进 `ThreadMetadata` 并
`archived: true`。Zed 自己的 `agent::ThreadStore` 虽有 `parent_session_id` 过滤，
但导入路径绕开了它。所以 **Zed 也会把子 agent 会话导入 archive**。

我们同样原样保留（标题里的标记也原样显示），不给某个 agent 的标题后缀写过滤分支——
那是 agent 特有的约定，不是 ACP 能力。用户可以在选择时用序号挑，也可以 `opencode:*`
一次全导入。

## 归档语义与会话切换

导入的会话标 `archived: true`（对齐 Zed），`SessionListed` 带 `SessionSummary`
（id / agent / cwd / title / archived）。CLI 把活跃会话和归档会话分开列，
连上时不自动选中归档会话；要聊导入的会话用 `/use <id>` 显式切换。
`/sessions` 重新查询，`/archive` 只看归档。

互操作实测见 `docs/plan/v2-interop-testing.md`。

导入的会话按 cwd 自动归入已有项目；没有对应项目时 server 自动创建（见
`remote-minimal-design.md` 的项目章节）。
