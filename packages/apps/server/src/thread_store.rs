
//! 线程登记表：每个线程一条元数据 + 一个按需启动的 agent 会话。
//!
//! 元数据落盘，**条目从不落盘**（对齐 Zed 的 ACP 线程）：对话内容始终归 agent 所有，
//! 打开线程时由 agent 重放（v1 `session/load` / v2 `session/resume` 带 `replayFrom`）。
//! 进程重启后线程列表仍在，首次交互再连 agent——所以这里只记「线程是什么」：
//! id、agent、agent 侧 session id、cwd、标题、时间与归档标记。
//!
//! 句柄与会话是分开的（见 `docs/plan/agent-handle-refactor.md`）：同一 agent 的
//! 所有线程共用一个 agent 句柄（`AgentHandleStore`，键 = agent id），每条线程只持
//! 自己的 `SessionHandle`。所以「已连上」说的是「这个 agent 的进程活着」。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// 从 prompt 派生标题 seed：首行、压缩空白、截断（对齐 t3code deriveThreadTitleSeed）。
pub(crate) fn title_seed_from_prompt(prompt: &str) -> Option<String> {
    const MAX_CHARS: usize = 50; // t3code truncate() 默认值
    let first = prompt.lines().next().unwrap_or("");
    let collapsed: String = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let truncated: String = collapsed.chars().take(MAX_CHARS).collect();
    Some(if collapsed.chars().count() > MAX_CHARS {
        format!("{truncated}…")
    } else {
        truncated
    })
}

use acp_runtime::{
    AgentHandleStore, AgentHandleRequest, Session, SessionCallbacks, SessionHandle,
    SessionInput, SessionRequest, elicitation_channels, permission_channels,
};
use acp_types::{
    ActivityRunStatus, AcpThread, ConfigOption, ConfigOptionChoice, ConfigOptionKind,
    ConfigOptionValueChoice, ElicitationDecision, ModelSelection, ParentThread,
    PermissionDecision, ThreadEntry, ThreadRelation, ThreadShell,
};
use tokio::sync::{mpsc, Mutex as AsyncMutex};

use aacode_contracts::{
    ShellEvent, ShellStreamItem, ThreadEvent, ThreadLocation, ThreadStreamItem,
};
use aacode_rpc::errors::ThreadError;
use aacode_rpc::{EventLog, Hub};

use crate::agents::AgentRegistry;
use crate::handoff::{DEFAULT_HANDOFF_TOKEN_CAP, build_context};

/// RFC3339 UTC 时间戳（对齐 t3code `updatedAt`）：用于侧边栏相对时间。
fn rfc3339_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rem / 3600, (rem / 60) % 60, rem % 60)
}

/// days since 1970-01-01 → (year, month, day)（Howard Hinnant）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m as u32, d as u32)
}

fn unix_seconds_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
        .to_string()
}

/// 一个线程的所有入口。
#[derive(Clone)]
pub struct ThreadHandle {
    pub input_tx: mpsc::UnboundedSender<SessionInput>,
    pub cancel_tx: mpsc::UnboundedSender<()>,
    pub permission_tx: mpsc::UnboundedSender<PermissionDecision>,
    pub elicitation_tx: mpsc::UnboundedSender<ElicitationDecision>,
    pub config_tx: mpsc::UnboundedSender<ConfigOptionChoice>,
}

/// 已打开的会话：句柄（客户端发消息）+ 交互回话通道。
///
/// 句柄可 Clone：这里存一份给客户端发消息，会话循环拿另一份跑。
struct ThreadSession {
    session: SessionHandle,
    permission_tx: mpsc::UnboundedSender<PermissionDecision>,
    elicitation_tx: mpsc::UnboundedSender<ElicitationDecision>,
}

impl ThreadSession {
    fn handle(&self) -> ThreadHandle {
        ThreadHandle {
            input_tx: self.session.input_tx.clone(),
            cancel_tx: self.session.cancel_tx.clone(),
            config_tx: self.session.config_tx.clone(),
            permission_tx: self.permission_tx.clone(),
            elicitation_tx: self.elicitation_tx.clone(),
        }
    }
}

/// 落盘的线程元数据。**没有条目**：内容在 agent 侧。
#[derive(serde::Serialize, serde::Deserialize)]
struct StoredThread {
    thread_id: String,
    #[serde(default)]
    project_id: Option<String>,
    agent: String,
    /// agent 侧 session id；草稿态（还没连过 agent）为 None。
    #[serde(default)]
    agent_session_id: Option<String>,
    cwd: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    archived: bool,
    /// 导入来源 key（`agent/agent_session_id`）；非导入线程为空。
    #[serde(default)]
    imported_key: String,
    /// 用户选中的模型（对齐 t3code：线程壳的 `modelSelection`），重启后仍生效。
    #[serde(default)]
    model_selection: Option<ModelSelection>,
    /// 父线程（fork / handoff 的来源）。
    #[serde(default)]
    parent: Option<ParentThread>,
}

pub struct ThreadStore {
    /// 连接注册表：线程事件只发给订阅了该线程的连接。
    hub: Arc<Hub>,
    /// 应用事件日志：线程事件按序号落库，供订阅者续传。
    log: Arc<EventLog>,
    /// 「agent 名 → 启动配置」的唯一来源：懒连接与重启恢复都走它。
    agents: Arc<AgentRegistry>,
    /// 元数据落盘路径；`None` = 不落盘。
    path: Option<PathBuf>,
    /// agent 句柄池：键 = agent id（对齐 Zed），同一 agent 的线程共用一个进程。
    handles: Arc<AgentHandleStore>,
    /// 已打开的会话（thread id → 会话）。没打开的线程只有元数据。
    sessions: AsyncMutex<HashMap<String, ThreadSession>>,
    /// 每个线程一把「打开会话」锁：并发首次交互只会开一个会话。
    opening: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// 线程实体（条目投影）：打开会话时建，会话结束时丢；条目从不落盘。
    threads: Mutex<HashMap<String, Arc<Mutex<AcpThread>>>>,
    /// 线程元信息（含归档标记与 agent 侧 session id）。
    meta: Mutex<HashMap<String, ThreadShell>>,
    /// agent 上报的 config options，供新客户端连上后重放。
    config_options: Mutex<HashMap<String, Vec<ConfigOption>>>,
    /// 已导入的 agent 会话：`agent/thread_id` → 我们内部的 thread id。
    imported: Mutex<HashMap<String, String>>,
    /// 待注入的 handoff：新线程 id → 父线程 id。首次 prompt 时才读父线程历史
    /// 渲染（对齐 t3code：交接在接手的那一回合开始时构建，不提前拍快照）。
    pending_handoffs: Mutex<HashMap<String, String>>,
    next_id: Mutex<u64>,
}

fn store_path() -> Result<PathBuf, String> {    if let Some(path) = std::env::var_os("AACODE_THREADS") {
        return Ok(PathBuf::from(path));
    }
    Ok(aacode_util::home().join("threads.json"))
}

/// `s12` → 12；其它形状（不该出现）按 0 处理。
fn id_number(id: &str) -> u64 {
    id.strip_prefix('s').and_then(|number| number.parse().ok()).unwrap_or(0)
}

/// 读元数据文件；不存在 = 空（首次启动不是错误）。
fn read_stored(path: &std::path::Path) -> Result<Vec<StoredThread>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|error| format!("解析 {} 失败: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("读取 {} 失败: {error}", path.display())),
    }
}

/// 整体写盘：临时文件 + rename，避免写一半留下坏文件。
fn write_stored(path: &std::path::Path, stored: &[StoredThread]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(stored)
        .map_err(|error| format!("序列化线程元数据失败: {error}"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, text)
        .map_err(|error| format!("写入 {} 失败: {error}", temp.display()))?;
    std::fs::rename(&temp, path)
        .map_err(|error| format!("重命名 {} 失败: {error}", path.display()))
}

impl ThreadStore {
    /// 启动加载：只读元数据。条目不在本地，所以这里完全不碰对话内容。
    pub fn load(
        hub: Arc<Hub>,
        log: Arc<EventLog>,
        agents: Arc<AgentRegistry>,
    ) -> Result<Self, String> {
        let path = store_path()?;
        let stored = read_stored(&path)?;
        let mut meta = HashMap::new();
        let mut imported = HashMap::new();
        let mut next_id = 0;
        for item in stored {
            next_id = next_id.max(id_number(&item.thread_id));
            if !item.imported_key.is_empty() {
                imported.insert(item.imported_key.clone(), item.thread_id.clone());
            }
            meta.insert(
                item.thread_id.clone(),
                ThreadShell {
                    thread_id: item.thread_id,
                    project_id: item.project_id.unwrap_or_default(),
                    session_id: item.agent_session_id.map(acp_types::V2SessionId::new),
                    agent_id: item.agent,
                    model_selection: item.model_selection,
                    cwd: item.cwd,
                    title: item.title,
                    updated_at: item.updated_at,
                    status: acp_types::ThreadStatus::default(),
                    status_started_at: None,
                    activity_run_status: None,
                   pending_request: None,
                    archived: item.archived,
                    parent: item.parent,
                },
            );
        }
        Ok(Self {
            hub,
            log,
            agents,
            path: Some(path),
            handles: Arc::new(AgentHandleStore::new()),
            sessions: AsyncMutex::new(HashMap::new()),
            opening: Mutex::new(HashMap::new()),
            threads: Mutex::new(HashMap::new()),
            meta: Mutex::new(meta),
            config_options: Mutex::new(HashMap::new()),
            imported: Mutex::new(imported),
            pending_handoffs: Mutex::new(HashMap::new()),
            next_id: Mutex::new(next_id),
        })
    }

    /// 把元数据整体写盘（临时文件 + rename）。条目永远不在这里。
    fn persist(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let meta = self.meta.lock().expect("meta 锁被污染");
        let imported = self.imported.lock().expect("imported 锁被污染");
        let mut stored: Vec<StoredThread> = meta
            .values()
            .map(|summary| StoredThread {
                thread_id: summary.thread_id.clone(),
                project_id: Some(summary.project_id.clone()),
                agent: summary.agent_id.clone(),
                agent_session_id: summary.session_id.as_ref().map(|id| id.to_string()),
                cwd: summary.cwd.clone(),
                title: summary.title.clone(),
                updated_at: summary.updated_at.clone(),
                archived: summary.archived,
                imported_key: imported
                    .iter()
                    .find(|(_, id)| *id == &summary.thread_id)
                    .map(|(key, _)| key.clone())
                    .unwrap_or_default(),
                model_selection: summary.model_selection.clone(),
                parent: summary.parent.clone(),
            })
            .collect();
        stored.sort_by(|a, b| a.thread_id.cmp(&b.thread_id));
        write_stored(path, &stored)
    }

    /// 落盘失败不影响内存里的状态：只提示，不让「保存」变成操作失败。
    fn persist_or_warn(&self) {
        if let Err(error) = self.persist() {
            eprintln!("warning: 保存线程元数据失败: {error}");
        }
    }

    pub fn list(&self) -> Vec<ThreadShell> {
        let mut summaries: Vec<_> = self
            .meta
            .lock()
            .expect("meta 锁被污染")
            .values()
            .cloned()
            .collect();
        for summary in &mut summaries {
        }
        // 活跃在前，归档在后；同组按内部 id 排，列表稳定。
        summaries.sort_by(|a, b| {
            a.archived.cmp(&b.archived).then_with(|| a.thread_id.cmp(&b.thread_id))
        });
        summaries
    }

    /// 新打开线程时重放 agent 已上报的 config options（模型 / 档位列表）。
    /// 没有缓存就不发：agent 连上后会自己推一版。
    pub fn replay_config_options(&self, id: &str) {
        let options = self.config_options.lock().expect("config options 锁被污染")
            .get(id).cloned().unwrap_or_default();
        if options.is_empty() {
            return;
        }
        self.publish_thread_event(id, || ThreadEvent::ConfigOptions { options });
    }

    /// 线程当前缓存的 agent config options（没打开过会话时为空）。
    pub fn cached_config_options(&self, id: &str) -> Vec<ConfigOption> {
        self.config_options
            .lock()
            .expect("config options 锁被污染")
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    /// 写线程的模型选择并广播线程壳（对齐 t3code `thread.model-selection.set`）。
    pub fn record_model_selection(&self, id: &str, selection: ModelSelection) {
        {
            let mut meta = self.meta.lock().expect("meta 锁被污染");
            let Some(summary) = meta.get_mut(id) else { return };
            if summary.model_selection.as_ref() == Some(&selection) {
                return;
            }
            summary.model_selection = Some(selection);
        }
        self.persist_or_warn();
        self.publish_shell_update(id);
    }

    /// agent 确认了当前模型（config options 的 model current）：同步线程壳。
    ///
    /// 线程壳的 `model_selection` 是客户端显示模型与下一个 run 应用的唯一依据，
    /// 所以 agent 的权威值必须写回去（agent 可能拒绝选择、或自己切换了模型）。
    fn confirm_session_model(&self, id: &str, model: &str) {
        {
            let mut meta = self.meta.lock().expect("meta 锁被污染");
            let Some(summary) = meta.get_mut(id) else { return };
            let agent = summary.agent_id.clone();
            let selection = summary
                .model_selection
                .get_or_insert_with(|| ModelSelection::new(agent, model));
            if selection.model == model {
                return;
            }
            selection.model = model.to_owned();
        }
        self.persist_or_warn();
        self.publish_shell_update(id);
    }

    /// 用户改了 config option：模型选择写进线程壳（下一个 run 用它），其它类别的
    /// 选项只属于当前会话，不落库。判断依据是缓存的 options 里那一项是不是
    /// `category == "model"`（config id 由 agent 决定，不能靠名字猜）。
    pub fn remember_config_choice(&self, id: &str, choice: &ConfigOptionChoice) {
        let ConfigOptionValueChoice::Id { value } = &choice.value else {
            return;
        };
        let is_model = self.cached_config_options(id).iter().any(|option| {
            option.category == "model" && option.config_id == choice.config_id
        });
        if !is_model {
            return;
        }
        let Some(thread) = self.summary(id) else { return };
        let mut selection = thread
            .model_selection
            .unwrap_or_else(|| ModelSelection::new(thread.agent_id.clone(), value.clone()));
        selection.model = value.clone();
        self.record_model_selection(id, selection);
    }

    /// 线程当前条目快照与它对应的修订号。没有实体（还没连过 agent）时为空、序号 0：
    /// 历史在 agent 侧，连接后由它重放。
    pub fn snapshot(&self, id: &str) -> (Vec<ThreadEntry>, u64) {
        let thread = self.threads.lock().expect("线程实体锁被污染").get(id).cloned();
        match thread {
            Some(thread) => {
                let thread = thread.lock().expect("thread 锁被污染");
                (thread.entries().to_vec(), thread.revision())
            }
            None => (Vec::new(), 0),
        }
    }

    /// 发布一条线程事件：先占一个修订号，再**持线程锁**入队。
    ///
    /// 持锁入队是为了让「序号分配 + 落日志 + 分发」成为一个原子步骤：条目也在同一把锁内
    /// 分配序号，否则两个并发发布者（条目回调 / 权限请求）可能把后一号先送出去，
    /// 客户端就会把真正靠前的条目当成旧事件丢掉。
    /// 线程没有实体（没开会话 / 已结束）时不发——客户端重开时靠快照补齐。
    fn publish_thread_event<F>(&self, id: &str, event: F)
    where
        F: FnOnce() -> ThreadEvent,
    {
        let thread = self.threads.lock().expect("线程实体锁被污染").get(id).cloned();
        let Some(thread) = thread else { return };
        let mut thread = thread.lock().expect("thread 锁被污染");
        let sequence = thread.next_revision();
        let event = event();
        // 对齐 t3code：run 状态与 pending 请求是两个正交维度。
        // - status 只反映 run 执行态（working/waiting/ready/failed）
        // - pending_request 表示等待用户决策（approval/input），可与 working 并存
        let next_status = match &event {
            ThreadEvent::ThreadEnded { reason } => Some(if reason.is_some() {
                acp_types::ThreadStatus::Failed
            } else {
                acp_types::ThreadStatus::Ready
            }),
            ThreadEvent::Entries { entries } => entries.iter().find_map(|entry| match entry {
                acp_types::ThreadEntry::State(acp_types::ThreadState::Running) => {
                    Some(acp_types::ThreadStatus::Working)
                }
                acp_types::ThreadEntry::State(acp_types::ThreadState::Idle { .. }) => {
                    Some(acp_types::ThreadStatus::Ready)
                }
                _ => None,
            }),
            _ => None,
        };
        let next_pending = match &event {
            ThreadEvent::PermissionRequested { .. } => Some(Some(acp_types::PendingRequestSummary {
                id: format!("{id}:approval"),
                kind: "approval".to_owned(),
                blocking: true,
                created_at: unix_seconds_now(),
            })),
            ThreadEvent::ElicitationRequested { .. } => Some(Some(acp_types::PendingRequestSummary {
                id: format!("{id}:input"),
                kind: "input".to_owned(),
                blocking: true,
                created_at: unix_seconds_now(),
            })),
            ThreadEvent::ThreadEnded { .. } => Some(None), // 结束即清 pending
            _ => None,
        };
        // 活动 run 状态（对齐 t3code activityRunStatus：只含活跃阶段；
        // run 结束 / 空闲时清空，让客户端回退到 status）。
        let next_activity: Option<Option<ActivityRunStatus>> = match &event {
            ThreadEvent::ThreadEnded { .. } => Some(None),
            ThreadEvent::Entries { entries } => {
                let mut activity = None;
                for entry in entries {
                    if let acp_types::ThreadEntry::State(acp_types::ThreadState::Running) = entry {
                        activity = Some(ActivityRunStatus::Running);
                    }
                    if let acp_types::ThreadEntry::State(acp_types::ThreadState::Idle { .. }) = entry {
                        activity = None;
                    }
                }
                Some(activity)
            }
            _ => None,
        };
        let mut updated_meta = None;
        {
            let mut meta_guard = self.meta.lock().expect("meta 锁被污染");
            if let Some(meta) = meta_guard.get_mut(id) {
                let mut changed = false;
                if let Some(status) = next_status {
                    meta.status = status;
                    meta.status_started_at = Some(unix_seconds_now());
                    changed = true;
                }
                if let Some(pending) = next_pending {
                    meta.pending_request = pending;
                    changed = true;
                }
                if let Some(activity) = next_activity {
                    meta.activity_run_status = activity;
                    changed = true;
                }
                if changed {
                    // 活动时间戳（t3code resolveThreadActivityTimestamp 的回退源）：
                    // 状态/活动变化都算线程活动，更新后侧边栏显示相对时间。
                    meta.updated_at = Some(rfc3339_now());
                    updated_meta = Some(meta.clone());
                }
            }
        }
        // 状态/pending 变化随 thread.updated 推给客户端（对齐 t3code：客户端只消费服务端状态）。
        if let Some(meta) = updated_meta {
            self.publish_shell_thread(meta);
        }
        self.log.append_thread(id, sequence, event.clone());
        self.hub.publish_thread(
            id,
            ThreadStreamItem::Event { sequence, event },
        );
    }

    /// 用户已决策：清掉 pending 摘要并推 thread.updated（对齐 t3code 决策后清 pendingRuntimeRequest）。
    pub fn clear_pending(&self, id: &str) {
        let meta = {
            let mut meta_guard = self.meta.lock().expect("meta 锁被污染");
            let Some(meta) = meta_guard.get_mut(id) else { return };
            if meta.pending_request.is_none() {
                return;
            }
            meta.pending_request = None;
            meta.clone()
        };
        self.publish_shell_thread(meta);
    }

    pub fn summary(&self, id: &str) -> Option<ThreadShell> {
        let mut summary = self.meta.lock().expect("meta 锁被污染").get(id).cloned()?;
        Some(summary)
    }

    /// 推一版线程壳（`ThreadUpdated` 是幂等 upsert）。
    fn publish_shell_thread(&self, thread: ThreadShell) {
        let event = ShellEvent::ThreadUpdated {
            location: ThreadLocation::of(&thread),
            thread,
        };
        let sequence = self.log.append_shell(event.clone());
        self.hub.publish_shell(ShellStreamItem::from_event(sequence, event));
    }

    /// 写入当前活动 run 状态并广播（对齐 t3code activityRunStatus）。
    fn set_activity_run_status(&self, id: &str, status: Option<ActivityRunStatus>) {
        {
            let mut meta = self.meta.lock().expect("meta 锁被污染");
            let Some(thread) = meta.get_mut(id) else { return };
            thread.activity_run_status = status;
            // 活动阶段变化时重置计时起点：否则侧边栏 WorkingDuration
            // 一直用旧的 status_started_at（或 fallback 到 now → 永远 0s）。
            thread.status_started_at = Some(unix_seconds_now());
            thread.updated_at = Some(rfc3339_now());
        }
        self.publish_shell_update(id);
    }

    fn publish_shell_update(&self, id: &str) {
        if let Some(thread) = self.summary(id) {
            self.publish_shell_thread(thread);
        }
    }

    /// 同一 agent 的线程状态一起变（连接是共享的）：逐个推新版线程壳。
    fn publish_shell_update_for_agent(&self, agent: &str) {
        let threads: Vec<ThreadShell> = {
            let meta = self.meta.lock().expect("meta 锁被污染");
            meta.values().filter(|summary| summary.agent_id == agent).cloned().collect()
        };
        for mut thread in threads {
            self.publish_shell_thread(thread);
        }
    }

    fn next_id(&self) -> String {
        let mut next = self.next_id.lock().expect("next id 锁被污染");
        *next += 1;
        format!("s{}", *next)
    }

    /// 新建线程只登记元信息，不 spawn agent（deferred session）。
    /// 首次交互（prompt/cancel/permission/...）经 `handle()` 才连 agent。
    /// `model_selection` 是用户选中的模型，随线程壳保存，连上后应用。
    pub async fn create(
        self: &Arc<Self>, agent: &str, project_id: &str, cwd: PathBuf,
        model_selection: Option<ModelSelection>, title: Option<String>,
    ) -> Result<String, String> {
        // 立即校验 agent 可用：建一个永远连不上的线程没有意义。
        self.agents.spec(agent)?;
        let id = self.next_id();
        self.meta.lock().expect("meta 锁被污染").insert(id.clone(), ThreadShell {
            thread_id: id.clone(),
            project_id: project_id.to_owned(),
            session_id: None,
            agent_id: agent.to_owned(),
            model_selection,
            cwd: cwd.to_string_lossy().into_owned(),
            title,
            updated_at: None,
            status: acp_types::ThreadStatus::Working,
            status_started_at: Some(unix_seconds_now()),
            activity_run_status: None,
           pending_request: None,
            archived: false,
            parent: None,
        });
        self.persist_or_warn();
        Ok(id)
    }

    /// fork：继承父会话的 cwd，立刻连 agent 并 fork（fork 的 session id 只有 agent 给）。
    ///
    /// 标题沿用 t3code 的 `{父标题} fork`（不再用 agent 的 session id）；
    /// 并在元数据里记下父线程。
    pub async fn create_fork(
        self: &Arc<Self>, agent: &str, parent: &ThreadShell,
    ) -> Result<String, String> {
        self.agents.spec(agent)?;
        let parent_session_id = parent
            .session_id
            .as_ref()
            .map(|id| id.to_string())
            .ok_or_else(|| format!("会话 {} 还没连上 agent，无法 fork", parent.thread_id))?;
        let id = self.next_id();
        self.meta.lock().expect("meta 锁被污染").insert(id.clone(), ThreadShell {
            thread_id: id.clone(),
            project_id: parent.project_id.clone(),
            session_id: None,
            agent_id: agent.to_owned(),
            // fork 继承父线程的模型选择（对齐 t3code：fork 出来的线程沿用选择）。
            model_selection: parent.model_selection.clone(),
            cwd: parent.cwd.clone(),
            title: parent.title.as_ref().map(|title| format!("{title} fork")),
            updated_at: None,
            status: acp_types::ThreadStatus::Working,
            status_started_at: Some(unix_seconds_now()),
            activity_run_status: None,
           pending_request: None,
            archived: false,
            parent: Some(ParentThread {
                thread_id: parent.thread_id.clone(),
                relation: ThreadRelation::Fork,
            }),
        });
        if self.open(&id, Some(parent_session_id)).await.is_none() {
            // fork 打不开：不留一条永远空白的线程。
            self.meta.lock().expect("meta 锁被污染").remove(&id);
            return Err("fork 会话失败".to_owned());
        }
        self.persist_or_warn();
        Ok(id)
    }

    /// 跨 agent 继续：新建一条线程，并登记它的父线程。
    /// 交接上下文不在这里构建——等这条线程第一次 prompt 时再读父线程历史渲染，
    /// 这样父线程正在跑的回合（如果那时已结束）也能被带上（原线程一律不动）。
    ///
    /// 新线程是惰性的：不 spawn agent，第一次交互才连。
    pub async fn create_continued(
        self: &Arc<Self>, parent_id: &str, agent: &str, model_selection: Option<ModelSelection>,
    ) -> Result<String, String> {
        self.agents.spec(agent)?;
        let parent = self
            .summary(parent_id)
            .ok_or_else(|| format!("父线程 {parent_id} 不存在"))?;
        let id = self.next_id();
        self.meta.lock().expect("meta 锁被污染").insert(id.clone(), ThreadShell {
            thread_id: id.clone(),
            project_id: parent.project_id,
            session_id: None,
            agent_id: agent.to_owned(),
            model_selection,
            cwd: parent.cwd,
            title: parent.title.as_ref().map(|title| format!("{title} → {agent}")),
            updated_at: None,
            status: acp_types::ThreadStatus::Working,
            status_started_at: Some(unix_seconds_now()),
            activity_run_status: None,
           pending_request: None,
            archived: false,
            parent: Some(ParentThread {
                thread_id: parent.thread_id,
                relation: ThreadRelation::Handoff,
            }),
        });
        self.pending_handoffs
            .lock()
            .expect("handoff 锁被污染")
            .insert(id.clone(), parent_id.to_owned());
        self.persist_or_warn();
        Ok(id)
    }

    /// 消费待注入的交接：取出父线程 id，现读它的历史并渲染成上下文（只消费一次）。
    ///
    /// 父线程没有任何历史（从未聊过 / 打不开）时返回 `None`，新线程从空白开始。
    pub async fn take_pending_context(self: &Arc<Self>, id: &str) -> Option<String> {
        let parent_id = self
            .pending_handoffs
            .lock()
            .expect("handoff 锁被污染")
            .remove(id)?;
        // 父会话通常已经打开（订阅线程就会连上）；万一没打开，这里补一次。
        self.handle(&parent_id).await?;
        let (entries, _) = self.snapshot(&parent_id);
        build_context(&entries, DEFAULT_HANDOFF_TOKEN_CAP)
    }

    /// 导入 = 惰性登记元数据，不启动 agent 进程。
    ///
    /// 一次导入几百个会话时，spawn 全部 agent 不可接受。首次交互经 `handle()` 才
    /// 连接 agent（v1 `session/load` / v2 `resume` + 重放）。cwd 必须用会话自己的
    /// （ACP 要求匹配原工作目录）。
    pub async fn import(
        self: &Arc<Self>,
        agent: &str,
        agent_session_id: String,
        cwd: PathBuf,
        title: Option<String>,
        updated_at: Option<String>,
        project_id: &str,
    ) -> String {
        let key = format!("{agent}/{agent_session_id}");
        if let Some(id) = self.imported.lock().expect("imported 锁被污染").get(&key).cloned() {
            return id;
        }
        let id = self.next_id();
        self.imported.lock().expect("imported 锁被污染").insert(key, id.clone());
        self.meta.lock().expect("meta 锁被污染").insert(id.clone(), ThreadShell {
            thread_id: id.clone(),
            project_id: project_id.to_owned(),
            session_id: Some(acp_types::V2SessionId::new(agent_session_id)),
            agent_id: agent.to_owned(),
            // 导入会话的选择等 agent 重放后由 config options 确认。
            model_selection: None,
            cwd: cwd.to_string_lossy().into_owned(),
            title,
            updated_at,
            status: acp_types::ThreadStatus::Ready,
            status_started_at: None,
            activity_run_status: None,
           pending_request: None,
            // 导入的会话直接进活跃列表：用户是主动把它们拉进来的，藏进归档看不见。
            archived: false,
            parent: None,
        });
        self.persist_or_warn();
        id
    }

    /// 取线程入口；未打开的线程在这里首次连 agent 并开会话。
    ///
    /// 重启恢复的线程也走这里：agent 名重新解析成启动配置，再从 agent 侧重放历史。
    pub async fn handle(self: &Arc<Self>, id: &str) -> Option<ThreadHandle> {
        if let Some(handle) = self.existing(id).await {
            return Some(handle);
        }
        // 同一线程的并发首次交互串行化：只会开一个会话。
        let open_lock = {
            let mut opening = self.opening.lock().expect("打开锁被污染");
            Arc::clone(
                opening.entry(id.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))),
            )
        };
        let _guard = open_lock.lock().await;
        if let Some(handle) = self.existing(id).await {
            return Some(handle);
        }
        self.open(id, None).await
    }

    /// 已打开的会话句柄；没有就是 None。
    async fn existing(&self, id: &str) -> Option<ThreadHandle> {
        self.sessions.lock().await.get(id).map(ThreadSession::handle)
    }

    /// 连 agent + 开会话 + 起会话循环。`fork_from` 只有 fork 新建时才有值。
    async fn open(self: &Arc<Self>, id: &str, fork_from: Option<String>) -> Option<ThreadHandle> {
        let summary = {
            let meta = self.meta.lock().expect("meta 锁被污染");
            meta.get(id)?.clone()
        };
        // 线程壳里的模型选择：会话循环先应用再发布 options，界面不会闪默认值。
        let model_selection = summary.model_selection.clone();
        let agent = summary.agent_id.clone();
        let spec = match self.agents.spec(&agent) {
            Ok(spec) => spec,
            Err(error) => {
                eprintln!("线程 {id} 无法连接 agent {agent}: {error}");
                return None;
            }
        };

        // 活动 run 开始：连接 agent / 初始化期间是 Preparing（对齐 t3code
        // activityRunStatus=preparing）。已连着也要写——新 session 仍要走准备阶段。
        self.set_activity_run_status(id, Some(ActivityRunStatus::Preparing));

        let connected = match self
            .handles
            .handle_for(&AgentHandleRequest { agent: agent.clone(), spec })
            .await
        {
            Ok(connected) => connected,
            Err(reason) => {
                eprintln!("线程 {id} 连接 agent {agent} 失败: {reason}");
                self.publish_shell_update_for_agent(&agent);
                return None;
            }
        };

        let (permissions, permission_client) = permission_channels();
        let (elicitations, elicitation_client) = elicitation_channels();
        let session = match connected
            .open_session(SessionRequest {
                cwd: PathBuf::from(&summary.cwd),
                resume: summary.session_id.as_ref().map(|id| id.to_string()),
                fork_from,
                permission: Some(permission_client),
                elicitation: Some(elicitation_client),
            })
            .await
        {
            Ok(session) => session,
            Err(reason) => {
                eprintln!("线程 {id} 打开会话失败（{agent}）: {reason}");
                self.publish_shell_update_for_agent(&agent);
                return None;
            }
        };
        let Session { handle, events } = session;
        // session 已建立，进入 Starting（run 即将开始执行）。
        self.set_activity_run_status(id, Some(ActivityRunStatus::Starting));

        // agent 侧 session id 是重连 / fork 的钥匙，随元数据落盘。
        {
            let mut meta = self.meta.lock().expect("meta 锁被污染");
            if let Some(summary) = meta.get_mut(id) {
                summary.session_id = Some(acp_types::V2SessionId::new(handle.session_id.clone()));
            }
        }
        self.persist_or_warn();

        // 实体先登记：客户端随后打开线程就能读到快照；新实体序号从 1 重新开始。
        self.log.reset_thread(id);
        let thread = Arc::new(Mutex::new(AcpThread::new()));
        self.threads
            .lock()
            .expect("线程实体锁被污染")
            .insert(id.to_owned(), Arc::clone(&thread));

        let entry = ThreadHandle {
            input_tx: handle.input_tx.clone(),
            cancel_tx: handle.cancel_tx.clone(),
            config_tx: handle.config_tx.clone(),
            permission_tx: permissions.decision_tx.clone(),
            elicitation_tx: elicitations.decision_tx.clone(),
        };
        self.sessions.lock().await.insert(
            id.to_owned(),
            ThreadSession {
                session: handle.clone(),
                permission_tx: permissions.decision_tx,
                elicitation_tx: elicitations.decision_tx,
            },
        );

        let id_for_permission = id.to_owned();
        let store = Arc::clone(self);
        let mut prompt_rx = permissions.prompt_rx;
        tokio::spawn(async move {
            while let Some(prompt) = prompt_rx.recv().await {
                store.publish_thread_event(&id_for_permission, || {
                    ThreadEvent::PermissionRequested { prompt }
                });
            }
        });

        let id_for_elicitation = id.to_owned();
        let store = Arc::clone(self);
        let mut prompt_rx = elicitations.prompt_rx;
        tokio::spawn(async move {
            while let Some(prompt) = prompt_rx.recv().await {
                store.publish_thread_event(&id_for_elicitation, || {
                    ThreadEvent::ElicitationRequested { prompt }
                });
            }
        });

        let id_for_options = id.to_owned();
        let store_for_options = Arc::clone(self);
        let on_config_options: Arc<dyn Fn(Vec<ConfigOption>) + Send + Sync> =
            Arc::new(move |options: Vec<ConfigOption>| {
                store_for_options
                    .config_options
                    .lock()
                    .expect("config options 锁被污染")
                    .insert(id_for_options.clone(), options.clone());
                // agent 确认的当前模型写回线程壳（客户端显示 / 下一个 run 的权威值）。
                if let Some(model) = options
                    .iter()
                    .find(|option| option.category == "model")
                    .and_then(|option| match &option.kind {
                        ConfigOptionKind::Select { current_value, .. } => current_value.clone(),
                        _ => None,
                    })
                {
                    store_for_options.confirm_session_model(&id_for_options, &model);
                }
                store_for_options.publish_thread_event(&id_for_options, || {
                    ThreadEvent::ConfigOptions { options }
                });
            });

        let id_for_subagent = id.to_owned();
        let store_for_subagent = Arc::clone(self);
        let on_subagent: Arc<dyn Fn(acp_types::V2SessionNotification) + Send + Sync> =
            Arc::new(move |notification| {
                let title = match &notification.update {
                    acp_types::V2Update::SubagentUpdate(update) => match &update.title {
                        acp_types::MaybeUndefined::Value(value) => Some(value.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                let state = match &notification.update {
                    acp_types::V2Update::StateUpdate(state) => Some(format!("{state:?}")),
                    other => Some(format!("{other:?}")),
                };
                let child_thread_id = notification.session_id.to_string();
                store_for_subagent.publish_thread_event(&id_for_subagent, || {
                    ThreadEvent::SubagentUpdate {
                        child_thread_id,
                        title,
                        state,
                    }
                });
            });

        // 条目回调在投影锁内调用（会话循环持锁），这里不能再锁实体，会死锁：
        // 直接用日志 + hub 发，序号由实体在锁内分配好。
        let hub_for_entry = Arc::clone(&self.hub);
        let log_for_entry = Arc::clone(&self.log);
        let id_for_entry = id.to_owned();
        let on_entry = move |sequence: u64, entry: ThreadEntry| {
            let event = ThreadEvent::Entries { entries: vec![entry] };
            log_for_entry.append_thread(&id_for_entry, sequence, event.clone());
            hub_for_entry.publish_thread(
                &id_for_entry,
                ThreadStreamItem::Event { sequence, event },
            );
        };

        let store_for_loop = Arc::clone(self);
        let id_for_loop = id.to_owned();
        let agent_for_loop = agent.clone();
        tokio::spawn(async move {
            let result = acp_runtime::run_session(
                Session { handle, events },
                thread,
                SessionCallbacks {
                    on_entry: Box::new(on_entry),
                    on_subagent: Some(on_subagent),
                    on_config_options: Some(on_config_options),
                },
                // 线程壳里的模型选择：会话循环先应用再发布 options，界面不会闪默认值。
                model_selection,
            )
            .await;
            if let Err(error) = &result {
                eprintln!("会话 {id_for_loop} 错误: {error}");
            }
            let reason = result.err().map(|error| error.to_string());
            store_for_loop.session_ended(&id_for_loop, &agent_for_loop, reason).await;
        });

        // 已连：把这一版线程壳（含 agent session id）推出去。
        self.publish_shell_update_for_agent(&agent);
        Some(entry)
    }

    /// 会话结束（用户关闭 / agent 退出 / 连接断开）后的收尾：线程与元数据保留。
    ///
    /// 对齐 Zed：进程死掉不等于删线程，下次打开重新连 agent 并重放历史。
    async fn session_ended(self: &Arc<Self>, id: &str, agent: &str, reason: Option<String>) {
        // 先发结束事件（序号要从实体分配），再丢实体。
        self.publish_thread_event(id, || ThreadEvent::ThreadEnded { reason });
        self.threads.lock().expect("线程实体锁被污染").remove(id);
        // 序号跟着作废：否则续传的客户端会拿到旧序号，而新实体又从 1 开始发。
        self.log.reset_thread(id);
        self.sessions.lock().await.remove(id);
        // 已连 → 未连：进程死了但线程还在，客户端据此把状态翻回去。
        self.publish_shell_update_for_agent(agent);
    }

    /// 改标题（0009）：能力检测 → 乐观写入 meta → agent 规范化回填 / 失败回滚。
    ///
    /// 只有 agent 接受改名才算成功（返回规范化后的标题）；没有打开会话 / agent 无
    /// `session/set_title` 能力回 [`ThreadError::Unsupported`]，agent 调用失败已回滚则回
    /// [`ThreadError::TitleRolledBack`]（带回滚后的标题）。
    pub async fn set_title(&self, id: &str, title: String) -> Result<String, ThreadError> {
        let session = {
            let sessions = self.sessions.lock().await;
            sessions.get(id).map(|entry| entry.session.clone())
        };
        let old = {
            let meta = self.meta.lock().expect("meta 锁被污染");
            let Some(summary) = meta.get(id) else {
                return Err(ThreadError::thread_not_found(id));
            };
            summary.title.clone()
        };
        let unsupported = || ThreadError::unsupported("该 agent 不支持标题同步");
        let Some(session) = session else {
            return Err(unsupported());
        };
        if !session.capabilities().capabilities().session().set_title() {
            return Err(unsupported());
        }

        // 先乐观写入并广播：别的客户端立刻看到新标题，agent 回来后纠正。
        self.write_title(id, Some(title.clone()));
        match session.set_title(title).await {
            Ok(normalized) => {
                // agent 可能 trim / 截断，最终值以响应为准。
                self.write_title(id, Some(normalized.clone()));
                Ok(normalized)
            }
            Err(reason) => {
                eprintln!("线程 {id} 改标题失败，回滚: {reason}");
                let rolled_back = old.clone().unwrap_or_default();
                self.write_title(id, old);
                Err(ThreadError::TitleRolledBack {
                    title: rolled_back,
                })
            }
        }
    }

    /// 首条 prompt 到达时，用消息文本派生标题（对齐 t3code server 端
    /// seedsUntitledThread：titleSeed 就是 prompt 文本截断）。只在标题为空时写。
    pub fn title_from_first_prompt(&self, id: &str, prompt: &str) {
        let title = title_seed_from_prompt(prompt);
        if title.is_none() {
            return;
        }
        {
            let mut meta = self.meta.lock().expect("meta 锁被污染");
            let Some(summary) = meta.get_mut(id) else { return };
            if summary.title.is_some() {
                return;
            }
            summary.title = title;
        }
        self.persist_or_warn();
        self.publish_shell_update(id);
    }

    /// 写 meta 标题 → 落盘 → 广播：乐观写入、回填、回滚共用这一条。
    fn write_title(&self, id: &str, title: Option<String>) {
        {
            let mut meta = self.meta.lock().expect("meta 锁被污染");
            let Some(summary) = meta.get_mut(id) else {
                return;
            };
            summary.title = title;
        }
        self.persist_or_warn();
        self.publish_shell_update(id);
    }

    /// 移除线程：关掉会话、丢元数据；agent 进程留在连接池里由别的线程继续用。
    pub async fn remove(&self, id: &str) {
        let session = self.sessions.lock().await.remove(id);
        let agent = self.meta.lock().expect("meta 锁被污染").get(id).map(|summary| summary.agent_id.clone());
        if let Some(session) = session {
            // 先关 agent 侧会话，再丢句柄：句柄一丢输入通道就关，会话循环随之退出并收尾。
            session.session.close().await;
            drop(session);
        } else {
            // 没有会话循环可收尾：结束事件与日志自己清。
            self.publish_thread_event(id, || ThreadEvent::ThreadEnded {
                reason: Some("会话已关闭".to_owned()),
            });
            self.threads.lock().expect("线程实体锁被污染").remove(id);
            self.log.forget_thread(id);
        }
        self.meta.lock().expect("meta 锁被污染").remove(id);
        self.config_options.lock().expect("config options 锁被污染").remove(id);
        self.imported.lock().expect("imported 锁被污染").retain(|_, value| value != id);
        self.opening.lock().expect("打开锁被污染").remove(id);
        self.pending_handoffs.lock().expect("handoff 锁被污染").remove(id);
        self.persist_or_warn();
        if let Some(agent) = agent {
            self.publish_shell_update_for_agent(&agent);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use agent_client_protocol::v2::schema as v2;
    use agent_client_protocol::{Agent as AgentRole, Channel};
    use aacode_contracts::{ServerFrame, StreamItem, ThreadStreamItem};
    use aacode_rpc::StreamScope;

    use super::*;

    /// 进程内 v2 agent：答 initialize / session/new / session/fork，不起子进程。
    async fn serve_fake_agent(agent: Channel) {
        let counter = Arc::new(AtomicUsize::new(0));
        let new_counter = Arc::clone(&counter);
        let fork_counter = Arc::clone(&counter);
        AgentRole
            .v2()
            .name("fake-agent")
            .on_receive_request(
                async move |_request: v2::InitializeRequest,
                            responder: agent_client_protocol::v2::Responder<v2::InitializeResponse>,
                            _connection: agent_client_protocol::v2::ConnectionTo<
                                agent_client_protocol::Client,
                            >| {
                    let capabilities =
                        v2::AgentCapabilities::new().session(v2::SessionCapabilities::new());
                    responder.respond(
                        v2::InitializeResponse::new(
                            agent_client_protocol::schema::ProtocolVersion::V2,
                            v2::Implementation::new("fake-agent", "0.1.0"),
                        )
                        .capabilities(capabilities),
                    )
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |_request: v2::NewSessionRequest,
                            responder: agent_client_protocol::v2::Responder<v2::NewSessionResponse>,
                            _connection: agent_client_protocol::v2::ConnectionTo<
                                agent_client_protocol::Client,
                            >| {
                    let session_id = format!("a{}", new_counter.fetch_add(1, Ordering::SeqCst) + 1);
                    responder.respond(v2::NewSessionResponse::new(session_id))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |_request: v2::ForkSessionRequest,
                            responder: agent_client_protocol::v2::Responder<v2::ForkSessionResponse>,
                            _connection: agent_client_protocol::v2::ConnectionTo<
                                agent_client_protocol::Client,
                            >| {
                    let session_id = format!("a{}", fork_counter.fetch_add(1, Ordering::SeqCst) + 1);
                    responder.respond(v2::ForkSessionResponse::new(session_id))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_to(agent)
            .await
            .expect("fake agent 应当正常结束");
    }

    /// 每次建连接都开一个进程内 fake agent，并记下建了几次。
    fn fake_connections(opened: Arc<AtomicUsize>) -> AgentHandleStore {
        AgentHandleStore::with_connector(Arc::new(move |request| {
            let opened = Arc::clone(&opened);
            Box::pin(async move {
                opened.fetch_add(1, Ordering::SeqCst);
                let (client, agent) = Channel::duplex();
                tokio::spawn(serve_fake_agent(agent));
                let mut transport = Some(client);
                acp_runtime::AgentHandle::connect(request, || {
                    transport.take().ok_or_else(|| "只连一次".to_owned())
                })
                .await
            })
        }))
    }

    fn test_store(handles: AgentHandleStore) -> Arc<ThreadStore> {
        Arc::new(ThreadStore {
            hub: Arc::new(Hub::new()),
            log: Arc::new(EventLog::new()),
            agents: Arc::new(AgentRegistry::for_tests("fake", "/bin/sh")),
            path: None,
            handles: Arc::new(handles),
            sessions: AsyncMutex::new(HashMap::new()),
            opening: Mutex::new(HashMap::new()),
            threads: Mutex::new(HashMap::new()),
            meta: Mutex::new(HashMap::new()),
            config_options: Mutex::new(HashMap::new()),
            imported: Mutex::new(HashMap::new()),
            pending_handoffs: Mutex::new(HashMap::new()),
            next_id: Mutex::new(0),
        })
    }

    /// 同一 agent 的两条线程共用一个进程（cwd 不同也一样），会话各自独立。
    #[tokio::test]
    async fn threads_of_the_same_agent_share_one_process() {
        let opened = Arc::new(AtomicUsize::new(0));
        let store = test_store(fake_connections(Arc::clone(&opened)));
        let first = store
            .create("fake", "p1", PathBuf::from("/tmp/first"), None, None)
            .await
            .expect("建线程");
        let second = store
            .create("fake", "p1", PathBuf::from("/tmp/second"), None, None)
            .await
            .expect("建线程");

        store.handle(&first).await.expect("打开第一个");
        store.handle(&second).await.expect("打开第二个");

        assert_eq!(opened.load(Ordering::SeqCst), 1, "同一 agent 只能 spawn 一个进程");
        let first_summary = store.summary(&first).expect("元信息");
        let second_summary = store.summary(&second).expect("元信息");
        assert_ne!(first_summary.session_id, second_summary.session_id);
    }

    /// 删线程只关它自己的会话，进程留在池里给别的线程继续用。
    #[tokio::test]
    async fn removing_a_thread_keeps_the_shared_process() {
        let opened = Arc::new(AtomicUsize::new(0));
        let store = test_store(fake_connections(Arc::clone(&opened)));
        let first = store
            .create("fake", "p1", PathBuf::from("/tmp/first"), None, None)
            .await
            .expect("建线程");
        let second = store
            .create("fake", "p1", PathBuf::from("/tmp/second"), None, None)
            .await
            .expect("建线程");
        store.handle(&first).await.expect("打开第一个");
        store.handle(&second).await.expect("打开第二个");

        store.remove(&first).await;

        assert!(store.summary(&first).is_none(), "元数据要一起删掉");
        assert_eq!(opened.load(Ordering::SeqCst), 1, "进程要留在连接池里");
    }

    /// 导入按 `agent/session_id` 去重，第二次返回同一条线程。
    #[tokio::test]
    async fn importing_the_same_agent_session_twice_is_a_no_op() {
        let store = test_store(AgentHandleStore::new());
        let first = store
            .import("fake", "abc".to_owned(), PathBuf::from("/tmp/w"), None, None, "p1")
            .await;
        let second = store
            .import("fake", "abc".to_owned(), PathBuf::from("/tmp/w"), None, None, "p1")
            .await;
        assert_eq!(first, second);
        assert_eq!(store.list().len(), 1);
        assert_eq!(
            store.summary(&first).expect("元信息").session_id.as_ref().map(|id| id.0.as_ref()),
            Some("abc"),
        );
    }

    /// 新客户端订阅线程时重放缓存的 config options（否则要等 agent 再推一版）。
    #[tokio::test]
    async fn replay_config_options_sends_the_cached_options() {
        let store = test_store(AgentHandleStore::new());
        let id = store
            .create("fake", "p1", PathBuf::from("/tmp/cwd"), None, None)
            .await
            .expect("建线程");
        // 造一条已连的线程：实体 + 缓存的 options。
        store
            .threads
            .lock()
            .expect("线程实体锁被污染")
            .insert(id.clone(), Arc::new(Mutex::new(AcpThread::new())));
        let option = ConfigOption {
            config_id: "model".to_owned(),
            name: "Model".to_owned(),
            description: None,
            category: "model".to_owned(),
            kind: ConfigOptionKind::Select { current_value: None, options: Vec::new() },
        };
        store
            .config_options
            .lock()
            .expect("config options 锁被污染")
            .insert(id.clone(), vec![option.clone()]);

        let (tx, mut rx) = Hub::channel();
        let connection = store.hub.register(tx);
        assert!(
            store
                .hub
                .subscribe(connection, 1, StreamScope::thread(id.clone()))
        );
        assert!(store.hub.flush(connection, 1, 0, Vec::new()));

        store.replay_config_options(&id);
        let frame = rx.recv().await.expect("应当收到 config options");
        let ServerFrame::Stream { item, .. } = frame else {
            panic!("应当是流帧")
        };
        let StreamItem::Thread { item, .. } = item else {
            panic!("应当是线程流")
        };
        assert!(
            matches!(item, ThreadStreamItem::Event { event: ThreadEvent::ConfigOptions { .. }, .. }),
            "应当是 config options 事件：{item:?}",
        );
    }

    /// 模型选择属于线程壳（对齐 t3code `ThreadShell.modelSelection`）：
    /// 建线程时的初值与后续切换都写同一处。
    #[tokio::test]
    async fn model_selection_lives_on_the_thread_shell() {
        let store = test_store(AgentHandleStore::new());
        let id = store
            .create(
                "fake",
                "p1",
                PathBuf::from("/tmp/cwd"),
                Some(ModelSelection::new("fake", "a")),
                None,
            )
            .await
            .expect("建线程");
        assert_eq!(
            store
                .summary(&id)
                .and_then(|thread| thread.model_selection)
                .map(|selection| selection.model),
            Some("a".to_owned())
        );

        store.record_model_selection(&id, ModelSelection::new("fake", "b"));
        assert_eq!(
            store
                .summary(&id)
                .and_then(|thread| thread.model_selection)
                .map(|selection| selection.model),
            Some("b".to_owned())
        );
    }

    /// 无 `session/set_title` 能力（或还没连上）：不写标题，回 `Unsupported`（0009）。
    #[tokio::test]
    async fn set_title_is_unsupported_without_the_capability() {
        let store = test_store(fake_connections(Arc::new(AtomicUsize::new(0))));
        let id = store
            .create("fake", "p1", PathBuf::from("/tmp/title"), None, None)
            .await
            .expect("建线程");
        store.handle(&id).await.expect("打开线程");

        let error = store
            .set_title(&id, "新标题".to_owned())
            .await
            .expect_err("无能力应报「不支持」");
        assert!(
            matches!(error, ThreadError::Unsupported { .. }),
            "应当是 Unsupported：{error:?}",
        );
        assert!(
            store.summary(&id).expect("元信息").title.is_none(),
            "无能力时不能写 server 标题",
        );
    }

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("aacode-threads-{}-{name}.json", std::process::id()))
    }

    /// 落盘的只有元数据；读回后字段原样（含 agent session id 与导入 key）。
    #[test]
    fn stored_metadata_round_trips() {
        let path = temp_path("round-trip");
        let _ = std::fs::remove_file(&path);
        let stored = vec![StoredThread {
            thread_id: "s7".to_owned(),
            project_id: Some("p1".to_owned()),
            agent: "claude".to_owned(),
            agent_session_id: Some("abc".to_owned()),
            cwd: "/work/repo".to_owned(),
            title: Some("标题".to_owned()),
            updated_at: Some("2026-12-01T00:00:00Z".to_owned()),
            archived: true,
            imported_key: "claude/abc".to_owned(),
            model_selection: Some(ModelSelection::new("claude", "opus")),
            parent: None,
        }];
        write_stored(&path, &stored).unwrap();
        let read = read_stored(&path).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].thread_id, "s7");
        assert_eq!(read[0].agent_session_id.as_deref(), Some("abc"));
        assert_eq!(read[0].imported_key, "claude/abc");
        assert_eq!(
            read[0].model_selection.as_ref().map(|selection| selection.model.as_str()),
            Some("opus")
        );
        assert_eq!(read[0].title.as_deref(), Some("标题"));
        let _ = std::fs::remove_file(&path);
    }

    /// 跨 agent 继续：新线程记父线程、继承 project/cwd，原线程完全不变。
    #[tokio::test]
    async fn continued_thread_records_parent_and_keeps_parent_intact() {
        let opened = Arc::new(AtomicUsize::new(0));
        let store = test_store(fake_connections(opened));
        let parent = store
            .create("fake", "p1", PathBuf::from("/tmp/parent"), None, None)
            .await
            .expect("建父线程");
        store.handle(&parent).await.expect("打开父线程");
        // fake agent 不上报标题，手动设一个（模拟 agent 回填的标题）。
        store
            .meta
            .lock()
            .expect("meta 锁被污染")
            .get_mut(&parent)
            .expect("父元信息")
            .title = Some("旧会话".to_owned());
        let before = store.summary(&parent).expect("父元信息");

        let child = store
            .create_continued(&parent, "fake", Some(ModelSelection::new("fake", "m2")))
            .await
            .expect("建继续线程");
        let child_summary = store.summary(&child).expect("子元信息");

        assert_eq!(
            child_summary.parent,
            Some(ParentThread {
                thread_id: parent.clone(),
                relation: ThreadRelation::Handoff,
            }),
        );
        assert_eq!(child_summary.title.as_deref(), Some("旧会话 → fake"));
        assert_eq!(child_summary.project_id, before.project_id);
        assert_eq!(child_summary.cwd, before.cwd);
        assert_eq!(
            child_summary.session_id, None,
            "新线程是惰性的，第一次交互才连 agent"
        );
        assert_eq!(
            store.summary(&parent),
            Some(before),
            "父线程的元数据（含 session id / 标题）不能被动"
        );
    }

    /// fork：记 Fork 关系，标题用 `{父标题} fork`，父线程不变。
    #[tokio::test]
    async fn fork_records_parent_and_uses_parent_title() {
        let opened = Arc::new(AtomicUsize::new(0));
        let store = test_store(fake_connections(opened));
        let parent = store
            .create("fake", "p1", PathBuf::from("/tmp/parent"), None, None)
            .await
            .expect("建父线程");
        store.handle(&parent).await.expect("打开父线程");
        store
            .meta
            .lock()
            .expect("meta 锁被污染")
            .get_mut(&parent)
            .expect("父元信息")
            .title = Some("旧会话".to_owned());
        let before = store.summary(&parent).expect("父元信息");

        let child = store.create_fork("fake", &before).await.expect("fork");
        let child_summary = store.summary(&child).expect("子元信息");

        assert_eq!(child_summary.title.as_deref(), Some("旧会话 fork"));
        assert_eq!(
            child_summary.parent,
            Some(ParentThread {
                thread_id: parent.clone(),
                relation: ThreadRelation::Fork,
            }),
        );
        assert_eq!(store.summary(&parent), Some(before), "父线程不变");
    }

    /// handoff 是惰性的：建线程只登记父线程 id，首次 prompt 时才渲染；只消费一次，
    /// 线程关闭时也会清掉。
    #[tokio::test]
    async fn pending_context_is_lazy_consumed_once_and_cleared_on_close() {
        let store = test_store(fake_connections(Arc::new(AtomicUsize::new(0))));
        let parent = store
            .create("fake", "p1", PathBuf::from("/tmp/parent"), None, None)
            .await
            .expect("建父线程");
        let child = store
            .create_continued(&parent, "fake", None)
            .await
            .expect("建继续线程");
        assert_eq!(
            store
                .pending_handoffs
                .lock()
                .expect("handoff 锁被污染")
                .get(&child),
            Some(&parent),
            "先只登记父线程，不提前渲染交接文本"
        );

        // 父线程没有历史：不注入，但待办已被消费。
        assert_eq!(store.take_pending_context(&child).await, None);
        assert_eq!(store.take_pending_context(&child).await, None, "只能注入一次");

        store
            .pending_handoffs
            .lock()
            .expect("handoff 锁被污染")
            .insert(child.clone(), parent);
        store.remove(&child).await;
        assert_eq!(store.take_pending_context(&child).await, None, "关闭线程要清掉");
    }

    /// 文件不存在是空列表，不是错误（首次启动）。
    #[test]
    fn missing_file_reads_as_empty() {
        let path = temp_path("missing");
        let _ = std::fs::remove_file(&path);
        assert!(read_stored(&path).unwrap().is_empty());
    }

    /// 只有 `s{n}` 形状能推出自增起点。
    #[test]
    fn ids_parse_numeric_suffix() {
        assert_eq!(id_number("s1"), 1);
        assert_eq!(id_number("s42"), 42);
        assert_eq!(id_number("s"), 0);
        assert_eq!(id_number("x9"), 0);
    }
}
