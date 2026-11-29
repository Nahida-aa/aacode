# 0003. 会话恢复双入口：管理入口 + 异常恢复入口

> 状态：accepted
> 日期：2026-11-29
> 关联：[0002](0002-agent-is-session-source-of-truth.md)、
> [`../advanced/session-recovery-discoverability.md`](../advanced/session-recovery-discoverability.md)、
> [`../advanced/session-recovery.md`](../advanced/session-recovery.md)

## 背景与问题

0002 保证了"本地指针丢了也能从 agent 找回会话"，但能力存在不等于用户找得到入口。
实测两家头部实现都把"列出 agent 会话 + 导入"放在**管理入口**，而非用户遇到会话丢失时
会去找的地方：

- Zed：Threads Sidebar → Thread History → 下载图标 "Import Threads"
  （`crates/agent_ui/src/threads_archive_view.rs:1000-1007`）；命令面板**没有**打开导入弹窗的命令；
- T3 Code：Settings → Providers → 实例卡片 → Native sessions → List sessions → Import
  （`AcpSessionManagementSection.tsx:414-552`），且只在 `driver === "acpRegistry"` 时渲染
  （`ProviderInstanceCard.tsx:1477`）；
- 更严重：T3 Code 的 OpenCode 专用 provider 走私有 SDK，没有接入会话列表能力
  （OpenCode SDK v1/v2 都有 `Session.list()`、CLI 自己就在用，是 T3 未接入的产品限制，
  不是 agent 技术能力缺失），连 Native sessions 区块都不出现——用户**根本没有**恢复入口。
  而且欢迎页导入在 schema 层就只接受 Claude / Codex / Pi
  (`contracts/src/agentSessions.ts:5`)，OpenCode 被两条导入路径同时漏掉；
  `AcpRegistrySearchStep.tsx:165` 还主动把 OpenCode 的 ACP registry ID 过滤掉，
  说明这是有意保持"专用 provider"轨道的产品分层。

问题：需求发生的时刻（"我的会话不见了，慌了"）与入口的位置（管理/设置菜单）错配；
"导入"这个心智模型还要求用户先理解"agent 拥有原生会话 → 导入成 thread"。

## 当时的想法（选项）

1. **只提供管理入口（对齐 Zed / T3 Code）**
   - 一致、简单；但异常恢复场景下用户找不到，能力等于没有。
2. **只提供异常恢复入口（空状态 / 删除确认框 / 命令面板）**
   - 直击痛点；但主动"把别的 agent 会话拿进来"的场景没有入口。
3. **两条入口：管理入口 + 异常恢复入口，用用户心智词汇**
   - 多一点 UI；但覆盖两种场景，且恢复入口不需要用户理解内部概念。

## 验证

- Zed 官方文档 `docs/src/ai/external-agents.md:188-196` 明确描述导入路径，
  并说明导入的 thread 是归档状态，要打开才 restore；
- T3 Code 官方文档 `docs/user/providers-acp.md:97-110` 描述 Native sessions 流程，
  `providers-acp.md:8` 说明 OpenCode 等是专用 provider、不在 Registry 列表；
- 用户实测反馈：用 OpenCode 专用 provider 在 T3 Code 里看不到 Native sessions 区块——
  与源码条件链（driver 必须是 acpRegistry + agent 声明 `sessionCapabilities.list`）一致。

## 决策

**提供两条入口**：

1. **管理入口**（对齐头部实现）：设置页 / 侧栏的"从 agent 打开会话…"，供主动导入；
2. **异常恢复入口**（差异化）：当本地会话视图缺失时，主动把恢复路径推到用户面前：
   - 删除确认框明说"只是本地移除；可从 agent 找回"并给出入口；
   - 本地 thread 列表为空时显示"从 agent 找回会话"；
   - 命令面板一等公民，名字用用户会搜的词（recover / 找回 / lost session），
     不用内部术语 native sessions / import；
   - 检测到本地缺失时可提示（按需触发，不在启动时无脑拉全量 `session/list`）。

规则 / 不变量：

- 恢复入口拉到会话后必须遵守 0002：`cwd` 原样透传、回放走统一投影、不死等 load 响应；
- 三个动作必须在 UI 上明确区分：**打开本地 thread** / **从 agent 导入（保留原会话）** /
  **删除 agent 会话（硬删除，不可逆）**，不能混在一个"删除"按钮里；
- OpenCode 的 `session/delete` 是硬删除（`service.ts:209-217`），UI 不承诺"删除后还能恢复"。

## 后果

- 正面：会话丢失的用户能找到恢复路径；不需要用户理解 ACP 概念模型；
  一套实现覆盖所有 agent（0001 的纯 ACP 路径），不因 provider 类型而缺失。
- 代价：多一套 UI 入口需要维护；异常检测要有"按需触发"的克制，避免启动即拉全量列表。
- 触发重新评估的条件：用户调研显示异常恢复入口从未被使用，或 agent 侧会话普遍很短命
  （删除后无需恢复）——此时可简化为单一管理入口。
