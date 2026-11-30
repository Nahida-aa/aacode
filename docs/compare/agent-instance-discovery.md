# agent 提供商实例是怎么被发现的（aacode 现状 + T3 Code 对照）

> 日期：2026-11-30
>
> 前置问题：模型列表、会话列表的前提是"先知道有哪些 agent 实例"。
> 本文记录 aacode 的实例发现机制，并对照 T3 Code。

## 1. aacode：三来源合并 + TTL 探测 + revision 广播

`packages/apps/server/src/agents.rs:1-9` 的模块注释给出总纲：

> 两条来源，读时合并、写时只写前者：
> - `configured`：`settings.jsonc` 的 `agent_provider_instances` 段（用户意图，落盘）；
> - `discovered`：server 从 PATH 探测到的常见 ACP（只存内存，永不写回设置）。
> 探测由客户端请求驱动（`AgentList` / 改配置后），带 TTL 与 single-flight：
> 先回当前快照，后台探测完成且有变化时再广播一版 `revision` 更大的列表。

实际上源码里有**三**个来源（`AgentRegistry` 字段，`agents.rs:43-57`）：

| 来源 | 存储 | TTL | 说明 |
|---|---|---|---|
| `configured` | `settings.jsonc` 的 `agent_provider_instances` 段（落盘） | — | 用户意图，增删改都在这里 |
| `discovered` | 仅内存，`discover_local()` 扫 PATH | 10s（`PROBE_TTL`，`:27`） | 常见 ACP 命令，永不写回设置 |
| `index` | ACP Registry 索引（先磁盘缓存、后台刷新） | 600s（`INDEX_TTL`，`:29`） | 官方 CDN，按 id 解析 npx/uvx |

### 1.1 启动加载（不联网、不阻塞监听）

`agents.rs:60-79` `load()`：读配置 + 扫 PATH + 读 registry 磁盘缓存 → `merge()` 合并 →
`revision: 1`。文件/段不存在返回空列表（server 不依赖 agent 存在，对齐 t3code 空状态）。

### 1.2 PATH 探测候选（只是启动配置，不按名字写能力分支）

`packages/agents/src/config.rs:15-23`：

```rust
const CANDIDATES: &[(&str, &[&str])] = &[
    ("opencode", &["acp"]), ("glm-acp-agent", &[]), ("codex-acp", &[]),
    ("claude-acp", &[]), ("gemini-acp", &[]), ("auggie", &["acp"]), ("pi-acp", &[]),
];
```

### 1.3 ACP Registry（对齐 T3 的官方索引）

`packages/agents/src/registry.rs:1-5`：索引地址
`https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json`，
1MiB 上限（同 T3），只用 `distribution` 的 npx/uvx（不代下载 binary 归档），
拉不到回退上次缓存保证离线可用。`AACODE_ACP_REGISTRY_URL` 可覆盖（本地镜像/测试）。

`AgentSource::{Local, Registry}`（`packages/acp_client/src/agent_info.rs:11-19`）、
`AgentStatus::{Ready, NotFound, MissingRunner, Unprepared}`（`:21-33`）直接对齐 t3code 的
`source` / `inspect()` 状态机。`DistributionPreference::{Auto, Binary, Npx, Uvx}`（`:35-45`）。

### 1.4 请求驱动刷新（与 T3 模型目录刷新同构）

`agents.rs:116-145` `refresh()`：single-flight（`refresh_lock`）→ TTL 判断 →
PATH 重扫 / registry 索引重拉 → `rebuild()`。失败时保持旧索引（`agents.rs:137-140`
"让已解析的 agent 继续可用；失败也记时间，别每个请求都打网络"）。

**注意这和 [model-cache-freshness.md](model-cache-freshness.md) 里 T3 的模型目录刷新完全同构**：
TTL 门控 + single-flight + 先回快照 + 变化时广播 + 版本号（这里是 `revision`，那里是
`updatedAt`）。是我们项目内一致的缓存模式。

### 1.5 协议与客户端

- `ClientMessage::AgentProviderInstancesSet { instances }`（`protocol/src/lib.rs:62-63`）——
  写配置走这里，server 校验后写回 `settings.jsonc` 并热生效（`agents.rs:81-90` `set()`）；
- `HostMessage::Agents { agents, revision }`（`protocol/src/lib.rs:133`）——列表广播；
- 客户端 `connection.rs:239-259` 处理：用 `revision` 丢弃旧版本（"后台探测完成会再推一版：
  旧版本直接丢，别把界面刷回去"），保留当前选中 agent（若还在），否则优先选
  `AgentStatus::Ready` 的；
- `AgentList` / `AgentAdd` / `Capabilities` / `AgentListSessions` 命令由 server 处理
  （`agents.rs:182-245`）：能力只从 initialize 声明读
  （`probe_capabilities`，`agents.rs:181-185`），严格 ACP、不按名字分支。

## 2. T3 Code 的对照（待子代理复核补充）

> 待补：T3 的 Registry 安装 / 专用 provider 预置 / ServerProvider 快照同步链路。
> 已知线索：`docs/user/providers-acp.md:8-10` 说 Codex/Claude/Cursor/Grok/OpenCode/Pi/
> Antigravity 是专用 provider、不在 Registry 列表，需在 Settings → Providers 启用；
> `docs/user/welcome-page.md:85-91` 的首次导入覆盖 Claude/Codex/Pi。

## 3. 关键结论

1. **客户端不是"自己知道"agent 实例的**——它由 server 通过 `Agents` 事件下发快照，
   客户端只持有投影；
2. 实例的来源是"用户配置 + 本机 PATH 探测 + ACP Registry 索引"三者的合并，
   且严格区分 `local` / `registry` 两种 source；
3. 探测是请求驱动的，带 TTL + single-flight，先回旧快照、变化再广播（revision）；
4. 模型列表、会话列表都建立在这份实例列表之上——所以发现机制是整个能力链条的第一步。
