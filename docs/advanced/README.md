# 高级需求（advanced）

> 这里记录 aacode 作为 ACP 客户端的**差异化需求**，包括两类：
>
> 1. 多数客户端不具备的能力；
> 2. 头部实现已具备、但**为真实用户场景设计得不好**的能力——我们要做得更好。
>
> 与相邻目录的分工：
>
> | 目录 | 回答的问题 |
> |---|---|
> | [`../requirements/`](../requirements/README.md) | 功能需求：用户要什么、验收判据（一需求一文件，不写方案） |
> | [`../plan/`](../plan/) | 先做什么后做什么、当前状态、整体设计 |
> | [`../compare/`](../compare/) | 事实对照（不写取舍） |
> | **本文所在 `../advanced/`** | 差异化需求：为什么普通客户端没有/做得不好、我们要怎么做、协议是否支持 |

## 写什么

每篇一个需求文件，建议结构：

1. **需求**：一句话说清用户能做什么
2. **为什么是高级需求**：多数客户端为什么不做 / 做不到
3. **ACP 协议支持情况**：需要哪些 capability、哪些方法，是否可选
4. **客户端设计要点**：本地状态 vs agent 状态，兜底策略
5. **验收判据**：可测的条件

## 清单

| 文档 | 需求 |
|---|---|
| [session-recovery.md](session-recovery.md) | 会话误删 / 本地状态丢失后从 agent 重新发现并切换：协议能力、T3 Code / Zed / OpenCode 源码实测、**两家 UI 的具体操作路径与官方用户文档对照** |
| [session-recovery-discoverability.md](session-recovery-discoverability.md) | 恢复入口的可发现性：能力存在但入口藏在管理菜单里，用户出事时找不到——为异常恢复场景设计专门路径 |
| [session-storage-model.md](session-storage-model.md) | 本地存什么：元信息 vs 完整消息——澄清 Zed/T3 的存储模型，确认我们只存元信息即可 |
