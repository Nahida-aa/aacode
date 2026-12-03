# Thread 元数据与项目归属：Zed / t3code / aacode 对照

本文记录核实过的概念澄清，避免把测试夹具当成真实行为、把生态约定当成协议规范。

## 1. Zed 的 `WorktreePaths` 可以为空，但正常路径不会

Zed `ThreadMetadata`（`crates/agent_ui/src/thread_metadata_store.rs:350`）：

```rust
pub struct ThreadMetadata {
    pub thread_id: ThreadId,
    pub session_id: Option<acp::SessionId>,  // None = 草稿
    pub agent_id: AgentId,
    pub title: Option<SharedString>,
    pub updated_at: DateTime<Utc>,
    pub worktree_paths: WorktreePaths,       // 项目归属
    pub remote_connection: Option<RemoteConnectionOptions>,
    pub archived: bool,
}
```

`WorktreePaths`（`crates/project/src/worktree_store.rs:49`）= `paths + main_paths + delta_clones`，
有 `is_empty()` 方法，`WorktreePaths::default()` 是空的。

**但可以为空 ≠ 正常路径会为空**：
- `has_open_project()` = `project.visible_worktrees(cx).next().is_some()`（agent_panel.rs:3041）
- `new_thread()` 第一行 `if !has_open_project { return; }`（agent_panel.rs:1863）—— **无文件夹窗口开不了线程**
- `load_agent_thread` 同样有门禁（agent_panel.rs:3614）

所以正常创建的线程 `worktree_paths` 一定非空。空值只来自：
1. DB 迁移残留 / 反序列化失败 fallback 到 `WorktreePaths::default()`（thread_metadata_store.rs:229）
2. 测试夹具 `Project::test(fs, None::<&Path>, cx)` 手工构造（thread_metadata_store.rs:2855）

Zed 对空 worktree_paths 的防御：**默认 archived**，因为不会显示在侧边栏，用户可从 archive 恢复
（thread_metadata_store.rs:1374）。

**教训**：不要把测试夹具的构造方式当成真实 UI 行为。

## 2. 项目归属的三方对照

| | 归属字段 | 可否为空 | 说明 |
|---|---|---|---|
| Zed | `worktree_paths: WorktreePaths`（路径列表） | 技术上是，正常路径不为空 | 一个 workspace 可由多个 worktree 组成 |
| t3code | `projectId: ProjectId`（branded string）+ `workspaceRoot` + `trackedFolders` | `Optional` | 支持路径变化（"Project changed directories" 错误） |
| aacode | `project_id: Option<String>`（随机 `p{:x}`） | `None` | `ensure(path)` 按路径查找，同路径不新建；无改路径操作 |

aacode 的 `project_id` 对应 Zed 的 `WorktreePaths` / t3code 的 `ProjectId`，
是同窗口多项目分组所需的。Zed 的 `MultiWorkspace` 支持同窗口多 workspace，
所以"aacode 才有多项目"的说法是错的。

## 3. 草稿的表示

Zed：草稿和真实线程**统一用 `ThreadMetadata`**，`is_draft()` = `session_id.is_none()`。
草稿在 `ThreadMetadataStore` 里有元数据行（`is_draft()` 标记），侧边栏显示标题预览
（`draft_prompt_store::truncate_draft_label`：首行 + 折叠空白 + 截断 250 字符）。
有内容的草稿切走时从 `draft_thread` 槽移到 `retained_threads`，条目不消失；
空草稿丢弃。

aacode：草稿是**纯客户端**的，不在 server 下发的 `server_sessions` 里，
用 `retained_new_threads: HashMap<draft:N, (AgentPanel, project_id)>` 单独存。
`ThreadMetadata.session_id = None` 对应 Zed 的草稿语义，但草稿本身不进 ThreadMetadata。
侧边栏通过 `id.starts_with("draft:")` 分辨草稿行（不显示工作状态）。

## 4. 草稿线程跨 agent 选模型的已知不一致

aacode 的 `new_and_prompt()`（旧名 `send_draft_prompt`）在发送时：
- `take_pending_agent()` **丢弃**跨 agent 意图（注释：草稿没有父线程，跨 agent 待定选择不适用）
- 线程用 `self.sessions.selected_agent` 创建（连接时选的第一个 Ready agent，无 UI 入口改）
- `take_pending_model()` 保留模型 id

所以：草稿里通过 model picker 选了别的 agent 的模型 → UI 显示变了，
但发送时线程用默认 agent + 选中的模型 id——agent 和模型可能不匹配。
这与已有 session 的线程不同（那边 `cross_agent` 会走 `ThreadContinue` handoff）。
