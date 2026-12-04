# 远程访问最小版设计

> 日期：2026-11-29
> 前置判断见 [`remote-access-staging.md`](remote-access-staging.md)：先做「另一客户端连回来」。
> **2026-11-29 修正**：桌面端还在搭 iced 骨架、尚未接 ACP，不能作为 host 前提。
> host 改为独立进程，不依赖桌面端；桌面端以后只是 host 的一个客户端。

## 1. 目标与非目标

### 目标

人在外面（手机 / 另一台笔记本）能连回**家里那台正在跑 agent 的电脑**：

- 看到已有的会话列表与条目
- 发新 prompt，看到 agent 的流式输出
- 回应权限 / elicitation 请求
- 取消当前回合

### 非目标（最小版不做）

- 多设备集中管理（阶段 B）
- 公网可达 / T3 Connect 那种 relay+tunnel
- 在远端启动新的 agent 进程
- 离线消息队列、推送通知
- 桌面端集成（它还没接 ACP，不阻塞本设计）

## 2. 形态（修正后）

```text
远端客户端（先做 CLI，未来手机 / 桌面端）
    │  WebSocket（LAN 或 Tailscale 直连）
    │  配对码认证
    ▼
aacode-server（独立进程，跑在家里那台电脑上，长期运行）
    │  ACP（进程内 acp_client）
    ▼
外部 agent（opencode acp / 其它 ACP server）
```

关键判断：

- **host 是独立进程，不是桌面端**。它内部跑 `acp_client` 连外部 agent，对外提供 WebSocket。
- 桌面端以后接进来时，也只是 host 的另一个客户端——和远端 CLI 地位相同。
- 这样最小版**不依赖 GUI 进度**，现在就能做；也不需要「桌面端先接 ACP」这个前提。

这更接近 t3code 的架构：server 跑 agent，多个客户端连 server。区别是我们最小版只做单机 + LAN/Tailscale。

## 3. 组件

### 3.1 `aacode-server`（独立二进制，新 crate）

- 内部用 `acp_client` 跑一个或多个 ACP 会话（最小版一个）
- 监听：`0.0.0.0:{port}`，默认端口 **19999**（不与 t3code 的 3773 冲突）
- 一台设备只起一个 server：同机引导文件 `local_server.json` 按这个假设设计
- 传输：**axum** 统一承载 HTTP + WebSocket（`/ws` 双向流式推 entry，`/healthz` 健康检查）
  - 不用裸 `TcpStream` 手搓升级：后续 REST 端点、静态资源、CORS、graceful shutdown
    都挂在同一个 Router 上。对照 t3code：Node http + Effect `HttpRouter`/`HttpApi`
    + Effect RPC，同样是「HTTP 框架 + WebSocket 升级」而非裸 socket
  - TLS 交给反代/Tailscale Serve，server 本身不终止 TLS
- 生命周期：独立进程，关掉桌面端/远端不影响它（这是相对「桌面端当 host」的优势）
- 不依赖 iced

### 3.1.1 server 身份（`/environment`）

对齐 t3code 的 `/.well-known/t3/environment`：未认证的轻量描述端点，客户端配对前可读：

```json
{ "environment_id": "uuid", "label": "...", "platform": "linux",
  "version": "0.1.0", "protocol_version": 15,
  "auth": { "policy": "remote-reachable",
            "bootstrap_methods": ["one-time-token"],
            "session_methods": ["browser-session-cookie", "bearer-access-token"],
            "session_cookie_name": "aacode_session_19999" } }
```

`environment_id` 原子落盘（`AACODE_SERVER_ID` 或 `{config_dir}/aacode/environment_id`），跨重启稳定。
用途：客户端连接目录的 key、多 route 重连时确认还是同一台 server、协议版本不兼容时
明确报错。server 自身不知道其它 server 的存在。

**不在这里声明能力**：一个 server 可连多个 agent，fork / 会话导入 / steering 由目标
agent 决定，客户端按 `AcpConfigurationProbeResult` 逐 agent 降级。

### 3.1.2 项目（命名后的工作目录）

项目是 server 端实体，路径只在 server 所在设备上解释（对齐 t3code 的 environment 模型）。
客户端 Add Project 时必须指定目标 server；单 server 时 UI 跳过选择。

- 存储：`{config_dir}/aacode/projects.json`（`AACODE_PROJECTS` 可覆盖），原子写
- 协议：`ProjectList` / `ProjectAdd { path, title }` / `ProjectBrowse { path }`
- `ThreadNew { agent, project_id }` —— cwd 从项目取，客户端不再裸传路径
- `recent` 不存字段：从会话活跃度（内部 thread id）推导，对齐 t3code
- 导入会话时按 cwd 匹配项目，没有就自动建（t3code onboarding 扫描的简化版）
- `ProjectBrowse` 是远程 GUI 选路径的必要端点；同机 GUI 也可用原生目录选择器

### 3.2 配对与认证

- host 启动生成配对码（6 位短码）
- 远端输入短码建立 WebSocket 连接，换一个 token
- 后续消息带 token
- 最小版不做设备审批 / 撤销
- 客户端身份随 `AuthResult.client_id` 下发；`ThreadCreated.origin` 让客户端只把
  自己发起的 `/new` `/fork` 设为当前会话（导入只登记，不自动进入）
- 认证时客户端把自己的 cwd 带上（`Auth.cwd`）：同设备时它就是默认目录；server
  校验绝对路径且真实存在后才采纳，否则回退到 server 启动目录。这样
  `/new <agent>` 省略 cwd 时用 CLI 当前目录，远端设备路径不存在则明确用 server 目录。

**安全边界**：LAN/Tailscale 是私有网络；配对码是第二道门。不暴露公网。

### 3.3 client↔host 协议（不用 ACP）

会话元信息 `ThreadMetadata { thread_id, agent, cwd, title, archived }` 随
`ThreadListed` / `ThreadCreated` 下发。导入的会话 `archived = true`，CLI 分开列，
用 `/use <id>` 切换当前会话（当前会话是客户端本地概念，server 不持有）。

会话的 cwd 是一等参数：`ThreadNew { agent, cwd }`，交互流程是**先选工作目录、再选
agent**；也可 `/new <agent> <cwd>` 一次传入。server 校验 cwd 必须是绝对路径且真实存在，
不静默回退到启动目录。导入的会话用 `SessionInfo.cwd`（该会话自己的工作目录）登记。

ACP 是 client↔agent 协议，这里需要 client↔host 的「UI 同步协议」：

| 方向 | 消息 | 载荷 |
|---|---|---|
| client → host | `thread.list` | — |
| host → client | `thread.listed` | thread id / title / 状态 |
| client → host | `thread.prompt` | thread id + prompt 文本 |
| host → client | `entry.append` | thread id + `ThreadEntry` |
| host → client | `permission.request` | thread id + `PermissionPrompt` |
| client → host | `permission.decision` | thread id + `PermissionDecision` |
| host → client | `elicitation.request` | thread id + `ElicitationPrompt` |
| client → host | `elicitation.decision` | thread id + `ElicitationDecision` |
| client → host | `thread.cancel` | thread id |

载荷**直接复用 `acp_client` 的领域类型**——「领域层只认 v2、边界做适配」的红利：
本地 UI、远端 CLI、未来桌面端看到的东西完全一样。

### 3.4 远端客户端（先做 CLI）

复用 `aacode-cli` 的 REPL 交互逻辑，加一个 `remote` 子命令：

```bash
aacode-cli remote --host 192.168.1.10:19999 --code K7QM2
# 进入 REPL，体验与本地 acp 模式一致
```

这样最小版能验证完整链路，不依赖手机 app / 桌面端先做完。

## 4. 数据流

```text
远端 REPL 输入 prompt
    → WebSocket thread.prompt
    → host 的 acp_client 发 ACP session/prompt
    → agent 推 session/update
    → acp_client 投影成 ThreadEntry
    → host 按订阅推送 entry 给打开过该线程的客户端
```

权限 / elicitation 同理：agent 请求经 `acp_client` channel 到 host，host 推给打开该线程的客户端；
最小版不做仲裁，第一个回的 decision 生效。

## 5. 阶段

1. `aacode-server`：spawn agent + WebSocket + 配对码 + 单会话
2. `aacode-cli remote`：连 host 的 REPL
3. 验证：本机 CLI 与远端 CLI 同时连一个 host，看到相同条目、都能发 prompt
4. 以后：桌面端作为另一个客户端接入（不改 host）


## 8. t3code 的架构参照（2026-11-29 补充）

事实来源：`t3code:docs/internals/01_architecture.md` / `05_remote.md` /
`09_connection-runtime.md` / `03_providers.md`。

### server 形态

t3code 的 server 是**独立进程**，由桌面端 spawn 和管理：

```text
node:child_process spawn /electron /server/bin.mjs --bootstrap-fd 3
```

- 独立进程隔离 native 模块崩溃风险（架构文档明确 native 不能进 Electron main 启动路径）
- 桌面端管生命周期：启动、健康探测、SIGTERM + force-kill
- **桌面端关最后一个窗口会停掉它自己的 server**；要长期运行得用 `t3 service install`
  或手动 `t3 serve`

这印证我们的判断：**host 必须是独立进程**，执行归属不能在 UI 里。
「谁 spawn 它」是后续问题——桌面端 / CLI / 后台服务都可以 spawn，不影响执行模型。

### 主人的几个机制（值得吸收）

1. **执行归属**：provider 进程、终端、Git、checkpoint、项目文件都在 server。
   远端客户端**绝不用自己的文件系统/凭证替代环境的**。对应我们：host 拥有 agent 进程和会话状态。
2. **一条边界**：`contracts` 是独立版本化的 client↔server wire 边界；web/desktop/mobile 共用
   `client-runtime` 的连接管理。我们最小版直接用领域类型当载荷，是有意的技术债。
3. **单一重试 owner**：transport 重试只有 supervisor 一个 owner，避免多个重连循环打架；
   HTTP 凭证刷新失败不拆健康 socket。
4. **路由不可信**：direct/Tailscale/SSH/T3 Connect 只是到达 server 的方式，执行模型不变；
   路由是「不可信提示」，必须验证对端是期望的 environment 才发凭证。
5. **provider 严格 ACP**：非一方 agent 严格走规范，缺失能力让 orchestration 优雅降级，
   不加 vendor hack。我们已按这个方向做（v1/v2 降级、能力降级）。
6. **结算分离**：provider turn 结束 与 follow-up 结算是两个里程碑；客户端只渲染持久化状态，
   不从本地时钟推导。

### 与本设计的对应

| t3code | aacode 最小版 |
|---|---|
| `apps/server` 独立进程 | `aacode-server` 独立进程 |
| `client-runtime` 跨端共享 | `acp_client` 领域类型跨端复用 |
| `contracts` 版本化 wire | 最小版直接用领域类型（债） |
| direct / relay 路由 | LAN / Tailscale direct（最小版） |
| background service 长期运行 | 最小版不做，靠 host 进程常驻 |

## 6. 开放问题（设计阶段不决定）

- 并发 prompt 仲裁
- 配对码有效期 / 重连 token 过期
- 断线重放：客户端错过 entry 怎么补
- 多会话支持（最小版一个）

## 7. 与其他文档的分工

| 文档 | 回答的问题 |
|---|---|
| 本文 | 远程最小版的组件、协议、数据流（host 独立进程） |
| [`remote-access-staging.md`](remote-access-staging.md) | 为什么先做这个 |
| [`acp-cli-usage.md`](acp-cli-usage.md) | aacode-cli 用法 |
| [`acp-interop-notes.md`](../compare/acp-interop-notes.md) | ACP 协议踩坑 |
| `t3code:docs/user/remote-access.md` | t3code 远程访问事实 |

## 4. GUI 客户端（桌面端）

- `aacode_contracts`：client↔server 协议共享 crate，server / CLI / GUI 只依赖一份
- `aacode_transport`：`/environment` 探测与协议版本校验、WebSocket 握手与命令/事件通道
- `aacode_connection`：连接目录（多 server，按 server_id 分键）、凭据库、唯一重连 supervisor
- 桌面端 `server_client.rs` 把长连接变成 iced `Subscription<Event>`：
  `Connected { descriptor, outgoing }` / `Host(ServerFrame)` / `Disconnected`
- App 在 update 里用 `outgoing.send(ClientMethod)` 发方法；订阅流驱动侧边栏
  线程列表、主区状态与聊天行。Add Project 浮层的 "Open Remote Folder" 现在打开
  host + 配对码输入浮层
- 单 server 时无需选 server；多 server 的连接目录为后续扩展留好形状

### GUI 左栏：项目 → 会话

左栏按 server 的项目分组渲染（Zed 式）：项目标题行 + 缩进的会话行。
本地 Add Project 选目录后立即登记到左栏（未连 server 时是本地占位），
连上 server 后补报 `ProjectAdd`，由 server 项目快照接管；会话按
`ThreadMetadata.project_id` 归到对应项目。点项目标题可折叠/选中，
New Thread 用当前项目 + 当前 agent 发 `ThreadNew`。

### 壳 / 线程增量协议（协议 v4，对齐 t3code 的应用事件日志）

- 只有两种帧：客户端 `ClientRequest { request_id, method }`；服务端
  `ServerFrame::Response { request_id, result }` 与 `ServerFrame::Stream { request_id, item }`。
  订阅方法的 `request_id` 就是那条流的 id。请求的应答（含错误）只回发起方，
  错误不再混进全局推送。
  （v10 起客户端帧是 `ClientFrame` 枚举，另含 `interrupt` / `ack` / `ping` 控制帧，
  服务端多一个 `ServerFrame::Pong`；数据帧形状不变。）
- 订阅：`SubscribeShell { after_sequence, request_completion_marker }` 收项目与线程壳；
  `SubscribeThread { thread_id, after_sequence, ... }` 收该线程的条目与回合事件。
  首帧是 `snapshot`（`ShellSnapshot` / `ThreadSnapshot` 带 `snapshot_sequence`），之后是带
  序号的增量；带 `request_completion_marker` 时以 `synchronized` 收尾。
- server 配置另开一条流：`SubscribeServerConfig`，对齐 t3code 的 `subscribeServerConfig`。
  **第一项一定是 `snapshot { config }`**（整份配置，也是重连的基准），之后按「变化的来源」
  分开：目前只有 `agent_provider_statuses { agents }`（探测结果整份覆盖）。
  这条流没有游标、没有重放，也**没有版本号**：顺序由连接保证，内容没变 server 根本不发
  （对齐 t3code 的 `changesWith` 去重）。agent 列表因此不进出壳流，也不落事件日志。
- 游标：壳一条命名空间（`EventLog::append_shell` 分配），每线程一条（`AcpThread::revision`
  分配，与条目同源，所以两类事件不会错序）。客户端持有 `shell_sequence` 与每线程
  `last_sequence`：`≤ last` 丢弃、`== last+1` 应用、`> last+1` 视为缺口 →
  带 `after_sequence: Some(last)` 重订阅。
- 重放预算：壳缺口 ≤ 1000 条且载荷 ≤ 8MB；线程 ≤ 128 条且 ≤ 2MB。超出预算、游标超前
  （换进程后日志从 0 开始）或已被裁剪，一律回 `snapshot-required`，客户端重发不带游标的
  订阅拿快照。日志只在内存、按条数/字节有界裁剪：条目归 agent 所有，进程重启后必然回快照，
  不必落盘。
- 背压：每连接一条有界队列（1024），发不进去说明客户端跟不上，直接摘除连接，
  由重连 + 订阅快照自愈，不再静默丢消息。
- 订阅是两段式的：server 先登记流（实时事件进缓冲），再准备历史（快照或重放）并在同一把锁内
  一次 flush，客户端看到的顺序永远是「快照 → 重放 → 实时」。
- 修改类方法只回 `Ack`，状态变化走壳流；`ThreadNew` / `ThreadFork` 回
  `ResponseValue::ThreadCreated`、`WorktreeCreate` 回 `WorktreeCreated`——只发给发起方，
  「origin」不再作为字段存在。

## 5. 启动自动连接（对齐 t3code）

t3code 的做法：`registry.start` 启动时把 catalog 中所有已启用 environment **并行**
交给各自的 supervisor；supervisor 在后台 fiber 里持续连接，失败按 1s→300s 指数退避
+ 抖动重试，稳定 30s 后重置退避；配对码一次性，换来的 bearer/DPoP token 存 catalog，
下次启动直接复用（DPoP 还能自续期）。状态有 connecting/backoff/connected/blocked 等。

我们的简化版：

- server 除了每次启动的 6 位配对码，还持久化一个长效 token（`AACODE_SERVER_TOKEN` 可覆盖）
- `AuthResult.access_token` 下发；客户端存进 `ConnectionCatalog`，下次启动后台自动连接
- GUI 启动时从目录找带 token 的 server 自动连；连接断开后台按 1s→300s 退避重试，
  认证失败视为 blocked、停止重试并提示重新配对
- 目前只自动连一个 server；t3code 的多 environment 并行连接留给后续

### 桌面端自启本机 server（ACP-only）

对齐 t3code 的 DesktopBackend：桌面端启动时调用 `local_server::ensure_local_server()`：

- 若 `local_server.json` 存在且端口可达 → 直接复用，不重复启动
- 否则 spawn `aacode-server up --port=19999 ...`，最多等 15s 直到引导文件出现
- 子进程 stdout/stderr 接 null（不继承桌面端管道），挂在 static 里由 `App::drop` 清理
- **只支持 ACP**：不会猜用哪个 agent，必须显式配置
  `~/.config/aacode/agents.json`、`AACODE_AGENTS` 或 `AACODE_AGENT`；缺失就明确报错
- 一台设备只起一个 server：引导文件按这个假设设计

### agent 配置与自动探测

对齐 t3code 的调研结论：它**没有通用本机自动发现**——ACP Registry 是远端目录供用户选，
本地 command 要手填；内置 provider 只是预置 slot + PATH 被动探测。我们的简化版：

- `agents.json` / `AACODE_AGENTS` / `AACODE_AGENT` 是可选覆盖
- 没有显式配置时，server 从 PATH 探测常见 ACP 命令（opencode / glm-acp-agent /
  codex-acp / claude-acp 等），只登记启动命令，**不按 agent 名写任何协议分支**
- 一个都没找到时明确报错，不让 GUI 假连接
- 实测：无配置启动 server 自动发现 opencode + glm-acp-agent；GUI 无 env 也能自启并连接

### server 不依赖 agent 存在

对齐 t3code：ACP Registry driver `hasDefaultInstance: false`，server 没配 agent 也正常启动，
UI 显示「Set up an agent」空状态。我们现在也一样：

- PATH 探测不到、且没有 `agents.json` 时 server 照常启动，`/agents` 返回空
- 协议加 `AgentAdd { command, args, name }` / `AgentAdded`，运行时添加并写回配置（0600）
- CLI `/agent add <command> [args...]`；GUI 收到 `Agents` 空列表显示提示
- 实测：空 agent 配置启动 → 添加 opencode → 广播生效

### ACP config options（模型选择的数据链路）

对齐 Zed：模型不是独立协议概念，而是 `SessionConfigOption` 里 `category:"model"` 的 select。

- `acp_client/config_options.rs` 把 schema 的 select/boolean/分组投影成 serde 领域类型
- `session/new` / `session/load` / `session/fork` 响应的 `configOptions` 立即回调；
  `session/update` 的 `config_option_update` 同样回调（整体替换，不 merge）
- server 把每个 session 最新的 options 存在注册表，`ThreadList` 时重放给新客户端
- 协议：`ThreadConfigOptions` 事件 + `ConfigOptionSelect` 命令；
  acp_client 用 `session.set_config_option` 发出，响应/更新整体替换
- 假 agent 声明 m1/m2 两个模型；实测重连重放 + `/model m2` 切换成功
