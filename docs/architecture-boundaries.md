# 架构边界：参照物 ≠ 实现

## 定位

**Zed 和 t3code 都只是参照物，不是要复刻的产品。**

- **Zed** 参照 UI 细节：`ThreadItem` 两行结构、sidebar/project panel 的层级、Divider/Popover/Tooltip 的尺寸与取色、主题语义令牌。
- **t3code** 参照**架构形态**：独立 server 进程持有 environment / projects / sessions；客户端通过 WS 同步状态、按订阅消费线程事件；多个客户端可连同一个 server。

## 我们是什么

一个**通用 ACP 客户端**：

- agent 是外部 ACP 进程（如 zed agent、opencode 等），由 server 按配置 spawn/discover。
- server 只做命令路由、会话/项目注册表、ACP agent 的生命周期，以及按订阅推送 `ServerFrame`。
- desktop 是纯 GUI 客户端，只发 `ClientMethod`、消费 `ServerFrame`（应答 + 订阅流项）。

## 明确不做

- **不自研 agent**：不写 agent loop、上下文压缩、工具实现；这些属于外部 ACP agent。
- **不写专用 provider / adapter**：不做 t3code 那种 `provider-acp` + Claude/Codex/Antigravity 钩子，不为某家 agent 写分支。
- **不搬 t3code 内部模型**：它的 `orchestrationV2` run status、`ProviderRequestKind`、`pendingRuntimeRequest` 等是内部编排产物，我们没有对应物，不要照搬。

## 可操作规则

1. **协议层复用 `acp_types` 领域类型**（`ThreadMetadata` / `ThreadEntry` / `PermissionPrompt` / `ElicitationPrompt`），不另造第二套 DTO。
2. **状态只从 ACP 事件推导**：`ThreadState`、`TurnEnd`、`PermissionRequest`、`ElicitationRequest`、`ThreadEnded`。ACP 还在演进，提前空出枚举变体成本很低，是允许的；真正越界的是为参照物造数据源 / 字段 / 事件，或写死某家 agent 的语义。明显会被淘汰的东西不必进枚举。
3. **交互基于 ACP 通用结构**：权限 UI 遍历 `PermissionPrompt.options`；elicitation 读 `ElicitationPrompt` 的 Form/Url。不针对具体 agent 名做定制。
4. **环境信息来自 `ServerDescriptor.label / machine`**：label 是设备名（hostname），machine 是设备类型（`EnvironmentMachineKind`），不是 OS 类型（platform）。我们只连一个 server，所以没有 t3code 的 environment 表；将来做多 environment 再扩协议。
5. **UI 组件复用 `aa_ui_iced` / `aa_icons`**：没有内嵌的 agent/设备图标资源时，用字形近似；不为了对齐 t3code 引入图标字体或新的资产管线。
6. **参照代码不要复制实现**：看 t3code/Zed 是为了确认语义和尺寸，落地时用 iced + Elm 架构（`App` 按状态所有权分模块、组件只发意图）表达。

## 判断一个改动是否越界

问三个问题：

- 它是否要求 server 理解某家 agent 的私有语义？→ 越界。
- 它是否为对齐参照物造了 ACP 里没有的**数据源 / 字段 / 事件**？→ 越界。只为协议演进预留枚举变体不算。
- 去掉某家 agent 的名字后逻辑是否仍成立？→ 不成立就是越界。
