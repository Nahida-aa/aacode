# aacode: aacode_rpc → fnrpc 迁移计划

## 目标

把 aacode 手写的 `aacode_rpc`（`Method`/`Handler`/`ClientMethod` enum/`dispatch` match/
自定义 WS 帧）替换为 fnrpc，获得：

- **同名 async 函数调用**：`settings_get(req).await`，不写路径字符串、不构造 enum
- **dioxus 式体验**：iced 里用 `Task::perform(async { f().await }, Message::X)`
- **xitca 级内存效率**：fNRPC 零 Value 中间层、零运行时 method 判断
- **复用 fnrpc-ws 已内置的帧**：Interrupt / Ack / Ping / Hello / Chunk-End——删掉 aacode
  手写的 `ClientFrame`/`ServerFrame`/hub/控制帧逻辑

## 关键约束（来自 fnrpc 架构）

1. **Ctx 与 router 一对一**：`define_ctx!(T)` 生成 crate-wide `crate::__FnrpcCtx`，
   `router!` 和所有 `#[rpc]` 用它，inventory 注册以 `TypeId` 校验。→ **一个 crate
   一个 Ctx 一个 router**。
2. **procedure 必须在共享 lib crate**：`#[rpc]` 生成同名函数——server build 下是
   handler，client build 下是 stub。aacode server 现在是 binary crate（`main.rs`），
   client 无法依赖。→ 必须先拆 lib+bin。
3. **自定义 transport 是薄的**：fnrpc-client 的 `RawTransport` 是字节级接口。
   PoC 已验证 ~20 行 adapter 就能把 `WsClient` 接上，让同名函数走 fnrpc-ws 协议。
4. **错误适配**：aacode `MethodError`（双向 `into_response_error`/`from_response_error`，
   9 分型 `ResponseError`）→ fnrpc `RpcError`（code/message/data）。wire 语义不同，
   需要适配层。

## PoC 已验证的结论

- `aacode_contracts::SettingsGetRequest` + `#[rpc]` + 真实 fnrpc-ws 协议 + 同名
  `settings_get(req).await` → `Ok(...)`，**不需要自定义帧**。
- fnrpc client 侧 `Result<T, E>` 已修（裸 T / RpcErr envelope → `Result<H::Output, E>`），
  返回类型就是原函数类型。
- fNRPC-WS 已覆盖 aacode 手写帧的全部能力（见 fnrpc `.agents/comparison/`）。

---

## 阶段计划

每个阶段有可验证里程碑；**阶段 N 没过不进 N+1**。

### 阶段 0：准备（不改代码）

- [x] 验证 fnrpc client `Result<T,E>` 返回类型正确
- [x] 验证 fnrpc-ws 真实 transport + aacode 契约类型 + 同名调用
- [ ] 确认 aacode 现有 e2e 测试基线（`cargo test -p aacode-server` 通过）
- [x] 确认迁移范围：先 `settings` 3 方法（用户 2026-12-10 确认）

**里程碑**：基线测试全绿，范围确定。

### 阶段 1：server 拆 lib + bin（纯结构重构，不改行为）

新建 `packages/apps/server/lib.rs`（同 crate 内加 lib target，或新建
`packages/server_lib` crate——二选一，见"决策点"）：

- 把 `state.rs` + 它依赖的所有模块搬入 lib（auth, environment, project_registry,
  thread_store, agents, capability_cache, hub, log, settings）
- `main.rs` 变成薄 binary，调用 lib 的 `run(options)`
- `domains/*` 的 handler impl 留在 lib
- **行为不变**：WS 帧还是 aacode 自定义的，dispatch match 还在

**里程碑**：`cargo build -p aacode-server` 通过，`cargo test -p aacode-server` 全绿，
server 能起、client 能连（现有 e2e 通过）。

### 阶段 2：lib 里引入 fnrpc router（与旧 dispatch 并存）

- lib crate 根加 `define_ctx!(ServerState)` + `set_codec!(JsonCodecPlugin)`
- 新建 `procedures/` 模块，用 `#[rpc]` 定义 settings 3 方法
  （handler 体复用 `domains/settings.rs` 的逻辑）
- `RpcRouterBuilder::<ServerState>::new().route_fn(...)` 构建 router，存在 `ServerState` 里
  或作为参数传给 WS 层
- **旧 dispatch 保留**：`ClientMethod::Settings*` 分支还在，但内部改为转发到
  fnrpc procedure（或先直接调同一个 handler 函数，避免重复逻辑）

**里程碑**：fNRPC router 能在 server 进程内 dispatch settings 方法（单元/集成测试），
旧 client 不受影响。

### 阶段 3+4：端到端切换（合并，不可拆分）

**为什么合并**：阶段 3（同名函数）依赖 `RawTransport`，而 transport 必须说
fNRPC-WS 协议；阶段 4（切协议）必须 client/server 同步切换。两者没有灰度空间，
无法独立验证。原计划把它们拆成两个阶段是错的。

**改动范围**：
- `aacode_connection/manager.rs`（977 行，深度绑定 `ClientFrame`/`ServerFrame`）
  → 协议层换成 `fnrpc_ws::WsClient`；认证/重连/凭据逻辑保留
- `apps/server/src/ws.rs`（363 行手写帧循环）→ `fnrpc_ws::handle_connection`
- desktop/cli 调用点 → 同名 async 函数（`Task::perform` 包装）
- 一次性切整个协议——混合两个协议在一条连接上不现实

**里程碑**：现有 e2e（认证边界、订阅快照/续传、配对码）全部通过；
`ClientMethod`/`ClientFrame`/`ServerFrame` 删除。

**风险**：2219 行 connection 层 + 363 行 ws.rs 的协议重写，必须靠 e2e 兜底。

### 阶段 5：迁剩余方法 + 清理

- 逐领域把 `ClientMethod` 变体迁到 `#[rpc]`，删 dispatch 分支
- 最终删除 `aacode_rpc` crate、`Method` trait、`ClientMethod` enum
- 错误系统完全迁到 `RpcError`

**里程碑**：`aacode_rpc` crate 删除，所有调用是同名函数。

---

## 决策点（已确认 2026-12-10）

**结论：1a + 2a + 3a + 4同意**（已完成）

**计划修正 2026-12-10**：阶段 3+4 合并为端到端切换（见上）。

1. **阶段 1 的 lib 形态**：同 crate 加 `[lib]` target（改动小，但 binary 和 lib
   共享 crate 名），还是新建 `aacode_server_lib` crate（更干净，但搬模块成本高）？
2. **阶段 2-3 的范围**：先只迁 settings 3 方法（增量验证），还是一次性迁所有方法
   （避免混合期的双协议）？
3. **认证与 fnrpc-ws 的结合**：认证放在 WS upgrade 之前（连接层），还是做成
   fnrpc middleware？auth 涉及配对码/凭据，不适合放 procedure 里。
4. **订阅**：aacode 的 snapshot/cursor/replay 语义与 fnrpc-ws 的 `Chunk`/`End`/`resume`
   对齐方式——阶段 4 再定，先迁一元方法。

## 风险

- 阶段 1 搬 5889 行 server 代码，易出错——必须靠 e2e 兜底
- 阶段 4 切协议时 client/server 必须同步切换，没有灰度空间
- iced 的 `Task::perform(async...)` 与现有 `mpsc` 消息模型需要适配

## 相关文档

- fnrpc: `.agents/codec-erasure-design.md`, `.agents/serde-decoupling-design.md`,
  `.agents/comparison/websocket-protocols.md`, `.agents/comparison/t3code-requirements.md`
- aacode: `docs/compare/acp-client-server-separation.md`
