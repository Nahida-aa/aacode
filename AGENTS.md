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

## 提交

- 改动后自行提交；**允许跨仓库分别提交**（例如 aacode 与 aa-stack 同时有改动时，各仓库各提交一次）。
- 默认不需要推送；**如果需要，可以 push**。推送后告知用户（同 `CLAUDE.local.md`）。
