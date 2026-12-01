# 线程父链接的字段命名（parent / source / origin）

> 状态：pending（当前实现用 `parent`，不阻塞实施）
> 日期：2026-12-02
> 关联：[`../plan/agent-switch-handoff.md`](../plan/agent-switch-handoff.md) §2.3

## 背景

两种来源都要记「本线程从哪来」：

- **普通 fork**：同 agent，ACP `session/fork`，父子是真正的树状关系；
- **handoff**：跨 agent 新建线程，把父线程的历史摘要作为第一条 prompt，语义是「延续」而非「分叉」。

## 当前选择

```rust
pub struct ParentThread {
    pub thread_id: String,
    pub relation: ThreadRelation, // Fork | Handoff
}
```

字段名 `ThreadMetadata.parent` / `StoredThread.parent`。理由：直接对齐 t3code 的
`parentThreadId` + `relationshipToParent`（`orchestrationV2.ts:233-240`），也接近
Zed `DbThreadMetadata.parent_session_id`（`crates/agent/src/db.rs:32`），对照源码时不用二次翻译。

## 备选与权衡

| 命名 | 理由 | 问题 |
|---|---|---|
| `parent` | 与 t3code / Zed 一致；fork 语境最常用 | handoff 不是严格树状父子，语义略宽 |
| `source_thread` / `SourceThread` | 「源线程」，对 fork 与 handoff 都中性 | 不是常见说法，没有先例可对照 |
| `origin` / `origin_thread` | git 语境里常见 | 仓库里 `origin` 已被 git 远端占用（`origin/HEAD`、`origin/main`），且 `origin` 只是默认远程名，不是 fork 术语 |
| `forked_from` | GitHub 的说法 | 只覆盖 fork，覆盖不了 handoff |

## 何时重新评估

- 需要区分更多关系（subagent / side chat / workflow step）时；
- 需要展示 lineage 树、按来源分组、或沿链回溯 root 时；
- 若 `parent` 与项目/仓库的 `parent` 概念产生实际混淆。
