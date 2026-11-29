# aacode 定位：纯 ACP 客户端

> 日期：2026-11-29
>
> 决定：aacode 只做 **ACP 客户端**（ACP host）。它不包含、不内嵌、不特判任何自研 agent。

## 1. 三条边界

| 项目 | 形态 | 角色 | 说明 |
|---|---|---|---|
| **aacode-cli** | CLI | ACP **客户端** | 终端里连外部 agent；第一个要做好的纵切 |
| **aacode 桌面端** | iced GUI | ACP **客户端** | 复用同一份 ACP client 核心，只换前端 |
| **aa-agent-cli** | 独立项目 | ACP **agent server** | 自研 agent，慢慢打磨；以普通 ACP agent 身份接入，不阻塞客户端 |

核心原则：

1. **aacode 里没有「自己的 agent」**。UI 和 CLI 只看 ACP 协议条目（`session/update` 投影出的 entries），没有后门读任何 agent 的内部消息结构。
2. **aacode 不特判自研 agent**。`aa-agent-cli` 跟 `rig acp` / `claude --acp` / `codex acp` 地位完全相同——都是一个 stdio ACP server。
3. **协议边界只用 ACP schema**。客户端内部不引入 provider LLM IR 或自研 agent 的消息类型；所有跨进程数据都是 ACP 消息。
4. **自研 agent 是测试载体**。它用来做端到端互操作测试，不是客户端的隐含后端。

## 2. 为什么这样切

- **信任模型干净**：用户从 registry/命令选 agent，aacode 不是「既是宿主又偷偷塞自己的 agent」。
- **协议边界被迫真实**：UI 没有内部后门，协议缺什么能力会立刻暴露，不会靠内部特权绕过。
- **两端独立演进**：客户端体验（thread 列表、permission / elicitation、transport、取消、resume）和自研 agent 质量（loop、工具、压缩）互不阻塞。

## 3. 仓库结构（目标）

```text
aacode/
├── packages/
│   ├── acp_client/           # 协议核心：spawn agent / initialize / session / update 投影
│   │                         #   不依赖 iced、不依赖任何 LLM provider
│   ├── apps/
│   │   ├── cli/              # aacode-cli：终端前端
│   │   └── desktop/          # aacode 桌面端：iced 前端（root = MultiWorkspace）
│   ├── workspace/            # iced 布局骨架（参考 aa_term）
│   └── settings/             # 设置与 agent 命令配置
└── docs/
    ├── plan/                 # 定位与阶段计划
    ├── compare/              # 事实对照（不写取舍）
    ├── advanced/             # 差异化需求与竞品实测
    └── decisions/            # 设计决策记录（ADR，为什么这么干）
```

`aa-agent-cli` **不在这个仓库里**。

## 4. 阶段

### 阶段 1：aacode-cli 跑通一个外部 agent（当前）

- `acp_client` 核心：spawn stdio agent、`initialize`、`session/new`、`session/prompt`、`session/cancel`
- 接收 `session/update`，投影成 append-only 的 thread entries
- 权限请求 / elicitation 先做「打印 + 自动拒绝」，不做交互
- 验证目标：连一个真实外部 ACP agent，发一条 prompt，看到流式输出和结束状态

### 阶段 2：aacode-cli 体验补齐

- permission / elicitation 交互
- `session/load` 恢复
- 多会话 / thread 列表
- 取消（Ctrl-C → `session/cancel`）
- 对比测试：连 `rig acp`、`claude --acp`、其它 registry agent

### 阶段 3：桌面端

- 复用 `acp_client` 核心；iced root = `MultiWorkspace`
- ThreadView 渲染 append-only entries；composer、取消、权限卡片
- 参考 `/home/aa/repos/ide_ls/aa_term` 的 workspace / sidebar / theme 骨架

### 阶段 4（可选）：aa-agent-cli

- 独立项目，实现 ACP v2 server
- 作为阶段 1–3 的互操作测试 agent，不是前置条件

## 5. 与旧 aacode-cli 的关系

当前 `packages/apps/cli` 还是「直连 LLM provider + 内嵌 aa_agent loop」的旧 CLI。
按本定位，它是被替换的对象，不是要保留的形态：
- LLM provider / 工具 / 压缩相关代码属于自研 agent，不属于 ACP 客户端；
- 这些能力将来在 `aa-agent-cli` 里以 ACP server 的形式存在。

旧 CLI 的历史记录见 [`agent-cli.md`](agent-cli.md)；那份文档描述的是「自研 agent 的 CLI」，
与本文件不冲突——它对应的是 `aa-agent-cli`，不是 aacode-cli。

## 6. 与其他文档的分工

| 文档 | 回答的问题 |
|---|---|
| 本文 | aacode 是什么、不是什么，三条边界与阶段 |
| [`agent-cli.md`](agent-cli.md) | 自研 agent（未来的 aa-agent-cli）的 CLI 功能清单 |
| `../compare/acp-client.md` | ACP 官网收录的客户端清单 |
| `../compare/session-and-context.md` | 会话记录 / 当前上下文 / 读者视图的六家对照 |
| `../advanced/` | 差异化需求与竞品实测（如会话误删后的重新发现与切换） |
| `../decisions/` | 已采纳的架构决策与取舍（ADR） |
| `frontend-backend-status.md` | 前后端分离并行开发的当前状态快照（模块、水位差、编译验证） |
