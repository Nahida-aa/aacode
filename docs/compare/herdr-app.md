# herdr-app：终端看板，不是 ACP host

> 本地源码：`/home/aa/repos/ade_ls/learn_ls/herdr-app`（54M，commit `4eec498`）
> 调研日期：2026-11-29
> 性质：事实记录。只写它是什么、与 aacode 的关系、可借鉴点。

## 1. 它是什么

herdr-app 是 **herdr-core（`hc`）的 GPUI 桌面前端**：

```text
herdr-app（窗口 / 布局 / 渲染）
    ↓ hc connect
herdr-core / hc（终端与 agent 运行时）
```

- 窗口模型：`Space` → `Tab` → `Pane`，窗格放终端或 mod 面板
- `hc connect` 是自定义协议：channel 0 走 JSON-RPC，其余 channel 走终端字节流（`src/hc.rs`）
- 窗口关闭后终端和 agent 继续运行；重启/崩溃后恢复窗格（`README.md`）

## 2. agent 状态来自 OSC 7501，不是 ACP

agent 通过终端转义序列 **OSC 7501** 上报状态（`app` / `word` / turn）。
`src/model.rs:65` 的 `Agent` 结构只有：

| 字段 | 含义 |
|---|---|
| `word` | `working` / `idle` / `done` / `blocked` / `error` |
| `app` | agent 名字，如 `"claude-code"` |
| `seen` | 用户是否看过它最近一次停止工作 |
| `turn` | core 的回合计数 |
| `seen_turn` | 最后一次被查看的回合（跨客户端共享） |
| `seq` / `since` | 状态变化序号与时间 |

这是**状态看板**，不是会话内容。herdr-app 不解析 agent 的消息历史，也不发 prompt。

## 3. mods：JS 扩展 UI

`~/.config/herdr-app/mods` 下的 JavaScript 小程序（跑在 gpui-shell 里）绘制面板、菜单、对话框。
`AGENTS.md` 明确要求 app core 保持很小：新增能力先检查「mod 能不能做」。

## 4. 与 aacode 的关系

| 维度 | herdr-app | aacode |
|---|---|---|
| 协议 | 自定义 JSON-RPC + OSC 7501 | **ACP v1 / v2** |
| agent 接入 | 任意终端程序，靠 OSC 7501 报告状态 | ACP server，通过 `session/update` |
| 会话内容 | 不解析 | `acp_client` 投影成 `ThreadEntry` |
| 运行时 | herdr-core 独立进程 | `acp_client` 会话库（进程内） |
| 多机 | SSH 到远端 core | 暂不支持 |

**协议层无可借鉴**——herdr 不是 ACP host。

## 5. 可借鉴的两点

1. **窗口与运行时分离**：herdr-app 只显示，core 长期运行。对应 aacode「GUI 前端 + `acp_client` 会话运行时」的分层（`acp_client` 不依赖 iced，已经是这样）。
2. **agent 状态四元组**：`word / seen / turn / since` 很适合 GUI 的 agent 列表——显示 working / blocked / done / idle，并标记「最后一次查看的回合」。等 GUI 做 agent 列表时参考 `src/model.rs:65`。

## 6. 不借鉴的

- mods（JS 扩展平台）：aacode 先做好 ACP 体验，不是扩展平台
- 远程 core / SSH：herdr 特有场景
- OSC 7501：我们是 ACP，状态来自 `session/update` 的 `StateUpdate`

## 7. 与其他文档的分工

| 文档 | 回答的问题 |
|---|---|
| 本文 | herdr-app 是什么、与 ACP 的关系、可借鉴点 |
| [`acp-client.md`](acp-client.md) | ACP 官网收录的客户端清单 |
| [`acp-interop-notes.md`](acp-interop-notes.md) | ACP 互操作踩坑 |
| [`../zed/thread-session-lifecycle.md`](../../../../lib_ls/aa-ai/docs/zed/thread-session-lifecycle.md) | Zed `Thread` 完整链路（更贴近 aacode 的目标） |
