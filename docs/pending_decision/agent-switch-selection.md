# 跨 agent 模型选择（草稿 / 建线程）的交互语义

> 状态：pending（当前代码按「草稿 + 发送时建线程」走；两栏选择器与收藏已落地，
> 下列 1–5 仍未定案）
> 日期：2026-12-02
> 关联：[`../plan/agent-switch-handoff.md`](../plan/agent-switch-handoff.md) 阶段 C、
> [`../compare/communication-architecture-and-default-model.md`](../compare/communication-architecture-and-default-model.md) §3.4

## 背景

模型菜单按 agent 分组后，其它 agent 的模型项也可点。ACP 的 `session/resume` 只能
恢复同一 agent 的会话，跨 agent 没有协议级延续手段，所以「选别的 agent 的模型」实际是
**用 handoff 新建一条线程**。围绕这一步的交互语义尚未定案。

## 已核实的事实（t3code）

- 跨 provider 的选择只写 **composer draft**（`useComposerDraftStore`：`activeProvider`、
  `modelSelectionByProvider`、`modelSelectionExplicit`），选中不发请求；
  `useApplyThreadModelPick` 在 `pick.instanceId !== thread.modelSelection.instanceId`
  时直接 return，注释写明「that pick still waits for a sent message」。
- 同 provider 的选择会立即发 `setModelSelection`，但该命令只是
  `updateThreadMetadata`（写线程元数据），不调用 provider 的模型接口；侧边栏显示的是
  runtime 的 provider 模型，所以发送前看不出变化。
- 模型的「收藏」存在 **server settings**（`ServerSettings.favorites`，条目为
  `{ provider, model }`），并随环境下发。

## 当前实现（未定案）

- 选择只存客户端：acp_ui 面板里的 `pending_agent`（跨 agent）/ `pending_model`（同 agent）；
  选中不通知 server。
- 发送时：同 agent → `Prompt.model` 随消息提交；跨 agent → `ThreadContinue` 新建线程，
  `ThreadCreated` 后补发 `Prompt`。
- 草稿的键是「面板（线程）」；面板被关闭/重建后草稿丢失。

## 未定问题

1. **草稿存在哪一层**：acp_ui 面板（现状，UI 私有）还是 client_runtime 的按线程草稿
   store（可跨视图共享、可持久化）？t3code 是后者，且 key 是 composer target。
2. **选中后的可见反馈**：输入框旁是否明确标注「将在新线程中继续」、是否允许一键取消草稿。
3. **切换线程后的草稿保留**：回到原线程是否恢复那条未发送的跨 agent 选择。
4. **失败/取消的回滚**：`ThreadContinue` 失败时，已从编辑器取走的文本与草稿选择如何恢复。
5. **同 agent 的提交时机**：立即 `ConfigOptionSet`（Zed 式）/ 随 `Prompt.model` 提交
   （当前实现）/ 只写线程元数据、下回合生效（t3code 式）。
6. **与收藏、分组选择器的关系**：选择器已按 t3code 做成两栏（收藏 + provider 分组），
   收藏写回 server settings（`FavoriteModelsSet`）；但「跨 agent 选择后、发送前」的
   可见反馈（是否显示交接提示、旁注）仍待定，见问题 2。

## 何时重新评估

- 模型选择器的交互细节（问题 2 / 3 / 4）需要对照 t3code ComposerModelControl 时；
- 需要多客户端同步「未发送的选择」时（此时应移到共享 state / server settings）；
- 需要在发送前展示交接预览（父线程历史摘要）时。
