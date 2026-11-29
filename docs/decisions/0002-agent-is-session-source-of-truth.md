# 0002. 会话以 agent 为唯一真相源：本地只存指针，运行时加载

> 状态：accepted
> 日期：2026-11-29
> 关联：[0001](0001-pure-acp-client.md)、
> [`../advanced/session-storage-model.md`](../advanced/session-storage-model.md)、
> [`../advanced/session-recovery.md`](../advanced/session-recovery.md)、
> `packages/apps/cli/src/session_file.rs`

## 背景与问题

客户端要为会话提供"跨进程 / 跨重启 / 跨客户端实例"的恢复能力。问题是：
本地是否要持久化一份完整的消息历史？

关键约束（也是本决策的核心理由）：

- **本地存的任何消息副本都会过时**。同一个 agent session 可能被其他客户端
  （Zed、T3 Code、另一个 aacode 实例）或 agent 自己的 CLI / UI 同时使用和修改；
  客户端一旦缓存消息，就永远不知道 agent 侧的最新状态是什么。
- ACP 已经提供了运行时加载能力：`session/load`（回放历史）/ `session/resume`
  （不回放，仅恢复上下文），专为"跨重启 / 跨客户端实例共享会话"设计。
- 崩溃不能毁掉已有对话；本地记录丢了仍要能从 agent 找回。

## 当时的想法（选项）

1. **本地存完整消息历史，连接时用本地记录渲染**
   - UI 启动快、可离线浏览；但副本必然与 agent 侧不一致——其他客户端改了会话，
     本地看到的是旧消息；而且一旦本地记录丢失，就丢失了全部历史。
   - Zed 原生 agent 这么做（`crates/agent/src/db.rs:57-59` `DbThread.messages`），
     但那是因为 Zed 自己就是 agent、DB 即真相，不适用于纯客户端。
2. **本地只存指针（sessionId + cwd + agent 命令），运行时从 agent 加载当前状态**
   - 每次连接多一次加载往返；但消息永远是最新的，本地记录丢了也能从 agent 找回。
   - 这正是 aacode CLI 已实现的模型（`session_file.rs:7-12` `SessionRecord`
     只有 `agent_command` / `session_id` / `cwd`，`:35-53` 一个名字一个 JSON 文件）。

## 验证

- 协议：`session/list` 发现会话、`session/load` 回放完整历史、
  `session/resume` 无回放恢复（`agentclientprotocol.com/protocol/v1/session-setup.md`）；
- OpenCode 实现：`service.ts:164` `loadSession` → `ACPReplay.history(...)`；
  `service.ts:181` `listSessions` 支持 cwd 过滤 + cursor 分页；
  `service.ts:209` `deleteSession` 是**硬删除**（`client.session.remove`）——
  所以本地记录丢了还能找回，但真删了找不回（`advanced/session-recovery.md §6.0`）；
- Zed 外部 ACP agent：`crates/acp_thread/src` 里**没有** `save_thread` / `ThreadsDatabase`
  调用——不缓存消息，只靠 `session/load` 回放；侧栏只存元信息
  (`crates/agent_ui/src/thread_metadata_store.rs:1413-1509`)；
- **能力在 agent 侧存在，T3 专用 provider 是"没接"而非"不能"**：
  OpenCode SDK v1/v2 都有 `Session.list()`（v2 支持 directory/cursor/search/limit/archived 分页，
  `~/.config/opencode/node_modules/@opencode-ai/sdk/dist/v2/gen/sdk.gen.d.ts:379-395`），
  OpenCode CLI 自己的 `session list` 就调它
  （`opencode/packages/cli/src/commands/handlers/session/list.ts:10-31`）。
  T3 的 OpenCode 集成用了 SDK 的 create/get/messages/children/status/abort/fork/summarize/update
  等大量方法（`packages/provider-opencode/src/server/adapter.ts`），**唯独没调 `session.list`**；
  会话管理接口 `acpSessionManagement`（`provider-core/src/server/driver.ts:69-91`）
  只有 acpRegistry driver 实现（`provider-acp-registry/src/server/driver.ts:1259`），
  OpenCode driver 返回值里没有该字段（`provider-opencode/src/server/driver.ts:738`）；
- T3 Code：只存 `nativeThreadRef` 引用（`orchestrationV2.ts:1264`），不存消息正文；
- 端到端：`b42b1a9` 验证 opencode 跨进程恢复后记得之前存的 999，
  本地 JSON 只有指针、历史来自 agent。

## 决策

**agent 是会话状态的唯一真相源。本地只存"指针"（sessionId + 原样 cwd + agent 命令 +
UI 元信息），不持久化消息正文；每次连接时通过 `session/load` / `session/resume`
从 agent 加载当前状态。**

规则 / 不变量：

1. 本地持久化内容只包含：sessionId、cwd（原样，不规范化）、agent 命令、
   标题 / 归档状态 / UI 状态、`nativeThreadRef` 之类的引用；
2. **不存**消息正文、工具调用输出、plan、思考内容；
3. 内存中的 thread 是 agent 历史的**视图**，不是副本；回放的 `session/update`
   走与实时相同的 append-only entries 投影，不写专用回放路径；
4. `SessionInfo.cwd` 必须原样传给 `session/load`（OpenCode 等 agent 会校验目录一致性）；
5. 回放完成判定要鲁棒：不要死等 `session/load` 的 RPC 响应
   （T3 Code 有"回放静默即完成 + 迟到响应"处理，`AcpSessionRuntime.ts:2058-2235`）。

## 后果

- 正面：消息永远最新（其他客户端 / agent 自己的 CLI 改了会话也能看到）；
  本地记录丢失可恢复；符合 ACP 的跨实例设计；不需要维护本地副本的一致性逻辑。
- 代价：agent 不可用 / 无网络时无法离线浏览历史——与 Zed 外部 ACP agent 行为一致，可接受；
  每次恢复多一次加载往返。
- 触发重新评估的条件：用户强需求"离线浏览历史"——那要另写 ADR 定义本地缓存 +
  失效策略（缓存必须带版本号并能检测 agent 侧变更），而不是直接放弃本决策。
