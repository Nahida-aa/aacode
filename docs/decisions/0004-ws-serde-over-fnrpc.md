# 0004. client↔server 协议保持 WebSocket + serde enum，不迁 fnrpc

> 状态：accepted
> 日期：2026-11-29
> 关联：[0001](0001-pure-acp-client.md)、
> [`../plan/remote-minimal-design.md`](../plan/remote-minimal-design.md)、
> `/home/aa/repos/env_ls/fnrpc`（2026-09-11，v0.4.6 调研）

## 背景与问题

`aacode-server` 对外协议最初手搓 `TcpListener` + `tokio-tungstenite`，client↔server
消息用 `#[serde(tag = "type")]` 的 `ClientMessage` / `HostMessage`。用户问两个问题：

1. 为什么用裸 `TcpStream`，有没有为未来（HTTP 端点、静态资源、多客户端）留结构？
2. 能不能用自家的 `fnrpc`，顺便完善它的 Rust 客户端？

## 当时的想法（选项）

1. **保持裸 WebSocket + serde enum**
   - 双向长连接天然适合 entry 流式推送；但手搓升级没有 HTTP 路由/静态资源的统一入口。
2. **迁到 fnrpc（HTTP GET/POST + SSE）**
   - Rust 函数签名驱动 TS 绑定生成；但没有 WebSocket、没有 Rust typed client。
3. **axum Router 承载 WebSocket，协议仍是 serde enum；fNRPC 只在需要 Web/TS 客户端时作为附加端点**
   - HTTP 框架的未来扩展性 + 保留单连接双向语义；代价是协议仍需手写。

## 验证

- 裸 socket 确无未来结构：没有路由、静态资源、CORS、graceful shutdown 的挂载点。
- t3code 源码（`apps/server/src/server.ts:380-421`、`ws.ts:3818-3977`）用的是 Node http
  + `@effect/platform-node` `HttpServer` + `HttpRouter`/`HttpApi` + Effect RPC——
  即「HTTP 框架 + WebSocket 升级」，不是裸 socket。
- fnrpc 调研（`/home/aa/repos/env_ls/fnrpc`）：
  - 传输只有 HTTP GET/POST + SSE + Tauri IPC；全仓无 WebSocket server 实现
    （`packages/fnrpc-client/src/createClient.ts:50-67` 仅在注释里提到可自定义 transport）。
  - `crates/fnrpc-client` 只有 `unpack_meta`（BigInt envelope 解码），没有 HTTP client、
    typed proxy、Rust codegen。Rust 调用方仍要手写 reqwest + serde_json。
  - 类型系统靠 `specta::Type`。`acp_client` 的 `ElicitationDecision::Accept(Vec<(String,
    v2::ElicitationContentValue)>)` 含外部 ACP 类型，无法直接 derive，需 `Unknown` 包装
    或改 wire 格式。
  - 14 种 `HostMessage` 推送要改成按 session 的 subscribe（SSE 单向流），CLI 失去
    WS 单连接双向语义；SSE 重连还缺 event id（server 不发 `id:`）。
  - fnrpc 自身未落地项：SSE 错误协议不一致（客户端认 `__error:`，服务端发裸 `RpcErr`）、
    多 router 不支持订阅、`fnrpc-web` UTF-8 bug、specta 依赖 git patch。
- aacode 的两端都是 Rust（GUI 是 iced），fnrpc 最核心的 TS 类型生成价值用不上。

## 决策

协议保持 **WebSocket + serde tagged enum**；server 传输层从裸 `TcpListener` 迁到
**axum Router**（`GET /ws` + `GET /healthz`），为后续 REST 端点/静态资源/CORS/graceful
shutdown 留统一入口。不迁 fnrpc；fNRPC 若要完善（Rust typed client / WS transport），
作为独立仓库的工作，不为适配 aacode 而做。

## 后果

- 正面：
  - 单连接双向推送保留，entry / permission / elicitation 的时序不用重设计。
  - HTTP 框架的结构已经就位，未来 GUI 或 REST 端点有挂载点。
  - 不给外部 ACP 类型加 specta 约束，不动 wire 格式。
- 代价：
  - client↔server 协议仍手写，TS/Web 客户端拿不到自动绑定。
  - 若将来真要支持 Web/TS 客户端，需要另加 fnrpc 端点（双协议），不是平滑迁移。
- 触发重新评估的条件：
  - 出现真正的 TS/Web 客户端需求，且值得为它维护第二套端点；
  - fnrpc 补齐 Rust typed client + 双向 transport，且能直接接纳外部 crate 类型。
