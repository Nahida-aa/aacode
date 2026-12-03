# 设计决策记录（ADR）

> 建立日期：2026-11-29
> 目的：记录「为什么这么干」——完整的 *想法 → 验证 → 结论* 流程，而不只是最终结论。
> 格式参照 `/home/aa/repos/lib_ls/aa-ai/docs/decisions/`。

## 什么时候写

满足任一条就写一个 ADR：

- 会影响**公共类型/接口形状**（ACP client 的 session 抽象、持久化格式、UI 入口）；
- 有**多个合理选项**，需要说明取舍；
- 决策依赖**实测/源码核对**（ACP 协议文档、Zed / T3 Code / OpenCode 源码），不写下来以后会忘；
- 可能被**推翻或演进**，需要知道当时的触发条件。

小改动、纯实现细节不写。

## 目录约定

```
docs/decisions/
  README.md                  # 本文件：约定 + 索引
  NNNN-kebab-title.md        # 决策，一次一文件，编号递增
```

## ADR 模板

```md
# NNNN. 标题

> 状态：proposed | accepted | superseded by NNNN | rejected
> 日期：YYYY-MM-DD
> 关联：其他 ADR / 代码路径 / 调研文档

## 背景与问题

要解决什么，约束是什么。

## 当时的想法（选项）

至少列 2 个选项，写清各自的假设，不要只写赢家。

## 验证

- 协议文档 / 源码核对：文件:行号 + 结论
- 反例 / 未验证的部分也要写

## 决策

一句话结论 + 必要的规则 / 不变量。

## 后果

- 正面：
- 代价：
- 触发重新评估的条件：
```

## 状态规则

- **accepted** 的 ADR 不直接改结论；要改就新写一个 ADR，把旧的标成 `superseded by NNNN`。
- 补充信息（新证据、实现进展）可以追加到文末「附录」，不改原决策。

## 索引

| 编号 | 决策 | 状态 | 日期 |
|---|---|---|---|
| [0001](0001-pure-acp-client.md) | aacode 只做 ACP 客户端：不内嵌 agent、不特判任何 agent、协议边界只用 ACP schema | accepted | 2026-11-29 |
| [0002](0002-agent-is-session-source-of-truth.md) | 会话状态以 agent 为唯一真相源：本地只存指针，运行时加载，不缓存消息 | accepted | 2026-11-29 |
| [0003](0003-session-recovery-discoverability.md) | 会话恢复双入口：管理入口 + 异常恢复入口，用用户心智词汇 | accepted | 2026-11-29 |
| [0005](0005-t3-style-provider-refactor.md) | 不整体重构 T3 式 provider 模型；局部借鉴能力缓存（已做）+ 模型目录与 deferred session（第 2 步） | accepted | 2026-11-30 |
| [0004](0004-ws-serde-over-fnrpc.md) | client↔server 保持 WebSocket + serde enum，传输层用 axum；不迁 fnrpc | accepted | 2026-11-29 |
| [0006](0006-auth-policy-and-credentials.md) | 认证按可达性分档（本机免配对 / 远端必须配对），凭据按客户端发放且可撤销 | accepted | 2026-11-30 |
| [0007](0007-acp-types-runtime-and-client-layering.md) | 拆分 `acp_types` / `acp_runtime`；客户端按传输 / 会话 / 存储分层，重连只有一份 | accepted | 2026-11-30 |
| [0008](0008-draft-thread-client-side-with-zed-timing.md) | 草稿线程纯客户端化（零 RPC / 零服务端状态），删除时机借鉴 Zed 的 UI 层规则；首条消息携带客户端预分配 id 当场 create+spawn | accepted | 2026-12-01 |
| [0009](0009-thread-title-sync.md) | 会话标题同步：三层乐观更新（客户端即时 + server meta.title + agent 权威规范化回填）；失败回滚、无能力不写、不做周期对账 | accepted | 2026-12-01 |
| [0010](0010-viewstate-derived-state.md) | ViewState：iced 下 t3code atom 的等价物——唯一真相源 + update 末尾集中派生，消除 12 处手动 rebuild 与面板扇出 | accepted | 2026-12-04 |

## 相关文档

- `../plan/acp-client-positioning.md` —— 早期定位与阶段计划（本目录决策的背景来源）。
- `../requirements/` —— 功能需求与验收判据（ADR 的需求来源）。
- `../plan/refactor-layering.md` —— 0006 / 0007 的实施顺序与验收。
- `../advanced/` —— 高级需求与竞品实测（T3 Code / Zed / OpenCode 源码核对）。
