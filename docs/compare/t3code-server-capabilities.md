# t3code server 的能力清单与 ACP 适配原则

> 本地源码：`/home/aa/repos/ade_ls/learn_ls/t3code`
> 依据：`docs/internals/01_architecture.md`、`03_providers.md`、`05_remote.md`
> 日期：2026-11-29

## 1. server 拥有全部能力，客户端只是视图

t3code 的架构原则：**执行留在拥有 workspace 的环境（server）里**。
web / desktop / mobile 只是带认证的 RPC 客户端；desktop 虽然 bundle 了一个 server，
但 renderer 和其它客户端走同一条边界。

对我们的含义：**server（aacode-server）先做全能力，GUI 只是调用方**。
不要把能力做进 GUI 里再想着同步给 server。

## 2. server 的能力清单（从架构文档提炼）

### 会话与回合
- **steering**：回合进行中把新输入插进下一次模型调用
- **follow-up**：当前 run 结束后启动新 run
- **fork / rollback**：基于 checkpoint 分叉或回退；回退前必须确认 provider 能回退对话，否则**先拒绝、不碰文件系统**
- **checkpoint / 持久化投影**：事件溯源 + 投影；turn 结束与 follow-up 结算是两个里程碑
- **subagent**：后台任务、子 agent、provider 发起的续跑，按 subagent 路由（不是按 active run）
- **终止结算**：每个 terminal 路径（完成 / Stop / provider 错误 / 进程退出）都要 settle 未闭合的 tool call、subagent、pending request

### 权限与能力声明
- **只声明 provider 真正支持的能力**：不支持的 fork / rollback / steering / subagent 必须关掉，让 orchestration 优雅降级
- **不伪造权限模式**：只暴露 provider 原生强制的模式，不用自动回答 approval 来假装
- 每个请求都必须能被拒绝；permission / question 的 option id 原样透传
- plan mode 只在能产生 proposed-plan 卡片时才显示

### 连接与远程
- 一个环境一个连接 owner（supervisor），重试/重连只有它做
- 路由（direct / Tailscale / SSH / T3 Connect）只是到达方式，执行模型不变
- 配对码 / 凭证只在验证过对端后发送

### 启动与健康
- 健康检查必须是被动的：不能为了探测就开 session、起 MCP、触发登录
- 模型选项可能延迟 advertise（lazy config advertisement）：等它 advertise 再应用，跳过后备里没有的项
- `"Default"` 是哨兵不是模型 id，不能发给 provider
- 取消在 provider 注册 prompt 之前可能被忽略或卡住 session（Early Stop）——门控在 turn-started 信号上
- 配额 / 限流错误归类为 `usage_limit`，不是普通失败
- 符号链接 workspace（macOS `/tmp`）要测：provider 比较规范路径时 cwd 处理不一致会炸

## 3. ACP 适配原则（关键）

t3code 明确区分**通用 ACP adapter**和**一方专用 flavor**：

> 非一方 agent 走通用 ACP adapter，**严格遵循规范**——共享 adapter 里不加 agent-id 检查、
> vendor 扩展、driver 特判。上游 agent 偏离规范时，让 orchestration 通过 capabilities 降级，
> 而不是在 adapter 里 special-case。缺失的可移植能力应该上游到 ACP。
> 专用 flavor 只留给需要规范外行为的一方 driver。

用户提到的「针对特定 agent 写导致丢失能力」正是这里的问题：一旦按某个 agent 写死分支，
能力就被那个 agent 的实现限制了；而严格按 ACP + 能力降级，能保住规范定义的能力。

**具体证据（2026-11-29 核实）**：

- 通用 ACP adapter（`packages/provider-acp/src/server/adapter.ts:605`）完整定义了原生 steering：
  `steering.send` 把消息排进正在跑的 turn，另有 `steersWithPrompt`（再发一个 `session/prompt`
  让 agent 结束当前 prompt 并在新 prompt 下继续 turn）
- opencode 专用 adapter（`packages/provider-opencode`）走的是 opencode 原生 `steerTurn` API
  （`adapter.test.ts:523` "keeps queued steers behind a cold catalog lookup..."），
  **不是** ACP 的 steering 路径

也就是说 opencode 的 ACP server 本身能表达的 steering 能力，被 t3code 的专用 adapter 绕开了。
这不是 ACP 能力不足，是专用适配器自己把自己限制住了。我们的方向——严格 ACP、不给特定 agent
写分支——正好避开这个坑。

## 4. 对我们的决定

- **只把 ACP 做好**：通用 ACP client（`acp_client`）严格按协议，v1/v2 都通过能力/版本降级，不给具体 agent 写特例
- **server 先做全能力**：会话列表、新建、prompt、权限、elicitation、取消已做；后续按上面清单补 steering / follow-up / checkpoint / subagent
- **GUI 只调用 server**：桌面端接进来时复用 client↔server 协议，不在 GUI 里实现 agent 逻辑

## 5. 与其他文档的分工

| 文档 | 回答的问题 |
|---|---|
| 本文 | t3code server 有哪些能力、ACP 适配原则 |
| [`remote-minimal-design.md`](../plan/remote-minimal-design.md) | aacode-server 最小版设计 |
| [`acp-interop-notes.md`](acp-interop-notes.md) | 我们做 ACP client 的踩坑 |
| `t3code:docs/internals/03_providers.md` | 原文 |
