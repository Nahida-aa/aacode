# ACP config option category、Zed Profile 与 CodeBuddy 控件

> 只记事实，不做取舍。核对日期：2026-12-01。
> 对照源码：`agent-client-protocol-schema` 1.21.2（`~/.cargo/registry/src/`，见 `Cargo.lock`）、
> Zed（`/home/aa/repos/ide_ls/learn_ls/zed`）、CodeBuddy Code 全局安装
> （`/home/aa/.bun/install/global/node_modules/@tencent-ai/codebuddy-code`，bundle `dist/codebuddy.js`
> 与该包的 `dist/web-ui/docs/cn/cli/acp.md`）、aacode `packages/acp_types/src/config_options.rs`。
>
> 问题来源：三处都有「模式/档案/配置开关」之类的选择器，容易混为一谈。本文把
> **协议原生 category**、**agent 通过 `Other(String)` 下发的会话配置**、
> **客户端本地 settings 层的档案（profile）** 三类逐一对上。

## 结论速览

| | 协议层 | 传输形态 | 主键 | 谁拥有 |
|---|---|---|---|---|
| ACP config option category | `SessionConfigOptionCategory` enum（原生） | `SessionConfigOption.category` | `id`（不是 category） | 协议 / agent |
| Zed Profile selector | **与 ACP 无关**，Zed 自有 settings 层 | 本地 settings 文件 | profile id | Zed 客户端 |
| CodeBuddy sandbox / multitask | `Other(String)` 合法扩展 category | 标准 `SessionConfigOption` | `id` | CodeBuddy agent（会话状态） |
| CodeBuddy permission mode | 原生 `Mode` category | 标准 `SessionConfigOption` | `id` | CodeBuddy agent（会话状态） |

---

## 一、ACP config option category 是协议原生 enum

schema 1.21.2 的 `SessionConfigOptionCategory`（`src/v2/agent.rs:3993-4016`）定义：

```rust
#[non_exhaustive]
pub enum SessionConfigOptionCategory {
    Mode,
    Model,
    ModelConfig,
    #[cfg(feature = "unstable_speed_config_category")]
    Speed,
    ThoughtLevel,
    #[serde(untagged)]
    Other(String),
}
```

- 变体：`Mode` / `Model` / `ModelConfig` / `Speed`（**UNSTABLE，feature-gated**）/
  `ThoughtLevel` / `Other(String)`（`src/v2/agent.rs:3993-4016`）。
- v1 同构（`src/v1/agent.rs:3848-3870` 起，同组变体与注释）。
- 协议注释明确（v2 `src/v2/agent.rs:3977-3988`）：category 只用于 **UX 区分**
  （快捷键、图标、位置），**MUST NOT be required for correctness**；客户端必须
  优雅处理缺失或未知 category。
- 同一段注释规定：`_` 前缀的 category 名是 **实现扩展保留**，非 `_` 前缀由 ACP 规范保留
  （`src/v2/agent.rs:3980-3982`；v1 同注释 `src/v1/agent.rs:3848-3850`）。
- 协议自带测试验证自定义 category 能 round-trip：`_my_custom_category` 反序列化为
  `Other(...)`，再序列化回原字符串（`src/v2/agent.rs:8824-8844`）。

### aacode 的投影

`packages/acp_types/src/config_options.rs:31-39` 的 `ConfigOption.category: String` 是
**协议值的字符串投影**：

- `category_name()`（`config_options.rs:54-65`）把原生 `Model` / `Mode` / `ModelConfig` /
  `ThoughtLevel` 映射为 `"model"` / `"mode"` / `"model_config"` / `"thought_level"`；
- `Other(name)` 原样透传名字（`config_options.rs:62`）；
- `Speed` 在该 schema crate 版本里仍是 feature-gated 的 UNSTABLE 变体，线上值落到
  `Other("speed")`，因此拿到 `"speed"` 字符串（`config_options.rs:60-62`）；
- `None` / 未知变体落到 `"other"`（`config_options.rs:63-64`）。

这不是另立一套 enum，而是把协议 enum 投影成可序列化的字符串表示，供缓存与 UI 使用。
server 侧按 category 找 model 选择器即是这种用法（`packages/apps/server/src/thread_store.rs:163`）。

---

## 二、Zed Profile selector 与 ACP 无关

### 2.1 Profile 是 Zed 自有 settings

Zed 的 profile 定义在 `crates/agent_settings/src/agent_profile.rs`：

- `AgentProfileSettings`（`agent_profile.rs:104-111`）字段：`name`、`tools`、
  `enable_all_context_servers`、`context_servers`、`default_model`；
- 内置 profile：`write` / `ask` / `minimal`（`agent_profile.rs:17-24`，`builtin_profiles`）；
- `create()` 写用户 settings 文件：`update_settings_file(fs, cx, ...)`（`agent_profile.rs:45-83`，
  其中 `save_to_settings` 调用在 `:80`）；
- `available_profiles()` 从 `AgentSettings::get_global(cx).profiles` 读（`agent_profile.rs:91-98`）。

这些都走 Zed 的 `settings` 框架，**不经过 ACP 协议消息**。

### 2.2 只挂 Zed 原生 agent

`crates/agent_ui/src/conversation_view.rs:1821-1829`：

```rust
let profile_selector: Option<Rc<agent::NativeAgentConnection>> =
    connection.clone().downcast();
let profile_selector = profile_selector
    .and_then(|native_connection| native_connection.thread(&session_id, cx))
    .map(|native_thread| {
        cx.new(|cx| ProfileSelector::new(Arc::new(native_thread), self.focus_handle(cx), cx))
    });
```

先 `downcast::<NativeAgentConnection>()` 成功，才构造 `ProfileSelector`：
**外部 ACP agent 拿不到这个组件**。`NativeAgentConnection` 是 Zed 自带的
`zagent` 连接类型，不是 ACP 通用连接。

### 2.3 消息编辑器的 config option UI 里没有 Profile category

`crates/agent_ui/src/config_options.rs:35-48` 的 `toolbar_category()` 只认：

- `Select` 的 `Model` / `ThoughtLevel` / `Mode`（`config_options.rs:40-46`）；
- `Boolean` 的 `Speed`（`config_options.rs:47`）。

其余返回 `None`。`split_config_options()` 把 toolbar 排序为
`[Speed, ThoughtLevel, Mode, Model]`（`config_options.rs:50-76`，数组在 `:68`）。
这里**没有 Profile category**，也没有任何从 profile 派生 config option 的路径。

Profile selector 是独立组件：`ThreadView` 有独立字段
`profile_selector: Option<Entity<ProfileSelector>>`
（`crates/agent_ui/src/conversation_view/thread_view.rs:752`），并由
`ToggleProfileSelector` action 驱动（`thread_view.rs:14429`、`:14443-14444`），
与 config option toolbar 完全分离。

### 2.4 一处 tooltip 小瑕疵

`config_options.rs:635-641`：`Mode` 分类的 tooltip「Change Mode」却绑定了
`ToggleProfileSelector` 的 keybinding（`:639`）。这是 UI 文案/快捷键展示的小错，
**不表示 Mode 就是 profile**——两处仍是不同组件、不同数据源。

---

## 三、CodeBuddy Code ACP 的三个控件（都是标准 ACP SessionConfigOption）

依据：全局安装包 `dist/codebuddy.js`（bundle）与包内文档
`dist/web-ui/docs/cn/cli/acp.md`。bundle 被压缩到少量超长行，用 grep 定位。

### 3.1 sandbox

bundle `dist/codebuddy.js:56` 中：

```
type:"select", id:"sandbox", name:"Sandbox",
description:"Run shell commands inside the sandbox-cli isolation layer",
category:"sandbox", currentValue: ef?"true":"false",
options:[{value:"true", name:"Sandbox Environment", ...},
         {value:"false", name:"Local Environment", ...}]
```

- `type: "select"`、`id: "sandbox"`、`category: "sandbox"`；
- 选项 `true` = **Sandbox Environment**，`false` = **Local Environment**。

按协议 enum，`"sandbox"` 不在原生变体里，落入 `Other("sandbox")`——**合法的
实现扩展 category**（虽然没用 `_` 前缀，协议注释说非 `_` 前缀保留给 ACP 规范，但
`Other(String)` 本身可解码，客户端按「未知 category 优雅忽略」处理即可）。

### 3.2 permission mode

bundle `dist/codebuddy.js:56`：

```
type:"select", id:"mode", name:"Permission Mode",
description:"Controls how the agent requests permission before making changes",
category:"mode", currentValue: eA.permissionModeSubject.getValue()||"default",
options: default, acceptEdits, plan, auto, dontAsk, bypassPermissions, fullAccess
```

- `id: "mode"`、`category: "mode"` → **原生 `Mode` category**；
- 选项值：`default` / `acceptEdits` / `plan` / `auto` / `dontAsk` /
  `bypassPermissions` / `fullAccess`。

### 3.3 multitask

文档 `dist/web-ui/docs/cn/cli/acp.md:206-264`：

- 会话级 boolean overlay，`id === "multitask"`（`:222`、`:227`），
  `type: "boolean"`，`category: "_codebuddy.ai/multitask"`（`:230`）；
- 文档明确 **"The category is metadata, not a primary key"**（`:222`，中文
  「`category` 是元数据……**不是主键**」），客户端按 `id` 识别，正确性只依赖
  `id` / `type` / `currentValue`（`:235`）；
- 写入走标准 `session/set_config_option`（`:237-264`）；
- 另有兼容方言 `session/set_multitask`（`:268-292`，方法名常量见 bundle
  `dist/codebuddy.js:7904`）。

bundle 中该 option 以 `category:"_codebuddy.ai/multitask"` 出现
（`dist/codebuddy.js:1980`）；`_` 前缀正是协议保留给实现扩展的命名
（v2 `src/v2/agent.rs:3980-3982`）。

### 3.4 category 合规性小结

| 控件 | id | category | 协议归类 |
|---|---|---|---|
| permission mode | `mode` | `mode` | 原生 `Mode` |
| sandbox | `sandbox` | `sandbox` | `Other("sandbox")`，未知 category 优雅忽略 |
| multitask | `multitask` | `_codebuddy.ai/multitask` | `Other(...)`，`_` 前缀为协议保留扩展 |

三者主键都是 **id**，不是 category。

---

## 四、对照表

| 维度 | 协议原生 category | Zed Profile | CodeBuddy sandbox / multitask |
|---|---|---|---|
| 定义位置 | ACP schema enum | Zed `AgentProfileSettings` | agent 运行时下发 |
| 载体 | `SessionConfigOption.category` | 本地 settings 文件 | `SessionConfigOption`（标准协议消息） |
| 是否经过协议 | 是 | **否** | 是 |
| 客户端可否发现 | 随 option 下发 | `available_profiles()` 读本地 settings | 随 `configOptions` 下发 |
| 选择器归属 | config option toolbar | 独立 `ProfileSelector` 组件 | config option toolbar |
| 主键 | `id` | profile id | `id` |
| 未知值处理 | `Other(String)` / 忽略 | 自定义 profile 写 settings | 客户端必须消化未知 category |

---

## 五、结论与对 aacode 的启示

1. **三类东西要分清**：
   - (a) 协议原生 config option category（`Mode` / `Model` / `ThoughtLevel` / …）；
   - (b) agent 通过 `Other(String)` 下发的会话配置（sandbox / multitask）——
         **合法**，是 agent 的会话状态，走标准 `session/set_config_option`；
   - (c) 客户端本地 settings 层能力（Zed Profile）——**不经过协议**。

2. **不要为 profile 找 ACP category，也不要发明 `Other("profile")`**。
   Zed 的事实证明 profile 是独立组件：`downcast::<NativeAgentConnection>()` 成功后才挂
   （`conversation_view.rs:1821-1829`），config option toolbar 里没有它
   （`config_options.rs:35-48`）。profile 若要做，应作为本地 settings 层能力，
   与 config option 渲染管线分开。

3. **aacode 现有按 category 渲染方向正确**：`ConfigOption.category: String`
   （`config_options.rs:31-39`）是协议 enum 的字符串投影，原生值映射为 `"mode"` /
   `"model"` 等，`Other(name)` 原样透传（`:54-65`）。对未知 category 安全忽略即可；
   识别具体控件应看 `id`（如 CodeBuddy 文档明确「category 不是主键」，
   `acp.md:222`）。
