# 跨 agent 切换与上下文交接（handoff）实施计划

> 日期：2026-12-02
> 状态：**待审核（第二轮）**——§2.1/§4.1 已按「run/attempt 有等价物」修正；
> §4.5 是第二轮新增决策点（切换前的历史在 UI 上恢复不了）；§7 是第一轮审核记录
> 对照：t3code `apps/server/src/orchestration-v2/ProviderSwitchService.ts` /
> `ProviderSessionTransitionPolicy.ts` / `ContextHandoffDelivery.ts` /
> `packages/provider-core/src/server/handoffBudget.ts`
>
> 背景：模型菜单已按 agent 分组（提交 245840f），但跨 agent 的模型项目前 disabled。
> 原因是 ACP 的 `session/resume` 只能恢复**同一个 agent** 的会话（session id 属于具体 agent），
> 跨 agent 没有协议级的上下文交接手段。本计划提案：照 t3code 的做法，由服务端在切换时
> 把旧线程历史渲染成文本，下次 prompt 拼进用户消息前面。

---

## 1. t3code 实际做了什么（核实过的事实）

### 1.1 切换决策：5 种策略

`decideProviderSessionTransition`（ProviderSessionTransitionPolicy.ts）按场景决定：

| 场景 | 策略 |
|---|---|
| 目标 provider 不可用 | `reject` |
| 没有当前 session | `create_with_handoff` |
| **跨 provider**（driver/continuation 不兼容） | **`create_with_handoff`** |
| 同 provider 换模型、adapter 说下轮生效 | `switch_model_in_session` |
| 同 provider 换模型 / runtime / workspace 变了 | `restart_and_resume` |
| 无变化 | `reuse` |

注意：**跨 provider 不是 resume**，而是 `create_with_handoff`——新 provider 全新 session，
旧历史作为"上下文交接"文本注入（不是喂 session id）。

### 1.2 handoff 是一套持久化记录系统

`OrchestrationV2ContextHandoff`（contracts/orchestrationV2.ts:1368）有十几个字段：
`transferId` / `fromProviderThreadIds` / `toProviderThreadId` / `coveredRunOrdinals` /
`strategy` / `status` / `summaryText` / `history.messages` / `delivery.status` /
`alreadyDeliveredItemIds` 等。

它解决的具体问题：
- **追踪覆盖范围**：一条 handoff 覆盖哪些 run（避免重复交接同一段历史）
- **避免重复注入**：按 `nativeThreadId` + `delivery.status` + `alreadyDeliveredItemIds` 判断
- **超预算降级**：预算不够时只给 coverage 说明 + 让 agent 用 `t3_thread_read` 自己捞历史
- **预算控制**：默认 16k token / 64KB 硬上限；`estimateTextTokens = ceil(UTF-8 bytes / 4)`；
  `selectHistory` 优先级 = 最后 user → 最后 assistant → 第一条 user → 从新往旧

### 1.3 客户端侧

`selectThreadModel`（state/thread-model-selection.ts）跨 instanceId 时**不调 server**，
只把选择写进 composer draft；下次发送时 server 看到 draft 的选择变了，走上述策略。

---

## 2. 我们的现状与映射

### 2.1 我们的实体模型（比 t3code 简单）

- 线程 = `ThreadSummary`（meta，持久化）+ 本地 `ThreadEntry` 列表（append-only）
- **没有显式持久化的 run / attempt / providerThread 实体**，但有等价物：
  - 回合边界：`ThreadState::{Running, RequiresAction, Idle { stop_reason }}`，
    注释明确"回合结束"的条目也要在事件流里占位（entries.rs:96）
  - 连续序号：`AcpThread.revision`（每条 changed 条目 +1，快照带同一计数）
    与 `EventLog.sequence`（壳/线程各一条游标命名空间）
  - 所以 t3code `coveredRunOrdinals: { from, to }` 要表达的东西，
    我们可以用条目序号 / revision 范围等价表达（是否需要取决于 §4 的审核结果）
  - **但两者都是会话内计数**：条目从不落盘，重开线程由 agent 重放后重建，
    `revision` 从 0 重新计，`EventLog.sequence` 也是内存里的一条环形缓冲——
    它们不是 t3code 那种跨重启稳定、可持久引用的 run 身份。真要做持久覆盖追踪，
    得把区间随 pending 一起落盘（或另存稳定 id），不能直接拿 revision 当外键
- `ThreadEntry` 只有 `UserText` / `Assistant` / `ToolCall` / `ContextCompaction` / `State` / `Usage`
- `thread_store.rs` 的 `handle()` 已实现 `session/resume`（v2 直调 + `replayFrom: Start`；v1 翻译为 `session/load`）

### 2.2 映射表

| t3code | 我们 | 说明 |
|---|---|---|
| `switch_model_in_session` | 已有：`ConfigOptionSelect` | 同 agent 换模型，现成 |
| `create_with_handoff` | 本计划：切 agent + handoff 文本 | 跨 agent |
| `restart_and_resume` | 不需要（同一 agent 的 resume 已有） | 我们的 resume 在重连/导入时用 |
| Handoff 持久化记录 | **简化：一次性 pending 文本** | 见 §4.1 |
| `alreadyDeliveredItemIds` | **简化：一次性消费即清** | 见 §4.2 |
| `handoffBudget` + `selectHistory` + `renderHistory` | 照搬核心算法 | 已写于 `server/src/handoff.rs`（6 测试） |

---

## 3. 实施步骤

### 阶段 A：handoff 算法（已提交 abb9c85）

`packages/apps/server/src/handoff.rs`：
- `historical_messages(entries)`：从 `ThreadEntry` 提取 UserText / Assistant 文本
  （工具调用、状态、用量、压缩标记不带——t3code 也不带）
- `estimate_text_tokens` = `ceil(bytes / 4)`；cap 默认 16k token / 64KB
- `select_history`：优先级 最后 user → 最后 assistant → 第一 user → 从新往旧，按字节预算
- `render_history` + `build_handoff`：渲染成
  `"Context handoff from previous agent (...):\n<历史>\n\nUser message:\n<当前输入>"`
- 6 个单元测试（提取、优先级、渲染、无历史、token 估算、选中判重）

### 阶段 B：server 侧切换与注入

1. `contracts`：新增 `ClientMethod::ThreadSwitchAgent { thread_id, agent, model }` + Request 类型
2. `thread_store.rs`：
   - `ThreadStore` 加 `pending_handoffs: Mutex<HashMap<String, Handoff>>`
   - pending 的值记 `{ agent, text }`（目标 agent + 文本）：**只在「线程当前 agent == 目标
     agent」时消费**，否则丢弃——避免切回旧 agent 时把属于新 agent 的交接误注进旧 agent
     的会话；`ThreadClose` 时一并清掉，防止线程复用时串上下文
   - `switch_agent(thread_id, agent, model)`：
     - 校验 agent 可用（`agents.spec`）
     - 关闭旧 session（drop handle → session loop 退出）
     - 改 `meta[thread_id].agent` = 新 agent、清 `agent_session_id`、更新 `models`
     - 调 `snapshot(thread_id)` 取历史 → `build_handoff` → 存 `pending_handoffs[thread_id]`
     - 持久化 + 发布 shell 更新（客户端刷新 agent 图标/config options）
   - `prompt` 路径（`ws.rs` 的 `ClientMethod::Prompt`）：若 `pending_handoffs` 有该项，
     取出 handoff 直接作为本次 `SessionInput` 的 `text`（**不再拼用户文本**：
     `build_handoff` 已经把 `User message:\n<当前输入>` 放在末尾，对齐 t3code
     `composePrompt`），然后走正常 `SessionInput`
3. `ws.rs`：分发 `ThreadSwitchAgent`
4. server 测试：切换后 meta.agent 变了、handoff 在下一次 prompt 里被消费一次

### 阶段 C：客户端接线

1. `acp_ui`：`SelectModel` 携带 agent 信息（或新增 `SelectModelForAgent { agent, value }`）；
   跨 agent 菜单项不再 disabled；UI 只更新显示（server 状态由 `ThreadSwitchAgent` 负责）
2. `desktop`：`app.rs` 处理跨 agent 选择 → 发 `ThreadSwitchAgent`；
   `connection.rs` 收到 config options / shell 更新后刷新模型列表与图标
3. 测试：跨 agent 选择发出正确的方法调用

---

## 4. 待审核的简化（关键决策点）

> 以下是我**有意不做** t3code 那套系统的地方，请审核者确认是否接受。

### 4.1 不做持久化 handoff 记录，只留一次性 pending 文本

**t3code**：handoff 是持久化实体，追踪覆盖哪些 run、投递状态、可重试。
**提案**：`pending_handoffs: HashMap<thread_id, String>`，下次 prompt 取出即删。

理由：我们没有显式持久化的 run/attempt 实体，切换触发点唯一（用户点菜单），一次消费就够。
风险：如果客户端发了 `ThreadSwitchAgent` 但崩溃、没发 prompt，pending handoff 会留着——
下次任意 prompt 会带上旧 handoff（仍是旧历史，语义正确，只是时机延后）。可接受。
若要精确追踪覆盖范围，可用 `AcpThread.revision` / 条目序号范围替代 t3code 的 `coveredRunOrdinals`
（见 §2.1）——但一次性消费的简化方案下不需要。

### 4.2 不做 `alreadyDeliveredItemIds` / nativeThreadId 去重

**t3code**：同一段历史可能通过多次 handoff 覆盖，需要按已投递 id 去重。
**提案**：一次切换只生成一条 handoff，消费即清，天然不会重复注入。

风险：用户连续切换 agent 两次（A→B→C）且都没发 prompt，pending 会被覆盖成最后一次，
A→B 的交接丢失——但 B 的历史本来就没产生（没发 prompt），所以无损失。

### 4.3 不做超预算降级说明（coverage + t3_thread_read 指引）

**t3code**：预算不够时给 agent 一段说明，告诉它用工具自己捞被省略的历史。
**提案**：只带选中的历史文本，省略的不给说明。

理由：我们的 agent 不一定有 `t3_thread_read` 这种工具；给了指引也用不上。
风险：agent 不知道有历史被省略，可能误以为上下文完整。可接受（交接本来就是尽力而为）。

### 4.4 不按 native context usage 调预算

**t3code**：`handoffBudget` 根据 providerThread 的 token usage / model context window 动态调整。
**提案**：固定 token cap（16k）+ 减去当前用户文本，不做动态。

理由：我们的 `UsageInfo` 是客户端展示用的投影，不是 agent 侧权威 token 计数。
后续可按需加配置项（`T3CODE_CONTEXT_HANDOFF_TOKEN_CAP` 同款）。

### 4.5（第二轮新增）切换前后的历史在 UI 上怎么续接

**核实过的事实**：

- 线程条目只在 server 内存里（`ThreadStore.threads: HashMap<thread_id, AcpThread>`），
  **从不落盘**（`thread_store.rs:105`）；线程元数据只存**一个** `agent` + **一个**
  `agent_session_id`（`thread_store.rs:65-88`）。
- 会话重放是「按当前 agent 的 session 重放」，所以线程重开 / server 重启后，UI 时间线
  只有**当前 agent** 的会话内容。
- 切换时清掉 `agent_session_id` 后，旧 agent 的会话在我们这边**失去引用**——即使 agent
  进程里还留着那个 session，我们也 resume 不回来。

**结论**：切回旧 agent、或重启后再打开线程，**切换前的条目恢复不了**。原 §5.3 写的
「旧上下文只剩本地历史」不成立——本地历史本身也在内存里，重启即失。

**三个选项**（成本递增）：

| 选项 | 做法 | 能恢复什么 | 代价 |
|---|---|---|---|
| 1. 只做 handoff 文本（当前方案） | 切过去的第一条 prompt 带旧历史 | 旧内容以「一条大 user 消息」出现在新 agent 的会话里（取决于该 agent 是否重放 user 消息）；切回旧 agent 是全新会话 | 无 |
| 2. 每 agent 留一个 session id | 元数据改 `agent_sessions: { agent → session_id }`，切回时 resume 旧 session | 切回旧 agent 时由 agent 自己重放回它的历史；不碰条目持久化 | 元数据结构改动；要求 agent 侧会话仍可 resume；时间线仍是「当前 agent 的会话」，跨 agent 不合并 |
| 3. 自己持久化条目流 | 落盘 `ThreadEntry` 列表 | 完整的跨 agent 连续时间线 | 违背「条目归 agent 所有」的现有设计，与 agent 重放内容重复，最重 |

**建议**：阶段 B 先按 1 落地；2 作为紧接着的增强（解决「切回去上下文没了」）；
3 不做，除非出现「跨 agent 必须有连续时间线」的强需求。

---

## 5. 风险与边界

1. **handoff 是文本注入，不是协议能力**：新 agent 看到的是"另一个 agent 说过的话"，
   可能与它自己的工具/推理状态不兼容（t3code 也承认 "native tool/reasoning state are not replayed"）。
2. **工具调用历史不带**：交接里只有 UserText / Assistant 文本，工具结果丢失——
   这是有意的（对齐 t3code），但要让用户知道"新 agent 不记得工具做了什么"。
3. **session id 清理 = 旧历史不可见**：切换后 `agent_session_id` 清掉，旧 agent 的 session
   在我们这边失去引用；切回旧 agent 会开新 session。再加上条目从不落盘，线程重开 / 重启后
   UI 只剩当前 agent 的会话内容——详见 §4.5（当前方案不恢复切换前的条目）。
4. **并发**：切换与 prompt 可能并发到达；需要在 `ThreadStore` 层用同一把锁保证顺序。
5. **切换时必须处理「正在跑回合」**：`ThreadState::Running` 时先 `cancel` 并等会话回到
   Idle 再关旧 session，否则旧 agent 可能继续把条目录进正在被改投的记录里；
   计划阶段 B 需要补这条（t3code 的 transition policy 里对应的就是 reject/restart 分支）。

---

## 6. 待办清单

- [x] 审核 §4 的四项简化
- [x] 审核后提交阶段 A 代码（handoff.rs + main.rs 注册）
- [ ] 阶段 B：contracts + thread_store + ws.rs + server 测试（含 §5.5 的 running 处理）
- [ ] 阶段 C：acp_ui + desktop + 测试
- [ ] 更新 `docs/compare/communication-architecture-and-default-model.md` 的对应段落
- [ ] （可选）引入 handoff token cap 配置项

---

## 7. 第一轮审核记录（2026-12-02）

> 前提修正：作者随后把 §2.1 从「没有 run/attempt 概念」改为「有等价物（回合状态 +
> revision/序号）」——第一轮结论建立在旧表述上，**需第二轮确认是否维持**。

§4 四项简化**全部接受**，理由成立（切换触发点唯一；消费即清已足以避免重复注入；
没有 `t3_thread_read` 类工具时覆盖说明无意义；`UsageInfo` 不是 agent 侧权威计数）。

审核中修正了两处：

1. **`select_history` 重复扣预算**：优先级提名（最后 user / 最后 assistant / 第一条 user）
   会和「从新往旧」的扫描重叠，原实现没有 `selected` 判重，同一条消息被扣两次预算，
   会把本该留下的中间消息挤掉。已按 t3code `selectHistory` 的 `selected.has(index)`
   加判重，并补了回归测试（6 测试）。
2. **prompt 组合重复用户文本**：`build_handoff` 产出的文本末尾已含
   `User message:\n<当前输入>`，原 §3 的阶段 B 又追加了一次。已明确：`handoff` 就是
   本次 prompt 全文，对齐 t3code `composePrompt` 的 `${context}\n\nUser message:\n${userText}`。

另有一条新增风险（§5.5）：切换时若线程正在跑回合，必须先 cancel 再关旧 session。

阶段 A 提交时仍带 `dead_code` 警告（模块还没被接上），阶段 B 接线后消失。
