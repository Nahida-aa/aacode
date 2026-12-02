# 跨 agent 切换与上下文交接（handoff）实施计划

> 日期：2026-12-02
> 状态：**待审核（第二轮）**——§2.1/§4.1 已按「run/attempt 有等价物」修正；
> **阶段 B/C 改为「新线程 + 交接」（原线程不动）**，§4.5 随之消解；
> §7 是第一轮审核记录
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

- 线程 = `ThreadMetadata`（meta，持久化）+ 本地 `ThreadEntry` 列表（append-only）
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
| `create_with_handoff` | 本计划：新线程 + handoff | 跨 agent：原线程不动，新线程继续 |
| `restart_and_resume` | 不需要（同一 agent 的 resume 已有） | 我们的 resume 在重连/导入时用 |
| Handoff 持久化记录 | **简化：一次性 pending（父线程 id）** | 见 §4.1 |
| `alreadyDeliveredItemIds` | **简化：一次性消费即清** | 见 §4.2 |
| `handoffBudget` + `selectHistory` + `renderHistory` | 照搬核心算法 | 已写于 `server/src/handoff.rs`（6 测试） |

---

### 2.3 父线程（`parent`）：普通 fork 与 handoff

t3code 的记录方式（核实过）：

- `lineage: { parentThreadId, relationshipToParent: "fork" | "subagent", rootThreadId, sideChat?, workflowStep? }`——持久化的父链接（`orchestrationV2.ts:233-240`）。
- `forkedFrom: null | { type: "run", threadId, runId } | { type: "node", nodeId } | { type: "provider_thread", … }`——记录从父线程的**哪个点**分叉（`orchestrationV2.ts:568-578`）。
- fork 的标题是 `${source.title} fork`，`activeProviderThreadId` 置空（`ThreadForkService.ts:118-129`）；另有一条 `ContextTransfer { type: "fork", sourceThreadId, targetThreadId, sourcePoint }` 记录（`:152-157`）。
- **普通 fork 天生同 provider**（native `session/fork`），不换 agent；t3code 的跨 provider 切换发生在同一个 app thread 内部的 providerThread 上，不走 fork。

我们的对应设计（比 t3code 少一层）：

```rust
/// 父线程：本线程从哪个线程分出来，以及分法。
/// 命名对齐 t3code 的 `parentThreadId` + `relationshipToParent`；
/// 不用 `origin`（仓库里已被 git 远端语义占用）。
pub struct ParentThread {
    pub thread_id: String,
    pub relation: ThreadRelation, // Fork | Handoff
}
```

- `ThreadMetadata.parent: Option<ParentThread>`（wire）+ `StoredThread.parent`（落盘，serde default）。
- `create_fork` 记 `Fork`；`create_continued` 记 `Handoff`。
- 标题：fork 用 `{父标题} fork`（**现在实现错用了 agent 的 session id**，顺手修正）；
  handoff 用 `{父标题} → {agent}`。
- 不引入 `forkedFrom` 的「源点」（我们没有 run 实体）和 `ContextTransfer` 记录；
  `root_thread_id` 暂不加（需要时沿 `parent` 链推）。
- 用途：UI 来源标记；链式交接去重（`parent.relation == Handoff` 时可跳过父线程的首条交接）。

---

## 3. 实施步骤

### 阶段 A：handoff 算法（已提交 abb9c85）

`packages/apps/server/src/handoff.rs`：
- `historical_messages(entries)`：从 `ThreadEntry` 提取 UserText / Assistant 文本
  （工具调用、状态、用量、压缩标记不带——t3code 也不带）
- `estimate_text_tokens` = `ceil(bytes / 4)`；cap 默认 16k token / 64KB
- `select_history`：优先级 最后 user → 最后 assistant → 第一 user → 从新往旧，按字节预算
- `render_history` + `build_context(entries, cap)`：渲染交接上下文（**不含用户文本**）；
  `compose_prompt(context, user_text)` 在发 prompt 时才拼上 `User message:\n<当前输入>`
- 7 个单元测试（提取、优先级、渲染、无历史、token 估算、选中判重、prompt 拼装）

### 阶段 B：server 侧「新线程 + 交接」（原线程不动）——**已实现**

> 方案调整（作者提议，2026-12-02）：不再「同线程换 agent」，改为**选中别的 agent 的模型时
> 自动用 handoff 建一个新线程并切过去，原线程原样保留**。这消掉了 §4.5 的恢复问题，
> 也消掉了「关旧 session / 清 agent_session_id / 正在跑回合要 cancel」三个坑。

1. `contracts`：新增 `ClientMethod::ThreadContinue { parent_thread_id, agent, model }`
   + Request 类型；应答复用 `ThreadCreated`。`project_id` / `cwd` 由 server 从父线程复制，
   客户端不传。
2. `handoff.rs`：把 `build_handoff(entries, user_text, cap)` 拆成
   `build_context(entries, cap) -> Option<String>`（**只含历史，不含用户文本**）。
   原因：建线程时还不知道用户的下一句话，用户文本在第一次 prompt 时才拼上
   （对齐 t3code `composePrompt`：`${context}\n\nUser message:\n${userText}`）。
3. `thread_store.rs`：
   - 加 `pending_handoffs: Mutex<HashMap<String, String>>`（新线程 id → **父线程 id**）；
     `ThreadClose` 时清掉
   - `create_continued(parent_id, agent, model)`：
     - 校验 agent 可用（`agents.spec`）
     - 读父线程 summary，复制 `project_id` / `cwd`；标题沿用父标题并加 agent 后缀（可调）
     - `create(agent, project_id, cwd, model)` 建**惰性**线程（不立刻起 agent 进程），
       并记 `parent = { thread_id: 父线程 id, relation: Handoff }`
     - 只登记 `pending = 父线程 id`，**不读父线程条目**；持久化 + 发布壳；
       **父线程的 meta / session / 条目一律不动**
   - `prompt` 路径（`ws.rs` 的 `ClientMethod::Prompt`）：若该线程有 pending，
     `handle(parent_id).await` 确保父会话已打开（订阅本身就会打开，见 `ws.rs:814`），
     再 `snapshot(parent_id)` 取历史 → `build_context(cap)`，拼成
     `text = format!("{context}\n\nUser message:\n{user_text}")`，消费即清，然后走正常
     `SessionInput`。父历史为空（从未聊过 / 打不开）就不注入
     —— **时机对齐 t3code**：交接在接手的那一回合开始时构建，只覆盖已结束的回合
4. `ws.rs`：分发 `ThreadContinue`
5. server 测试：新线程记 `parent = Handoff` 且惰性、父线程元数据不变、pending 只消费一次、
   fork 记 `parent = Fork` 且标题用父标题（`continue_records…` / `fork_records…` /
   `pending_context_is_lazy_consumed_once…`）

### 阶段 C：客户端接线——**已实现**

1. `acp_ui`：跨 agent 的模型项不再 disabled，改为可点并标明「在新线程中继续」；
   `SelectModel` 携带 agent，让宿主区分「同 agent 草稿」和「跨 agent 草稿」
2. **模型选择一律是客户端草稿**（仅存于面板，选中不通知 server）：
   同 agent 记 `pending_model`，跨 agent 记 `pending_agent`；只更新模型显示。
   对齐 t3code 把 provider 选择写进 composer draft 的做法
3. `desktop` 发送路径：同 agent → `Prompt` 携带 `model`（协议 v7 新增字段），
   server 在会话循环里先应用 config option 再发 prompt；跨 agent → 发 `ThreadContinue`
   （携带草稿里的 agent/model），暂存本条用户文本，收到 `ThreadCreated` 后
   订阅、切到新线程并补发 `Prompt`（原线程保持原位、仍在侧边栏）
4. 测试：同/跨 agent 选中均不发请求；发送才提交 `Prompt.model` / `ThreadContinue`；
   `ThreadCreated` 后补发 `Prompt`
5. 来源标记：按 `ThreadMetadata.parent` 显示「fork of X」/「handoff from X」；
   父线程不在列表里就不显示

---

## 4. 待审核的简化（关键决策点）

> 以下是我**有意不做** t3code 那套系统的地方，请审核者确认是否接受。

### 4.1 不做持久化 handoff 记录，只留一次性 pending 文本

**t3code**：handoff 是持久化实体，追踪覆盖哪些 run、投递状态、可重试。
**提案**：`pending_handoffs: HashMap<new_thread_id, parent_thread_id>`，首次 prompt 时
现读父线程历史渲染、取出即删（时机对齐 t3code：交接在下一回合开始时构建）。

理由：我们没有显式持久化的 run/attempt 实体，切换触发点唯一（用户点菜单），一次消费就够。
风险：如果客户端发了 `ThreadContinue` 但崩溃、没发 prompt，pending 会留着——
下次任意 prompt 会带上当时的旧历史（语义正确，只是时机延后）。可接受。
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

### 4.5（第二轮新增，**已由「新线程」方案消解**）切换前后的历史在 UI 上怎么续接

> 结论更新：阶段 B 改成「跨 agent 时新建线程、原线程原样保留」后，本节的问题消失——
> 切回旧 agent 就是切回旧线程，旧线程的 session id / 条目都没被动过；不需要 per-agent
> session id，也不需要持久化条目。下面保留原分析，用来解释「为什么不能同线程换 agent」。

**如果**坚持同线程换 agent，事实是：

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

**建议（已被阶段 B 采纳）**：改为「新线程 + 交接」——原线程完全不动，新线程继承
project / cwd 和交接文本。上面三个选项里 2、3 都不再需要。

---

## 5. 风险与边界

1. **handoff 是文本注入，不是协议能力**：新 agent 看到的是"另一个 agent 说过的话"，
   可能与它自己的工具/推理状态不兼容（t3code 也承认 "native tool/reasoning state are not replayed"）。
2. **工具调用历史不带**：交接里只有 UserText / Assistant 文本，工具结果丢失——
   这是有意的（对齐 t3code），但要让用户知道"新 agent 不记得工具做了什么"。
3. **原线程不受影响**：跨 agent 改成新建线程后，旧线程的 agent / session id / 条目都不动，
   切回旧 agent 就是切回旧线程（§4.5 的问题消失）。
4. **并发**：交接在首次 prompt 时读取父线程条目，可能撞上父线程同时写入；
   `take_pending_context` 里先 `handle(parent)` 再 `snapshot`，取到的是那一刻的快照。
5. **父线程仍在跑回合**：若用户在新线程首条 prompt 时父线程还没跑完，快照会缺当前回合
   尾部。可接受——交接是尽力而为；t3code 靠「切换消息排队到回合后」消除这个窗口，
   我们不排队、不碰原线程，只把构建时机推迟到首条 prompt，已把窗口缩到最小。
6. **链式交接会重复**：A→B→C 时，B 的条目里第一条 user 文本就是 A 的交接块，C 的交接会
   再把它带上。预算选择是「新的优先」，旧块会被先挤掉，所以不会无限膨胀；有了 §2.3 的
   `parent.relation == Handoff`，后续可以据此跳过父线程的首条交接。
7. **`parent` 指向的线程可能被关闭**：只做展示用，父线程不在列表里就不显示来源标记。

---

## 6. 待办清单

- [x] 审核 §4 的四项简化
- [x] 审核后提交阶段 A 代码（handoff.rs + main.rs 注册）
- [x] 阶段 A 补充：`build_handoff` 拆成 `build_context`（历史与用户文本分离）+ `compose_prompt`
- [x] 阶段 B：contracts `ThreadContinue` + `ParentThread` + `create_continued` + prompt 注入 + server 测试
- [x] 阶段 B 附带：fork 记录 `parent` 并把标题从 agent session id 改成父标题
- [x] 阶段 C：acp_ui 跨 agent 项可点并标明「新线程继续」+ desktop 接线 + 测试
- [x] 阶段 C 修正：模型选择一律为客户端草稿——同 agent 随 `Prompt.model` 提交，
      跨 agent 在发送时 `ThreadContinue` 建线程并补发 `Prompt`
- [x] 来源标记：侧边栏按 `ThreadMetadata.parent` 显示 fork / handoff
- [x] 更新 `docs/compare/communication-architecture-and-default-model.md` 的对应段落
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
