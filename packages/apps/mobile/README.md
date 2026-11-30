# aacode 移动端（骨架）

手机端是**远程客户端**：连桌面 / 自建主机上的 `aacode-server`，看会话、回消息、
处理权限请求。agent 进程仍在 host 上跑，手机不执行 agent、不读写项目文件。

## 技术栈（与桌面端同源）

| 层 | 选型 | 说明 |
|---|---|---|
| 语言 / UI | Rust + iced 0.14 | 与 `packages/apps/desktop` 同一套 UI 栈；`aa_ui_iced` / `aa_theme_iced` 按需引入，不另造组件体系 |
| 传输 | `aacode_transport`（`native` feature） | reqwest + tokio-tungstenite；探测 + 握手 + 配对码认证，和桌面端同一条路径 |
| 连接运行时 | `aacode_connection` | 连接目录、凭据库、连接 supervisor（退避/重连），与桌面端同一份实现 |
| 协议 | `aacode_contracts` / `acp_types` 领域类型 | 直接用 `ClientMessage` / `HostMessage`，不新造 DTO |
| 存储 | `aacode_storage` | 复用 `FileStorage`，路径由移动端按平台数据目录给 |

目标是不引入第二套语言或渲染管线：协议层、连接层、UI 组件尽量与桌面端同源。

## 当前状态

**只有架子**，已就位：

- workspace 成员 `aacode-mobile`，`cargo check -p aacode-mobile` 可编译
- `src/main.rs` 一个占位 iced 界面（未连接状态 + 客户端协议版本）

未做：

- 配对流程：输入 host + 配对码 → `aacode_connection::ConnectionManager`
- 会话列表、消息流、权限与 elicitation 弹层
- 事件订阅与重连（`aacode_connection` 已提供，移动端只需接 UI；桌面端接入见
  `packages/apps/desktop/src/server_client.rs`）
- Android / iOS 构建工程（cargo-apk / cargo-ndk / Xcode），真机与模拟器都还没跑过

## 为什么先不做构建工程

iced + winit 在 Android / iOS 上的真机可用性还没在本项目验证过。先把连接层和
协议层做厚，UI 保持可替换；等真机通路确认后再补构建脚本，避免先写一套跑不起来的
脚手架。

## 相关文档

- [`docs/plan/remote-access-staging.md`](../../../docs/plan/remote-access-staging.md)：
  为什么先做「手机连回桌面」
- [`docs/architecture-boundaries.md`](../../../docs/architecture-boundaries.md)：
  server 持有状态，客户端只发命令、消费事件
