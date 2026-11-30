# 0007. 拆分 acp_types / acp_runtime，客户端按传输 / 会话 / 存储分层

> 状态：accepted
> 日期：2026-11-30
> 关联：需求 [`../requirements/remote-auth-and-storage.md`](../requirements/remote-auth-and-storage.md)（R3/R8/R9）；
> 重构计划 [`../plan/refactor-layering.md`](../plan/refactor-layering.md)（P1–P3）；
> 协议决策 [0004](0004-ws-serde-over-fnrpc.md)

## 背景与问题

1. `acp_client` 同时是类型库与 agent 运行时：`lib.rs:5-45` 把 `entries`（纯投影）与
   `spawn` / `session_loop`（`std::process` + `blocking`）一起导出。
2. `aacode_contracts` 依赖 `acp_client`，于是浏览器端为了编译通过，需要绕 tokio / uuid
   的平台限制（`packages/acp_client/Cargo.toml` 的 wasm target 依赖就是补丁）。
3. `aacode_transport` 把传输（`fetch_descriptor` / `connect`）、持久化（`ConnectionCatalog` /
   `FileStorage` / `LocalStorage`）和凭据（`ConnectionTarget` 内嵌 credential）放在一个文件（601 行）。
4. 连接状态没有 owner：desktop 在 `server_client.rs:96-113` 自己退避、`connection.rs:239-270`
   维护重试状态；CLI `remote.rs` 另写一套且没有重连。

## 当时的想法（选项）

- **A. 继续用 feature 门控现有三个包**：改动小，但 `acp_client` 仍是两种职责的混合体，
  `aacode_contracts` 依旧把运行时依赖拖进客户端；每加一个端就多一处 `cfg` 分支。
- **B. 按 crate 重切**（采纳）：`acp_types` / `acp_runtime` / `aacode_contracts` /
  `aacode_storage` / `aacode_transport` / `aacode_connection`，依赖单向。
- **C. 保持 monolith，只抽一个 client-runtime**：解决重连重复，但协议层仍依赖进程栈，
  浏览器/移动端继续背平台补丁。

## 验证

- `wasm32-unknown-unknown` 编译曾因 `uuid` 随机源与 `tokio/rt-multi-thread` 失败；
  这两项都来自 `aacode_contracts → acp_client → agent-client-protocol` 这条链。
  协议层需要的只是 DTO，不需要 spawn 能力。
- 纯投影模块（`entries.rs` 294 行、`config_options.rs` 124 行）与运行时模块
  （`spawn.rs` 182 行、`session_loop.rs` 597 行）在文件层面已可分开。
- desktop 与 CLI 的重连实现重复，且 CLI 缺少重连；说明"连接 owner"必须下沉到共享层。

## 决策

1. **拆 `acp_types` 与 `acp_runtime`**：DTO、事件投影、permission/elicitation 提示结构进
   `acp_types`；spawn、session loop、能力探测、会话发现进 `acp_runtime`。
2. **`aacode_contracts` 只依赖 `acp_types`**，禁止任何运行时依赖；浏览器/移动端的协议层
   是"天然可编译"，不再依赖平台补丁。
3. **客户端三层**：`aacode_transport`（ConnectionTarget 不含凭据、descriptor 校验、WS 握手）→
   `aacode_connection`（目录、凭据、连接 supervisor、事件流）→ 各端只做投影；
   `aacode_storage` 提供异步存储，平台实现注入。
4. **单一重试 owner**：所有退避、重连、凭据失效判定只在 `aacode_connection`；
   desktop / CLI / web / mobile 不实现重连。

## 后果

- 正面：删掉三处重复实现；`cargo check --target wasm32-unknown-unknown` 不再依赖平台补丁；
  认证、目录、重连各只有一份，端只负责 UI/REPL。
- 代价：workspace 成员增多、所有 crate 的导入路径要改；`acp_client` 的公开 API 被拆成两个包，
  下游（server / CLI / desktop）必须同步（未发布标准版，不做兼容层）。
- 触发重新评估：若将来需要把 agent 运行时也搬到浏览器（在设备上跑 agent），
  才考虑让 `acp_runtime` 支持 wasm；本 ADR 明确不把该能力放进协议链。
