# ACP `config_options` 数据结构与模型列表来源

权威来源：`agent-client-protocol-schema` crate（本机 1.12.0，`~/.cargo/registry/src/`），
v1 在 `src/v1/agent.rs`、v2 在 `src/v2/agent.rs`。本文记录核实过的事实，
不把生态约定当成协议规范。

## 1. v1 `SessionConfigOption`

```rust
#[serde(rename_all = "camelCase")]
pub struct SessionConfigOption {
    pub id: SessionConfigId,                              // 唯一 id
    pub name: String,                                     // 显示名
    pub description: Option<String>,
    pub category: Option<SessionConfigOptionCategory>,    // 仅 UX 语义提示
    #[serde(flatten)]
    pub kind: SessionConfigKind,                          // 类型特定字段，摊平到顶层 JSON
    #[serde(rename = "_meta")]
    pub meta: Option<Meta>,                               // 扩展位，不得假设其内容
}
```

v1 的 `SessionConfigKind`（`v1/agent.rs:2430`）：

```rust
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionConfigKind {
    Select(SessionConfigSelect),
    Boolean(SessionConfigBoolean),
}
```

`SessionConfigSelect`（`v1/agent.rs:2360`）：

```rust
#[serde(rename_all = "camelCase")]
pub struct SessionConfigSelect {
    pub current_value: SessionConfigValueId,   // JSON 里是 currentValue
    pub options: SessionConfigSelectOptions,   // Ungrouped(Vec<..>) | Grouped(Vec<..>)
}
```

**关键澄清**：`currentValue` 不是 `SessionConfigOption` 自己的字段，而是
`#[serde(flatten)] kind` 里的 `SessionConfigSelect.current_value` 摊平到顶层 JSON
的结果。`type: "select"` 是内部 tag，`currentValue`/`options` 是 flatten 的内容。

v1 的 `SessionConfigSelectOptions` 支持分组（`Ungrouped` / `Grouped`），
每项是 `{ value, name, description?, _meta? }`。

## 2. v2 的差异

v2 的 `SessionConfigOption`（`v2/agent.rs:2453`）字段基本相同，但：
- id 字段叫 `config_id`（JSON 为 `configId`），不是 `id`
- `category` 枚举含 `Mode` / `Model` / `ModelConfig` / `ThoughtLevel` / `Other(String)`
- `SessionConfigKind` 多一个 `Other(OtherSessionConfigKind)` 变体
- `SessionConfigSelect.current_value` 是 `Option<SessionConfigValueId>`
- `SessionConfigSelectOptions` 也支持分组

`_meta` 与下划线开头的 category 值都是协议规定的扩展位：实现私有，
其它实现不得假设其内容，未知的非下划线值保留给未来协议版本。

## 3. `config_options` 出现在哪些消息里

ACP v1/v2 的 `NewSessionResponse` 都有 `config_options: Vec<SessionConfigOption>`；
另外 `SessionConfigOptionUpdate` 通知、`SetSessionConfigOption` 响应也会带完整列表。

注意 `config_options` 的 `category` 注释明确写 **"UX only"**——协议规定了结构，
但**没有规定** `category: "model"` 的 select 必须代表"模型目录"。
「从 model select 读模型列表」是 Zed / t3code / aacode 的**生态约定**，
不是 ACP 规范强制；agent 若不用此约定（或用下划线私有 category）就读不到。

## 4. CodeBuddy ACP 实际返回的原始数据（实测）

实测方式：spawn `/home/aa/.bun/bin/codebuddy-code --acp`，走 stdio JSON-RPC，
发 `initialize` + `session/new`（v1 需要 `mcpServers: []` 参数）。

`initialize` 响应 `protocolVersion: 1` —— **CodeBuddy 走 v1**。

`session/new` 响应的 `configOptions` 共 5 项（原始 JSON，节选）：

```json
[
  {
    "type": "select", "id": "mode", "name": "Permission Mode",
    "description": "Controls how the agent requests permission before making changes",
    "category": "mode", "currentValue": "default",
    "options": [
      { "value": "default", "name": "Always Ask", "description": "..." },
      { "value": "acceptEdits", "name": "Accept Edits", "description": "..." },
      { "value": "plan", "name": "Plan", "description": "..." },
      { "value": "auto", "name": "Auto", "description": "..." },
      { "value": "dontAsk", "name": "Don't Ask", "description": "..." },
      { "value": "bypassPermissions", "name": "Bypass Permissions", "description": "..." },
      { "value": "fullAccess", "name": "Full Access", "description": "..." }
    ]
  },
  {
    "type": "select", "id": "model", "name": "Model",
    "description": "Select the AI model to use for this session",
    "category": "model", "currentValue": "hy4flash",
    "options": [
      { "value": "hy4std",         "name": "Hy4",        "description": "x0.29 credits" },
      { "value": "hy4flash-free",  "name": "Hy4 flash",  "description": "x0.00 credits" },
      { "value": "hy4flash",       "name": "Hy4 flash",  "description": "x0.03 credits" },
      { "value": "deepseek-v4.1-flash", "name": "DeepSeek-V4.1-Flash", "description": "x0.11 credits" },
      { "value": "glm-5.4",        "name": "GLM-5.4",    "description": "x0.69 credits" },
      ...
    ]
  },
  {
    "type": "select", "id": "thought_level", "name": "Deep Thinking",
    "description": "Choose reasoning effort level for this session",
    "category": "thought_level", "currentValue": "enabled",
    "options": [
      { "value": "high", "name": "High", "description": "Deep reasoning" },
      { "value": "enabled", "name": "On (default)", "description": "Use the model default effort" }
    ]
  },
  {
    "type": "select", "id": "sandbox", "name": "Sandbox",
    "category": "sandbox", "currentValue": "false",
    "options": [
      { "value": "true",  "name": "Sandbox Environment", "description": "..." },
      { "value": "false", "name": "Local Environment", "description": "..." }
    ]
  },
  {
    "type": "boolean", "id": "multitask", "name": "Multitask",
    "description": "Coordinate detached workers while keeping the current agent mode",
    "category": "_codebuddy.ai/multitask", "currentValue": false
  }
]
```

`session/new` 响应还有协议外的顶层字段：`models`、`modes`、`multitaskOn`。
另外响应之前会先发一条 `session/update`（`config_option_update`）通知，
内容同样是这 5 项；我们的 probe 只读响应，忽略通知，结果一致。

注意 `name` 不唯一：`hy4flash-free` 和 `hy4flash` 都显示 "Hy4 flash"。
`value` 才是协议要求唯一的 id，所以 aacode 的模型列表显示 `value`。

## 5. aacode 的探测与投影链路

1. 桌面端连上 server 后对每个 Ready agent 发 `ClientMethod::Capabilities`。
2. server `acp_runtime::probe` 开临时 session：
   - v1：`NewSessionRequest` → `config_options` → 找 `Category::Model` 的 select
   - v2：`session/new` → `config_options` → 找 `category: "model"` 的 select
   - 候选值映射成 `AgentModelInfo { value, name, current }`
   - 再逐模型 `SetSessionConfigOption` / `set_config_option`（最多 24 个）读取
     每个模型专属 options（thought_level 等），最后恢复原模型
3. `acp_types::config_options::from_v1/from_v2` 把协议类型投影成
   `ConfigOption { config_id, name, description, category: String, kind }`。
4. `capability_cache` 按 spec 签名 + TTL 缓存；`models` 与 `model_options`
   分文件独立水合。
5. 桌面端 `apply_agent_capabilities` 生成 `UiModel`，
   `AgentPanel::rebuild_picker` 生成左栏 tabs + 右栏 rows 喂给 `ModelSelectorPopover`。
