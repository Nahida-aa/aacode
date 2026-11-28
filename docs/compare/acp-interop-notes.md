# ACP 互操作踩坑记录

> 只记事实：实现 aacode 这个 ACP client 时实际碰到的问题与解法。
> 证据来自本地源码与实测，SDK = `agent-client-protocol` 5.5.1，schema = 1.21.2。

## 1. v1 与 v2 不是同一个 API

SDK 有 `Client.v1()` 和 `Client.v2()` 两套 builder，类型分别是 `v1::schema` / `v2::schema`，
不能混用。协议版本在 `initialize` 时协商；当前稳定版是 v1，v2 是 draft。

| | v1 | v2 |
|---|---|---|
| session 创建 | `NewSessionRequest` | `SessionBuilder::start_session()` |
| 恢复 | `LoadSessionRequest` | `ResumeSessionBuilder` |
| prompt 响应 | 直接带 `stop_reason` | 只返回 acceptance，完成靠 `StateUpdate::Idle` |
| 取消 | `CancelNotification` | `CancelSessionNotification` |
| 工具调用字段 | `tool_call_id`，`fields.title` / `fields.status` | `tool_call_id`，`title` / `status` 直接挂在 update 上 |
| 消息 chunk id | `Option<MessageId>` | 必有 `MessageId` |

实测：`opencode acp` 是 v1；自写测试 agent 用 v2。

## 2. 版本降级要重启进程

SDK 文档明确：v2 connection 收到 v1 的合法 initialize 响应时，解析为
`InitializeOutcome::LowerVersion`，但**连接不会自动转成 v1**。所以要降级必须：

1. 杀掉/丢弃已 spawn 的 agent 进程
2. 重新 spawn，用 `Client.v1()` 连

### 版本错误不能宽泛匹配

最初用 `message.contains("protocol version")` 判断「agent 只支持 v1」，结果把
v2-only agent 的 `Unsupported protocol version: requested 1, supported [2]` 也误判成
需要降级，导致用 v1 去连 v2 agent，必然失败。

正确的判定特征：

- v1-only agent 对 v2 initialize：`required ACP protocol version 2 but peer negotiated 1`
- v2-only agent 对 v1 initialize：`requested 1, supported [2]`

所以用 `peer negotiated 1` / `lower version` 精确匹配。

## 3. request handler 内不能直接 await 另一个 request

测试 agent 最初在 `PromptRequest` handler 里直接
`connection.send_request_to(Client, permission).await`——客户端显示了权限选项、respond
返回 Ok，但 agent 永远等不到 response（10 秒超时）。

**原因**：handler 的 future 占住了连接驱动，response 没机会被读取。

**解法**：把工作 `tokio::spawn` 到后台 task，handler 只做 `responder.respond(acceptance)`
然后返回。这样连接驱动保持可用，权限 response 能送达。

## 4. stdin 竞争

CLI 最初有两个 task 同时读 stdin：一个读用户 prompt，一个读权限选择。
快速输入时，权限提示出现前的输入会被当 prompt 发掉，权限选择拿不到。

**解法**：单一 reader task 读 stdin → 所有行送进一个 coordinator；coordinator 用
`tokio::select!` 同时监听 prompt channel 和权限请求 channel，维护一个
`pending_permission`：有 pending 时把下一行当权限选择，否则当 prompt。

## 5. 文本 chunk 是累积快照

opencode（v1）的 `agent_message_chunk` 按 `message_id` 带的是**到目前为止的累积文本**，
不是纯增量。如果每收到一条 entry 就整条打印，会重复整段历史。

**解法**：CLI 按 `message_id` 记已打印长度，只输出 `text[printed..]`。

## 6. spawn 配置要自己实现

SDK 的 `AcpAgentConfig` 只有 command / args / env，**没有子进程 cwd**。
而 t3code 的 `AcpSpawnInput` 明确区分 `spawn.cwd`（子进程工作目录）和会话 cwd。

所以 aacode 自己 `std::process::Command::spawn` + `ByteStreams` 接协议：

- `process_group(0)`：wrapper（`npx` / `uvx`）会留下真正的 agent，只杀直接子进程会 orphan
- 退出时 `kill(-pgid, SIGKILL)` 杀整组

## 7. session/close 失败不该致命

有些 agent 不实现 `session/close`。把它当清理步骤：失败只打 warning，
不让整个回合报错。

## 8. elicitation 为什么先 decline

v2 elicitation 有两种模式：

- `Form`：agent 给 JSON Schema，client 要动态渲染表单、校验、回传结构化值
- `URL`：引导用户去浏览器授权

当前自动 `decline`，协议合法，agent 走备选路径。opencode 这类主力 agent 用得少，
优先级低于「让一个 agent 好用」。
