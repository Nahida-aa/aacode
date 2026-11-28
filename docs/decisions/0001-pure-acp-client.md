# 0001. aacode 只做 ACP 客户端

> 状态：accepted
> 日期：2026-11-29
> 关联：[`../plan/acp-client-positioning.md`](../plan/acp-client-positioning.md)、
> [`../advanced/session-recovery-discoverability.md`](../advanced/session-recovery-discoverability.md)

## 背景与问题

aacode 要同时提供 CLI 和桌面端两个前端，并且有一个自研 agent（`aa-agent-cli`，独立项目）。
问题：客户端是否应该内嵌自研 agent、是否为它开后门、是否让 UI 直接读 agent 内部消息结构？

约束：

- 客户端体验（thread 列表、permission / elicitation、transport、取消、恢复）要独立演进，
  不能被自研 agent 的成熟度阻塞；
- 协议边界要"被迫真实"——缺什么能力立刻暴露，不能靠内部特权绕过；
- 用户从 registry / 命令自由选 agent，客户端不能"既是宿主又偷偷塞自己的 agent"。

## 当时的想法（选项）

1. **客户端内嵌自研 agent，UI 直接读内部消息结构**
   - 最省集成工作；但协议边界是假的，UI 和 agent 强耦合，换 agent 要重写。
2. **客户端只认 ACP，自研 agent 以普通 ACP server 身份接入**
   - 前期多一层协议翻译；但两端独立演进、信任模型干净、所有 agent 地位相同。

反例证据：T3 Code 的 OpenCode 专用 provider 走**私有 SDK**（`@opencode-ai/sdk`）而非 ACP，
结果"因为走了私有集成，ACP 能力消失"——用户本地 thread 丢了之后没有任何 UI 路径能从
OpenCode 侧恢复会话（`../advanced/session-recovery-discoverability.md §1.1`，源码
`packages/provider-opencode/src/server/adapter.ts:3692`、`AcpRegistrySessions.ts:138-143`）。
这正是选项 1 的后果。

## 验证

- ACP 协议文档：`agentclientprotocol.com/protocol/v1/session-list.md` /
  `session-setup.md` / `session-delete.md` —— list/load/resume/close/delete 都是标准能力，
  客户端不需要 agent 内部结构；
- Zed：外部 ACP agent 走 `AgentSessionList` / `AcpThread::Connection` trait
  （`crates/acp_thread/src/connection.rs:129-201,597-623`），与原生 agent 分开；
- OpenCode：`opencode acp` 在 initialize 里声明完整能力
  （`packages/cli/src/acp/service.ts:135-141`），说明纯 ACP 路径不损失能力。

## 决策

**aacode 只做 ACP 客户端（ACP host）。它不包含、不内嵌、不特判任何自研 agent。**

规则 / 不变量：

1. UI 和 CLI 只看 ACP 协议条目（`session/update` 投影出的 entries），
   没有后门读任何 agent 的内部消息结构；
2. `aa-agent-cli` 跟 `rig acp` / `claude --acp` / `opencode acp` 地位完全相同——
   都是一个 stdio ACP server；
3. 协议边界只用 ACP schema，客户端内部不引入 provider LLM IR 或自研 agent 的消息类型；
4. 自研 agent 是测试载体，不是客户端的隐含后端。

## 后果

- 正面：信任模型干净、协议边界真实、两端独立演进；
  一套会话恢复入口覆盖所有 agent（见 0002 / 0003），不为每个 provider 单独补管理 UI。
- 代价：每个新 agent 都要经过 ACP 协议翻译，不能用私有 SDK 的"方便"；
  协议缺失的能力要等 ACP 演进或通过可扩展点（`_meta` / 下划线方法）解决。
- 触发重新评估的条件：某个主流 agent 的核心能力（如会话管理）长期不通过 ACP 暴露，
  且用户强烈要求专用集成——此时应新写 ADR，而不是在本 ADR 上开后门。
