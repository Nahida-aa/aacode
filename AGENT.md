# 项目约定

## 复用 ACP v2 原生类型

定义与 ACP 协议相关的数据结构时，**尽量直接复用 `agent-client-protocol` / `agent-client-protocol-schema` v2 的原生类型**（如 `AgentCapabilities`、`ProvidersCapabilities`、`SessionCapabilities`、`AuthMethod` 等），而不是按我们的需求摘抄一份自己的字段。

理由：我们的需求是 ACP 能力的**超集**（要在协议事实之上增加本地扩展），不可能是子集；因此通常不存在「只需要协议一小部分字段、值得另抄一份」的场景。复用原生类型才能保证协议事实保真、升级时自动跟进，并避免我们自己的结构与协议漂移。

只有在协议类型**确实无法表达**我们的扩展时，才定义新结构，并且应把协议原生类型**嵌入**新结构，而不是把它的字段拆散重抄。

参考源码与文档：
- ACP schema crate：`agent-client-protocol-schema`（本机 `~/.cargo/registry/src/` 下，当前 1.21.2），v1/v2 `agent.rs` 是能力/initialize 类型的权威定义。
- ACP 官方文档：agentclientprotocol.com。
- Zed 源码：`/home/aa/repos/ide_ls/learn_ls/zed`（`crates/acp_thread/src/connection.rs` 的 `AgentConnection` trait、`crates/agent_servers/src/acp/v2.rs` 直接消费 initialize 响应）。
- T3 Code：`/home/aa/repos/ade_ls/learn_ls/t3code`（仅作对照，注意它的 `AcpRegistry*` 是 monorepo 包名前缀，字段含 UI 专属投影）。

## 提交

改动后自行提交，不用推送；如果因为自己需要才推送，才告知用户。（同 `CLAUDE.local.md`）
