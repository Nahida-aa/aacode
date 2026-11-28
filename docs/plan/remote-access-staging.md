# 远程访问：分阶段与优先级

> 决定日期：2026-11-29
> 性质：产品判断。事实部分见 [`../compare/herdr-app.md`](../compare/herdr-app.md)
> 与 [`../compare/acp-client.md`](../compare/acp-client.md)。

## 1. 两种远程能力，不是一回事

| | 阶段 A：另一个客户端连桌面端 | 阶段 B：一个客户端连多个设备 |
|---|---|---|
| 解决的问题 | 人不可能一直坐在电脑旁：离开工位后继续用电脑上的 agent | 一个客户端集中操作多台机器上的 agent |
| 典型设备 | 手机 / 另一台电脑 / 浏览器 连回家里那台主机 | 一个界面里切换家里 / 公司 / VPS |
| 紧迫度 | **高** | 低，后续需求 |
| 前提 | 桌面端要能把会话/agent 开放给外部客户端 | 先要有阶段 A 的连接与认证机制 |

**判断：先做 A，B 是更后续的事。** A 解决的是「人离开电脑」——这是高频刚需；
B 解决的是「多机集中管理」——有价值但不急，而且依赖 A 已经跑通的连接与认证。

## 2. t3code 的做法（事实）

t3code 两种都做，并且确实把同类能力放在一个体系里：

- `t3 up` / T3 Connect：让本机环境对其他设备可达，可走 T3 Connect（账号 + 隧道）、
  局域网/Tailscale，或两者
- 设备配对：`t3 pair` 出二维码/配对 URL；支持新设备审批（6 位码）、撤销、过期
- 同一账号下多台机器：`Link another environment`、`T3 Chat` 管理
- 远程环境里也能 `Connect an outside agent`
- 桌面 app 可作为 `Remote Only` 客户端运行

关键事实：它的「另一个设备连回来」（remote-access）和「多环境管理」是**同一套
连接/认证机制的两种用法**，所以 B 的实现成本在 A 之上很低——但 A 仍然是前提。

## 3. aacode 的路径

阶段 A（先做）：

```text
手机/另一个客户端  ── 认证/配对 ──>  aacode 桌面端（host）
                                      ↓ ACP
                                    外部 agent
```

- 桌面端作为 host，把会话/agent 状态开放给远端客户端
- 连接与认证先做最小版本（配对码 + 本地网络/Tailscale 之类）
- 远端客户端复用 `acp_client` 的协议层

阶段 B（后续）：

- 一个客户端管理多台 host
- 环境列表、切换、统一认证
- 复用阶段 A 的连接机制，不重做

## 4. 与 GUI 的关系

GUI 当前在 fork 会话中研究 iced，还没开始接 ACP。本文件只固定**远程功能的优先级判断**，
不涉及实现。等 GUI 稳定后再决定 A 的形态。

## 5. 与其他文档的分工

| 文档 | 回答的问题 |
|---|---|
| 本文 | 远程功能的分阶段与优先级判断 |
| [`acp-client-positioning.md`](acp-client-positioning.md) | aacode 是纯 ACP 客户端的定位 |
| [`../compare/herdr-app.md`](../compare/herdr-app.md) | herdr-app 的远程/多机形态（参考） |
| `t3code:docs/user/remote-access.md` | t3code 远程访问的完整事实 |
