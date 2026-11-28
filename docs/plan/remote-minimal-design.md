# 远程访问最小版设计

> 日期：2026-11-29
> 前置判断见 [`remote-access-staging.md`](remote-access-staging.md)：先做「另一个客户端连桌面端」。
> 本文只做设计，不写实现。GUI 会话还在研究 iced，等其稳定再落地。

## 1. 目标与非目标

### 目标

人在外面（手机 / 另一台笔记本）能连回**桌上那台正在跑 agent 的电脑**：

- 看到桌面端已有的会话列表与条目
- 发新 prompt，看到 agent 的流式输出
- 回应权限 / elicitation 请求
- 取消当前回合

### 非目标（最小版不做）

- 多设备集中管理（阶段 B）
- 公网可达 / T3 Connect 那种 relay+tunnel
- 在远端启动新的 agent 进程
- 离线消息队列、推送通知

## 2. 形态

```text
远端客户端（手机 / 另一台电脑）
    │  WebSocket（LAN 或 Tailscale 直连）
    │  配对码认证
    ▼
aacode-desktop（host，桌上那台，长期运行）
    │  ACP（进程内 acp_client）
    ▼
外部 agent（opencode acp / 其它 ACP server）
```

关键判断：**远端客户端连的是桌面端，不是直接连 agent**。

- 桌面端已经持有会话状态（ThreadEntry、权限、elicitation）
- 远端只是「第二个视图」，所有 agent 交互仍由桌面端的 `acp_client` 统一处理
- 这样两端看到的东西天然一致，不需要两套协议适配

## 3. 组件

### 3.1 host server（跑在桌面端进程内）

- 监听地址：`127.0.0.1` 默认；`--lan` 时监听 LAN/Tailscale 地址
- 传输：WebSocket（双向流式，需要推送 entry）
- 端口：固定或配置（如 3773，对齐 t3code 默认）
- 生命周期：桌面端启动时开，关闭时停。**桌面端关掉 = 远端断连**（最小版接受这个限制）

### 3.2 配对与认证

- host 首次启动生成一个配对码（6 位短码，如 `K7QM-2XFD` 的简化版）
- 桌面端显示二维码 / 短码
- 远端客户端输入短码建立连接
- 连接后发一个 token，后续请求带 token
- 最小版不做设备审批 / 撤销（t3code 有，属于后续）

**安全边界**：LAN/Tailscale 本身是私有网络；配对码是第二道门。不暴露到公网。

### 3.3 协议（host ↔ 远端客户端）

不要复用 ACP——ACP 是 client↔agent 的协议，这里需要的是 client↔host 的「UI 同步协议」。
最小消息类型：

| 方向 | 消息 | 载荷 |
|---|---|---|
| 远端 → host | `session.list` | — |
| host → 远端 | `session.listed` | session id / title / 状态 |
| 远端 → host | `session.prompt` | session id + prompt 文本 |
| host → 远端 | `entry.append` | session id + `ThreadEntry` |
| host → 远端 | `permission.request` | session id + `PermissionPrompt` |
| 远端 → host | `permission.decision` | session id + `PermissionDecision` |
| host → 远端 | `elicitation.request` | session id + `ElicitationPrompt` |
| 远端 → host | `elicitation.decision` | session id + `ElicitationDecision` |
| 远端 → host | `session.cancel` | session id |

`ThreadEntry` / `PermissionPrompt` / `ElicitationPrompt` **直接复用 `acp_client` 的领域类型**——
这正是「领域层只认 v2、边界做适配」的红利：远端看到的东西和本地 UI 一模一样。

### 3.4 远端客户端

最小版先做 **CLI**（复用 `aacode-cli` 的交互逻辑），不做手机 app：

```bash
aacode-cli remote --host 192.168.1.10:3773 --code K7QM2
# 进入 REPL，体验与本地 acp 模式一致
```

这样最小版能验证完整链路，不依赖 GUI 客户端先做完。

## 4. 数据流

```text
远端 REPL 输入 prompt
    → WebSocket session.prompt
    → host 的 acp_client 发 ACP session/prompt
    → agent 推 session/update
    → acp_client 投影成 ThreadEntry
    → host 广播 entry.append 给本地 UI + 所有远端客户端
```

权限 / elicitation 同理：agent 的请求经 `acp_client` 的 channel 到 host，host 广播给所有客户端，
第一个回 sent decision 的生效（最小版不做仲裁，谁先回算谁）。

## 5. 与 GUI 会话的分工

- GUI 会话继续做 iced 骨架与本地 ACP 接入
- 本文只固定**远程最小版的边界与协议形状**
- host server 放在独立 crate（如 `packages/remote_host`），依赖 `acp_client`，
  不依赖 iced——桌面 CLI / 远端 CLI 都能用

## 6. 开放问题（设计阶段不决定）

- 桌面端关闭时，会话是否继续在后台跑？（t3code 用 background service；最小版不做）
- 多远端客户端并发发 prompt 怎么仲裁？
- 配对码有效期 / 重连 token 过期
- WebSocket 断线重放：远端错过 entry 怎么补？

## 7. 与其他文档的分工

| 文档 | 回答的问题 |
|---|---|
| 本文 | 远程最小版的组件、协议、数据流 |
| [`remote-access-staging.md`](remote-access-staging.md) | 为什么先做这个 |
| [`acp-cli-usage.md`](acp-cli-usage.md) | aacode-cli 用法 |
| [`acp-interop-notes.md`](../compare/acp-interop-notes.md) | ACP 协议踩坑 |
| `t3code:docs/user/remote-access.md` | t3code 远程访问事实 |
