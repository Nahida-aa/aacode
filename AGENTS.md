# 项目约定

## 复用 ACP v2 原生类型

定义与 ACP 协议相关的数据结构时，**尽量直接复用 `agent-client-protocol` / `agent-client-protocol-schema` v2 的原生类型**（如 `AgentCapabilities`、`ProvidersCapabilities`、`SessionCapabilities`、`AuthMethod` 等），而不是按我们的需求摘抄一份自己的字段。

理由：我们的需求是 ACP 能力的**超集**（要在协议事实之上增加本地扩展），不可能是子集；因此通常不存在「只需要协议一小部分字段、值得另抄一份」的场景。复用原生类型才能保证协议事实保真、升级时自动跟进，并避免我们自己的结构与协议漂移。

只有在协议类型**确实无法表达**我们的扩展时，才定义新结构，并且应把协议原生类型**嵌入**新结构，而不是把它的字段拆散重抄。

### 缓存序列化需求（Zed 对照）

我们比 Zed 多的是一个**需求**：能力要缓存到磁盘（TTL + 冷启动水合），因此需要可序列化表示；不是"多了一个层"，也不应把这个需求限定为某种实现方式。

- Zed 同样要统一展示来自 v1/v2 的 agent，靠 `Rc<dyn AgentConnection>` trait 接口 + 已有的统一数据结构（如 `AgentSessionInfo`）解决；统一展示不是我们特有的需求。
- Zed 的能力只作为运行时字段存于连接（v1 `agent_capabilities`、v2 `initialize_response`），均无 serde derive；重连走重新 `connect → initialize`，能力重新获取。它明确注释「A snapshot belongs to the live process, not to a session or a saved agent configuration」。
- 我们没有照搬 Zed 的 trait 对象方案，是因为 `dyn AgentConnection` 无法 serialize、满足不了缓存需求；但满足该需求的方式不止一种（当前用可序列化的 `AcpInitializeResponse` 枚举，也可以是别的可序列化表示）。不要把这个需求与某个具体结构绑定。

结论：协议原生字段（如 `initialize_response`、`providers`）负责保真与协议升级；序列化表示与原生字段并存是合理设计，不要因为"看起来重复"就删掉任何一方。

参考源码与文档：
- ACP schema crate：`agent-client-protocol-schema`（本机 `~/.cargo/registry/src/` 下，当前 1.21.2，见 `Cargo.lock`），v1/v2 `agent.rs` 是能力/initialize 类型的权威定义。
- ACP 官方文档：agentclientprotocol.com。
- Zed 源码：`/home/aa/repos/ide_ls/learn_ls/zed`（`crates/acp_thread/src/connection.rs` 的 `AgentConnection` trait、`crates/agent_servers/src/acp/v2.rs` 直接消费 initialize 响应）。
- T3 Code：`/home/aa/repos/ade_ls/learn_ls/t3code`（仅作对照，注意它的 `AcpRegistry*` 是 monorepo 包名前缀，字段含 UI 专属投影）。

## 发布标准版前不做向后兼容

当前是开发版（连预览版都还没到），**没有任何存量用户数据需要兼容**。因此设计不受"向后兼容/数据迁移"约束：

- 不要为了兼容旧缓存格式而加 `#[serde(alias)]`、自定义 `Deserialize` 迁移分支、字段双写等机制——**永远不要加入这种东西**；
- 字段、结构、协议消息、文件名要改就改，放心做破坏性重构，以保证代码正确性和结构清晰为第一目标；
- 只有进入标准版发布阶段，才重新评估兼容需求，并由用户明确决定。

换句话说：在这个阶段，"旧数据读不了"不是问题；为了它引入的复杂度才是问题。

## 保持质疑：对照资料必须核实

对**代码以外的信息**——文档、另一个人/AI 的结论、对照项目的"事实"陈述——保持质疑，不要直接采信并据此行动：

- 涉及 t3code / Zed / ACP schema 等对照项目的事实判断，**先自己读源码核实**，再写入文档或作为方案依据；
- 别人（包括其他 AI）说"某项目是单套 provider / 没有某字段 / 某概念不适用"时，这些是**待验证的断言**，不是事实。曾发生过采信此类断言、写出错误对比文档，随后被用户纠正的情况；
- 如果核实后发现与既有文档/记忆冲突，以**当前源码**为准，并明确记录哪些判断被推翻；
- "只记事实、不做取舍"的对比文档尤其如此：写进去之前先确认它确实是事实。

代码本身同样：不要因为注释或命名就相信某个结构的语义，以实际定义和调用点为准。

## 从最终需求出发，不从现状出发

设计时**先看最终需求和目标架构应该是什么样**，再看现在的代码怎么改过去；不要反过来——把"现在代码恰好是什么样"当作设计约束，然后在此基础上修修补补。

- 现状只描述"从哪里出发"，不定义"要去哪里"。如果现状存在权宜之计、缺失的抽象或遗留字段，正确做法是补上/删掉它，而不是绕开它找最省事的改法。
- 判断一个抽象该不该引入，看**目标架构里它是否有明确职责和消费者**，而不是看"现在有没有代码在用它"。例如 t3code 的 `LocalApi` 是"同一份 UI 跨 web/desktop 运行"这一架构的产物；若目标就是这种架构，就该实现，即使当前 web 端还没有相关 UI。
- **判断字段/功能是"死代码"还是"需求已定义但实现未完成"，看它有没有明确的功能需求痕迹**（设置页 UI、默认配置、文档注释、需求条目），而不是看"当前有没有运行时消费者"。曾把 `proxy` 误判为死字段——它有完整的设置页 Proxy 输入框、Zed 对齐文档和 default.jsonc 默认值，只是当前 aacode 自己不发 LLM 请求（ACP agent 自己发）才没有运行时调用。这是需求已定义、实现未完成，**不能删**。
- "当前只有测试在调"本身既不是保留理由也不是删除理由——必须先确认它在目标需求里有没有职责，再决定。
- 承载本机能力的抽象在 aacode：**条件编译选真实实现**（两个独立二进制，编译期选定 native/wasm），同时保留 trait 契约以隔离副作用、让测试注入 `FakeLocalApi`。trait 的职责是可测试性而非运行时分流；与 t3code 用运行时 `desktopBridge` 注入（一份 web 代码跑两种环境）不同。

## 会话恢复统一叫 `session/resume`

讨论 ACP 会话恢复时，**统一用 `session/resume` 这个说法**，不要在文档/设计讨论里说"ACP 有 `session/load` / 导入会话的能力"：

- ACP 的语义是**恢复一个已存在的 session**（按 session id），不是"导入任意会话内容"；session id 属于具体 agent，跨 agent 不能用它恢复。
- 实现细节（仅内部适配，不作为协议能力讨论）：v2 直接调 `session/resume` 并用 `replayFrom: Start` 请求全量重放（见 `acp_runtime/src/connection.rs`）；v1 没有等价方法，翻译为 `session/load`（历史重放语义相同）。
- 代码注释/类型名保留协议原生命名（`loadSession` capability、`LoadSessionRequest`）没问题——它们是协议事实；但**设计讨论与文档里说"恢复/重放"**，不要说"导入会话"。

## Web 端窄屏优先

Web 客户端（`packages/apps/web`）按**窄屏优先**设计：先保证手机/窄窗口下完整可用，再扩展到大屏。

## 提交

- 改动后自行提交；**允许跨仓库分别提交**（例如 aacode 与 aa-stack 同时有改动时，各仓库各提交一次）。
- 默认不需要推送；**如果需要，可以 push**。推送后告知用户（同 `CLAUDE.local.md`）。
