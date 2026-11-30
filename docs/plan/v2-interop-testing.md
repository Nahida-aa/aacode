# 用假 ACP agent 实测 v2-only 路径

## 为什么需要

opencode 只支持 ACP v1，无法验证 subagent 路由 / fork / v2 resume / 能力声明。
`packages/apps/fake-agent` 是一个真正的 stdio ACP v2 agent——不是写死剧本，而是用
SDK 实现协议，用命令行开关控制它声明的能力和发出的交互。

## 用法

```bash
cargo build -p aacode-fake-agent
cargo run -p aacode-server -- up --port=18930
```

> **待实现**：上面这条只补了 `up` 子命令，旧的「server 直接收 agent 路径参数」早已不支持。
> 要按现在的方式重跑，需要先在 `settings.jsonc` 的 `agent_provider_instances` 里登记
> fake agent（`command` = 二进制路径，`args` = 下表的开关），再启动 server。
> 重跑后把新的命令与结论补回本节。

开关：

| 开关 | 作用 |
|---|---|
| `--fork` | 声明 `session.fork` 能力并实现 `session/fork` |
| `--subagent` | prompt 时发 `SubagentUpdate` + 带 child session id 的消息 |
| `--permission` | prompt 时发 `session/request_permission` 并等决策 |
| `--preload=N` | 预置 N 个会话，供 `session/list` 导入路径查询 |

## 实测结论（2026-11-29）

| 路径 | 结果 |
|---|---|
| 能力探测 `/capabilities` | v2、`fork=支持`（从 initialize 声明读取，不写死） |
| v2 `/new` + prompt | 正常 |
| subagent 路由 | child session 的内容进 `[subagent parent -> child]`，不混进父会话 entry |
| 权限请求 | server 转发给客户端；远端 CLI 默认选 Allow，回合继续 |
| fork | `/fork <agent> <内部 id>` → server 解析成 agent id → v2 `session/fork` 成功 |
| 导入 + v2 resume | 导入的归档会话 `/use` 后发 prompt，走 `session/resume` 正常 |
| session/list | v2 agent 走 v2 路径（v1 优先会报 Unsupported protocol version） |

## 过程中修掉的 bug

1. `discovery` 先试 v1，v2-only agent 报 `Unsupported protocol version` 时没有回退
   → 改成先试 v2，仅 v1-only 报错时回退 v1。
2. `session_loop` 没设置 `own_session_id`，所有 update 都当成父会话 → subagent 内容混入。
3. `other_rx` 的转发 task 在之前的重构中丢失 → 补回，并补 `own_session_id` 未就绪时
   按本会话处理的逻辑（initialize / resume 期间的重放不会误判成 subagent）。
4. `/fork` 收的是内部 id，ACP 需要 agent id → server 记 `agent_session_id` 并解析。
5. SDK 禁止在 incoming handler 内 await `send_request`（死锁）→ 假 agent 把权限请求
   放到独立 task，prompt 先应答。
6. 远端 CLI 收到 permission / elicitation 时只打印不回答，agent 会永远等 → 现在明确回答
   （权限选 Allow* 或取消，elicitation 拒绝）。
