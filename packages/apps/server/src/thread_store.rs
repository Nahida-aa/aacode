//! 线程登记表：每个线程一条元数据 + 一个按需启动的 agent 会话。
//!
//! 元数据落盘，**条目从不落盘**（对齐 Zed 的 ACP 线程）：对话内容始终归 agent 所有，
//! 打开线程时由 agent 重放（v1 `session/load` / v2 `session/resume` 带 `replayFrom`）。
//! 进程重启后线程列表仍在，首次交互再连 agent——所以这里只记「线程是什么」：
//! id、agent、agent 侧 session id、cwd、标题、时间与归档标记。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use acp_runtime::{
    AcpAgentSpec, SessionInput, elicitation_channels, permission_channels,
};
use acp_types::{
    AcpThread, AgentConnectionStatus, ConfigOption, ConfigOptionChoice, ElicitationDecision,
    PermissionDecision, ThreadSummary, ThreadEntry,
};
use tokio::sync::{mpsc, Mutex as AsyncMutex};

use aacode_contracts::{
    ShellEvent, ShellStreamItem, ThreadEvent, ThreadLocation, ThreadStreamItem,
};
use aacode_rpc::{EventLog, Hub};

use crate::agents::AgentRegistry;

/// 一个线程的所有入口。
#[derive(Clone)]
pub struct ThreadHandle {
    pub input_tx: mpsc::UnboundedSender<SessionInput>,
    pub cancel_tx: mpsc::UnboundedSender<()>,
    pub permission_tx: mpsc::UnboundedSender<PermissionDecision>,
    pub elicitation_tx: mpsc::UnboundedSender<ElicitationDecision>,
    pub config_tx: mpsc::UnboundedSender<ConfigOptionChoice>,
}

/// 惰性连接：只登记元信息，首次交互才连 agent。
#[derive(Clone)]
struct PendingThread {
    /// agent 名；启动配置在真正连接时再解析（重启后配置可能已变）。
    agent: String,
    /// agent 侧 session id；空串 = 还没连过 agent（首次交互新建会话）。
    resume_id: String,
    cwd: PathBuf,
    imported_key: String,
}

enum ThreadSlot {
    Live(ThreadHandle),
    Pending(PendingThread),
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
    /// 用户选中的模型；首次连上 agent 后应用。
    #[serde(default)]
    model: Option<String>,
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
    sessions: tokio::sync::Mutex<HashMap<String, ThreadSlot>>,
    /// 正在连 agent 的线程：条目实体由这里强持有（对应 Zed 的 `AcpThread`，
    /// 只是它在客户端进程、我们在 server 进程）。客户端走掉不丢，
    /// 任何客户端打开都能拿到同一份快照；agent 退出时条目随实体一起丢弃。
    live: Mutex<HashMap<String, Arc<Mutex<AcpThread>>>>,
    /// 线程元信息（含归档标记），与 live handle 分离，便于列表/切换。
    meta: Mutex<HashMap<String, ThreadSummary>>,
    /// 我们内部 id → agent 的 session id；on_session 回调 / 导入登记时写入。
    agent_session_ids: Mutex<HashMap<String, String>>,
    /// agent 上报的 config options，供新客户端连上后重放。
    config_options: Mutex<HashMap<String, Vec<ConfigOption>>>,
    /// 已导入的 agent 会话：`agent/thread_id` → 我们内部的 thread id。
    imported: Mutex<HashMap<String, String>>,
    /// 用户选中的模型（内部 id → agent 模型 id），落盘后重启仍生效。
    models: Mutex<HashMap<String, String>>,
    next_id: Mutex<u64>,
}

/// 线程当前的 agent 连接状态。
///
/// 过渡期从 slot 映射：`Live` = 已连，`Pending`（含从未连过） = 未连。
/// 等连接/会话拆分完成（见 `docs/plan/agent-connection-refactor.md`），
/// 这里换成 `AgentConnectionStore` 给出的三态（含 `Connecting`）。
fn slots_status(
    sessions: &HashMap<String, ThreadSlot>,
    id: &str,
) -> AgentConnectionStatus {
    match sessions.get(id) {
        Some(ThreadSlot::Live(_)) => AgentConnectionStatus::Connected,
        Some(ThreadSlot::Pending(_)) | None => AgentConnectionStatus::Disconnected,
    }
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
        let mut sessions = HashMap::new();
        let mut meta = HashMap::new();
        let mut agent_session_ids = HashMap::new();
        let mut imported = HashMap::new();
        let mut models = HashMap::new();
        let mut next_id = 0;
        for item in stored {
            next_id = next_id.max(id_number(&item.thread_id));
            if let Some(agent_session_id) = &item.agent_session_id {
                agent_session_ids.insert(item.thread_id.clone(), agent_session_id.clone());
            }
            if !item.imported_key.is_empty() {
                imported.insert(item.imported_key.clone(), item.thread_id.clone());
            }
            if let Some(model) = &item.model {
                models.insert(item.thread_id.clone(), model.clone());
            }
            sessions.insert(
                item.thread_id.clone(),
                ThreadSlot::Pending(PendingThread {
                    agent: item.agent.clone(),
                    resume_id: item.agent_session_id.clone().unwrap_or_default(),
                    cwd: PathBuf::from(&item.cwd),
                    imported_key: item.imported_key.clone(),
                }),
            );
            meta.insert(
                item.thread_id.clone(),
                ThreadSummary {
                    thread_id: item.thread_id,
                    project_id: item.project_id,
                    agent_session_id: None,
                    agent: item.agent,
                    cwd: item.cwd,
                    title: item.title,
                    updated_at: item.updated_at,
                    archived: item.archived,
                    agent_connection: AgentConnectionStatus::Disconnected,
                },
            );
        }
        Ok(Self {
            hub,
            log,
            agents,
            path: Some(path),
            sessions: AsyncMutex::new(sessions),
            live: Mutex::new(HashMap::new()),
            meta: Mutex::new(meta),
            agent_session_ids: Mutex::new(agent_session_ids),
            config_options: Mutex::new(HashMap::new()),
            imported: Mutex::new(imported),
            models: Mutex::new(models),
            next_id: Mutex::new(next_id),
        })
    }

    /// 把元数据整体写盘（临时文件 + rename）。条目永远不在这里。
    fn persist(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let meta = self.meta.lock().expect("meta 锁被污染");
        let agent_session_ids = self.agent_session_ids.lock().expect("agent session id 锁被污染");
        let imported = self.imported.lock().expect("imported 锁被污染");
        let models = self.models.lock().expect("model 锁被污染");
        let mut stored: Vec<StoredThread> = meta
            .values()
            .map(|summary| StoredThread {
                thread_id: summary.thread_id.clone(),
                project_id: summary.project_id.clone(),
                agent: summary.agent.clone(),
                agent_session_id: agent_session_ids.get(&summary.thread_id).cloned(),
                cwd: summary.cwd.clone(),
                title: summary.title.clone(),
                updated_at: summary.updated_at.clone(),
                archived: summary.archived,
                imported_key: imported
                    .iter()
                    .find(|(_, id)| *id == &summary.thread_id)
                    .map(|(key, _)| key.clone())
                    .unwrap_or_default(),
                model: models.get(&summary.thread_id).cloned(),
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

    pub async fn list(&self) -> Vec<ThreadSummary> {
        let mut summaries: Vec<_> = {
            // 先看连接表，再读元数据：锁顺序固定为 sessions → meta，避免交叉死锁。
            let sessions = self.sessions.lock().await;
            let meta = self.meta.lock().expect("meta 锁被污染");
            meta.values()
                .map(|summary| {
                    let mut summary = summary.clone();
                    summary.agent_connection = slots_status(&sessions, &summary.thread_id);
                    summary
                })
                .collect::<Vec<_>>()
        };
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

    /// 线程当前条目快照与它对应的修订号。没有实体（还没连过 agent）时为空、序号 0：
    /// 历史在 agent 侧，连接后由它重放。
    pub fn snapshot(&self, id: &str) -> (Vec<ThreadEntry>, u64) {
        let thread = self.live.lock().expect("live 锁被污染").get(id).cloned();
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
    /// 线程已不在 live（agent 退出 / 已删）时不发——客户端重开时靠快照补齐。
    fn publish_thread_event<F>(&self, id: &str, event: F)
    where
        F: FnOnce() -> ThreadEvent,
    {
        let thread = self.live.lock().expect("live 锁被污染").get(id).cloned();
        let Some(thread) = thread else { return };
        let mut thread = thread.lock().expect("thread 锁被污染");
        let sequence = thread.next_revision();
        let event = event();
        self.log.append_thread(id, sequence, event.clone());
        self.hub.publish_thread(
            id,
            ThreadStreamItem::Event { sequence, event },
        );
    }

    pub async fn summary(&self, id: &str) -> Option<ThreadSummary> {
        let sessions = self.sessions.lock().await;
        let mut summary = self.meta.lock().expect("meta 锁被污染").get(id).cloned()?;
        summary.agent_session_id = self.agent_session_ids.lock().expect("agent session id 锁被污染").get(id).cloned();
        summary.agent_connection = slots_status(&sessions, id);
        Some(summary)
    }

    /// 连接状态变了：把整条线程壳推给壳订阅者（`ThreadUpdated` 是幂等 upsert）。
    async fn publish_shell_update(&self, id: &str) {
        let Some(thread) = self.summary(id).await else {
            return;
        };
        let event = ShellEvent::ThreadUpdated {
            location: ThreadLocation::of(&thread),
            thread,
        };
        let sequence = self.log.append_shell(event.clone());
        self.hub.publish_shell(ShellStreamItem::from_event(sequence, event));
    }

    fn next_id(&self) -> String {
        let mut next = self.next_id.lock().expect("next id 锁被污染");
        *next += 1;
        format!("s{}", *next)
    }

    /// 新建线程只登记元信息，不 spawn agent（deferred session）。
    /// 首次交互（prompt/cancel/permission/...）经 `handle()` 才连 agent。
    /// `model` 是用户选中的模型 id，连上后由 server 应用。
    pub async fn create(
        self: &Arc<Self>, agent: &str, project_id: &str, cwd: PathBuf, model: Option<String>,
    ) -> Result<String, String> {
        // 立即校验 agent 可用：建一个永远连不上的线程没有意义。
        self.agents.spec(agent)?;
        let id = self.next_id();
        self.sessions.lock().await.insert(id.clone(), ThreadSlot::Pending(PendingThread {
            agent: agent.to_owned(),
            resume_id: String::new(),
            cwd: cwd.clone(),
            imported_key: String::new(),
        }));
        self.meta.lock().expect("meta 锁被污染").insert(id.clone(), ThreadSummary {
            thread_id: id.clone(),
            project_id: Some(project_id.to_owned()),
            agent_session_id: None,
            agent: agent.to_owned(),
            cwd: cwd.to_string_lossy().into_owned(),
            title: None,
            updated_at: None,
            archived: false,
            agent_connection: AgentConnectionStatus::Disconnected,
        });
        if let Some(model) = model {
            self.models.lock().expect("model 锁被污染").insert(id.clone(), model);
        }
        self.persist_or_warn();
        Ok(id)
    }

    pub async fn create_fork(
        self: &Arc<Self>, agent: &str, parent_id: String, project_id: Option<String>, cwd: PathBuf,
    ) -> Result<String, String> {
        let spec = self.agents.spec(agent)?;
        let id = self.next_id();
        let handle = self.spawn(
            id.clone(), spec, Some(parent_id.clone()), None, cwd.clone(), None, None,
        ).await;
        self.sessions.lock().await.insert(id.clone(), ThreadSlot::Live(handle));
        self.meta.lock().expect("meta 锁被污染").insert(id.clone(), ThreadSummary {
            thread_id: id.clone(),
            project_id,
            agent_session_id: None,
            agent: agent.to_owned(),
            cwd: cwd.to_string_lossy().into_owned(),
            title: Some(format!("fork of {parent_id}")),
            updated_at: None,
            archived: false,
            agent_connection: AgentConnectionStatus::Disconnected,
        });
        self.persist_or_warn();
        Ok(id)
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
        self.sessions.lock().await.insert(id.clone(), ThreadSlot::Pending(PendingThread {
            agent: agent.to_owned(),
            resume_id: agent_session_id.clone(),
            cwd: cwd.clone(),
            imported_key: key.clone(),
        }));
        self.imported.lock().expect("imported 锁被污染").insert(key, id.clone());
        self.agent_session_ids.lock().expect("agent session id 锁被污染")
            .insert(id.clone(), agent_session_id);
        self.meta.lock().expect("meta 锁被污染").insert(id.clone(), ThreadSummary {
            thread_id: id.clone(),
            project_id: Some(project_id.to_owned()),
            agent_session_id: None,
            agent: agent.to_owned(),
            cwd: cwd.to_string_lossy().into_owned(),
            title,
            updated_at,
            // 导入的会话直接进活跃列表：用户是主动把它们拉进来的，藏进归档看不见。
            archived: false,
            agent_connection: AgentConnectionStatus::Disconnected,
        });
        self.persist_or_warn();
        id
    }

    /// 取线程入口；惰性登记的线程在这里首次连上 agent。
    ///
    /// 重启恢复的线程也走这里：agent 名重新解析成启动配置，再从 agent 侧重放历史。
    pub async fn handle(self: &Arc<Self>, id: &str) -> Option<ThreadHandle> {
        // 已连的直接复用；未连的在这里首次连上（连接期间持锁，避免并发重复 spawn）。
        let (handle, connected) = {
            let mut sessions = self.sessions.lock().await;
            match sessions.get(id) {
                Some(ThreadSlot::Live(handle)) => (Some(handle.clone()), false),
                Some(ThreadSlot::Pending(pending)) => {
                    let pending = pending.clone();
                    let spec = match self.agents.spec(&pending.agent) {
                        Ok(spec) => spec,
                        Err(error) => {
                            eprintln!("线程 {id} 无法连接 agent {}: {error}", pending.agent);
                            return None;
                        }
                    };
                    let model = self.models.lock().expect("model 锁被污染").get(id).cloned();
                    let handle = self.spawn(
                        id.to_owned(),
                        spec,
                        None,
                        if pending.resume_id.is_empty() { None } else { Some(pending.resume_id) },
                        pending.cwd,
                        if pending.imported_key.is_empty() { None } else { Some(pending.imported_key) },
                        model,
                    ).await;
                    sessions.insert(id.to_owned(), ThreadSlot::Live(handle.clone()));
                    (Some(handle), true)
                }
                None => (None, false),
            }
        };
        if connected {
            // 未连 → 已连：推一版线程壳，客户端才能把连接状态刷新出来。
            self.publish_shell_update(id).await;
        }
        handle
    }

    /// 移除线程：pending 直接丢元数据；live 的 drop handle 让 pending
    /// permission/elicitation handler 收到 None 并以 cancelled/decline 结算。
    pub async fn remove(&self, id: &str) {
        // 先发结束事件再丢实体：其它订阅者据此结算 pending 交互，
        // 丢掉实体之后就没有序号可用了。
        self.publish_thread_event(id, || ThreadEvent::ThreadEnded {
            reason: Some("会话已关闭".to_owned()),
        });
        self.sessions.lock().await.remove(id);
        self.live.lock().expect("live 锁被污染").remove(id);
        self.meta.lock().expect("meta 锁被污染").remove(id);
        self.agent_session_ids.lock().expect("agent session id 锁被污染").remove(id);
        self.models.lock().expect("model 锁被污染").remove(id);
        self.imported.lock().expect("imported 锁被污染").retain(|_, value| value != id);
        self.log.forget_thread(id);
        self.persist_or_warn();
    }

    /// agent 进程结束（正常退出或崩溃）后把线程退回惰性状态：**元数据保留**。
    ///
    /// 对齐 Zed：进程死掉不等于删线程，下次打开重新连 agent 并重放历史。
    /// 已经 `remove()` 掉的线程这里找不到元数据，什么都不做。
    async fn unload(&self, id: &str) {
        let Some(summary) = self.meta.lock().expect("meta 锁被污染").get(id).cloned() else {
            return;
        };
        let resume_id = self.agent_session_ids.lock().expect("agent session id 锁被污染")
            .get(id).cloned().unwrap_or_default();
        let imported_key = self.imported.lock().expect("imported 锁被污染")
            .iter()
            .find(|(_, thread_id)| *thread_id == id)
            .map(|(key, _)| key.clone())
            .unwrap_or_default();
        self.sessions.lock().await.insert(id.to_owned(), ThreadSlot::Pending(PendingThread {
            agent: summary.agent,
            resume_id,
            cwd: PathBuf::from(&summary.cwd),
            imported_key,
        }));
        // 实体随连接一起丢掉：下次打开重新连 agent 并重放，内容仍以 agent 为准。
        // 序号也跟着作废：否则续传的客户端会拿到旧序号，而新实体又从 1 开始发。
        self.live.lock().expect("live 锁被污染").remove(id);
        self.log.reset_thread(id);
        // 已连 → 未连：进程死了但要保留线程，客户端据此把状态翻回「未连」。
        self.publish_shell_update(id).await;
    }

    /// 启动一个 agent 进程并接好全部通道。调用方负责把 handle 放进 sessions。
    async fn spawn(
        self: &Arc<Self>,
        id: String,
        spec: AcpAgentSpec,
        fork_from: Option<String>,
        resume_id: Option<String>,
        cwd: PathBuf,
        _imported_key: Option<String>,
        model: Option<String>,
    ) -> ThreadHandle {
        // 条目实体先登记再起 task：客户端在这之后打开线程就能读到快照。
        // 实体是新的，线程序号从 1 重新开始，旧日志必须作废（续传的客户端会回快照）。
        self.log.reset_thread(&id);
        let thread = Arc::new(Mutex::new(AcpThread::new()));
        self.live.lock().expect("live 锁被污染").insert(id.clone(), Arc::clone(&thread));

        let (input_tx, input_rx) = mpsc::unbounded_channel::<SessionInput>();
        let (cancel_tx, cancel_rx) = mpsc::unbounded_channel::<()>();
        let (permissions, permission_client) = permission_channels();
        let (elicitations, elicitation_client) = elicitation_channels();
        let (config_tx, config_rx) = mpsc::unbounded_channel::<ConfigOptionChoice>();

        let id_for_handler = id.clone();
        let registry_for_permission = Arc::clone(self);
        let mut permission_rx = permissions.prompt_rx;
        tokio::spawn(async move {
            while let Some(prompt) = permission_rx.recv().await {
                registry_for_permission.publish_thread_event(&id_for_handler, || {
                    ThreadEvent::PermissionRequested { prompt }
                });
            }
        });

        let id_for_handler = id.clone();
        let registry_for_elicitation = Arc::clone(self);
        let mut elicitation_rx = elicitations.prompt_rx;
        tokio::spawn(async move {
            while let Some(prompt) = elicitation_rx.recv().await {
                registry_for_elicitation.publish_thread_event(&id_for_handler, || {
                    ThreadEvent::ElicitationRequested { prompt }
                });
            }
        });

        let id_for_session = id.clone();
        let registry_for_session = Arc::clone(self);
        let id_for_error = id.clone();
        let id_for_end = id.clone();
        let registry = Arc::clone(&registry_for_session);
        let hub_for_entry = Arc::clone(&self.hub);
        let log_for_entry = Arc::clone(&self.log);
        let id_for_entry = id.clone();
        let id_for_subagent = id.clone();
        let registry_for_subagent = Arc::clone(&registry);
        let on_other: Arc<dyn Fn(acp_types::V2SessionNotification) + Send + Sync> =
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
                let thread_id = id_for_subagent.clone();
                let child_thread_id = notification.session_id.to_string();
                registry_for_subagent.publish_thread_event(&thread_id, || {
                    ThreadEvent::SubagentUpdate {
                        child_thread_id,
                        title,
                        state,
                    }
                });
            });
        let registry_for_options = Arc::clone(&registry);
        // 在 spawn 之前 clone：回调里要发 ConfigOptionChoice 应用选中的模型。
        let apply_config_tx = config_tx.clone();
        tokio::spawn(async move {
            let result = acp_runtime::run_session_auto(
                &spec,
                &cwd,
                thread,
                Arc::new(AsyncMutex::new(input_rx)),
                move |sequence: u64, entry: ThreadEntry| {
                    // 序号由线程实体在锁内分配，日志与流项都用它，客户端才能严格 +1 推进。
                    let event = ThreadEvent::Entries { entries: vec![entry] };
                    log_for_entry.append_thread(&id_for_entry, sequence, event.clone());
                    hub_for_entry.publish_thread(
                        &id_for_entry,
                        ThreadStreamItem::Event { sequence, event },
                    );
                },
                Arc::new(AsyncMutex::new(cancel_rx)),
                Some(Arc::new(permission_client)),
                Some(Arc::new(elicitation_client)),
                Some(on_other),
                None,
                Some({
                    let registry = Arc::clone(&registry_for_options);
                    let id = id.clone();
                    let wanted_model = model.clone();
                    Arc::new(move |options: Vec<acp_types::ConfigOption>| {
                        // 用户选中的模型在 session/new 后才拿到 option id，在这里应用。
                        if let Some(wanted) = &wanted_model {
                            if let Some(option) = options.iter().find(|option| option.category == "model") {
                                if let acp_types::ConfigOptionKind::Select { options: choices, .. } = &option.kind {
                                    if choices.iter().any(|choice| choice.value == *wanted) {
                                        let _ = apply_config_tx.send(ConfigOptionChoice {
                                            config_id: option.config_id.clone(),
                                            value: acp_types::ConfigOptionValueChoice::Id { value: wanted.clone() },
                                        });
                                    }
                                }
                            }
                        }
                        let mut store = registry.config_options
                            .lock().expect("config options 锁被污染");
                        store.insert(id.clone(), options.clone());
                        drop(store);
                        registry.publish_thread_event(&id, || {
                            ThreadEvent::ConfigOptions { options }
                        });
                    })
                }),
                Arc::new(AsyncMutex::new(config_rx)),
                fork_from,
                resume_id,
                Some(Arc::new(move |agent_sid: String| {
                    let mut map = registry_for_session.agent_session_ids
                        .lock().expect("agent session id 锁被污染");
                    map.insert(id_for_session.clone(), agent_sid);
                    drop(map);
                    // agent 侧 session id 是「打开时重放」的钥匙，必须落盘。
                    registry_for_session.persist_or_warn();
                })),
            )
            .await;
            if let Err(error) = &result {
                eprintln!("会话 {id_for_error} 错误: {error}");
            }
            // 先发结束事件再卸载：卸载后 live 里没有实体，就取不到序号了。
            let reason = result.err().map(|error| error.to_string());
            registry.publish_thread_event(&id_for_end, || ThreadEvent::ThreadEnded { reason });
            registry.unload(&id_for_end).await;
        });

        ThreadHandle {
            input_tx,
            cancel_tx,
            permission_tx: permissions.decision_tx,
            elicitation_tx: elicitations.decision_tx,
            config_tx,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{StoredThread, id_number, read_stored, write_stored};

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
            model: Some("opus".to_owned()),
        }];
        write_stored(&path, &stored).unwrap();
        let read = read_stored(&path).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].thread_id, "s7");
        assert_eq!(read[0].agent_session_id.as_deref(), Some("abc"));
        assert_eq!(read[0].imported_key, "claude/abc");
        assert_eq!(read[0].model.as_deref(), Some("opus"));
        assert_eq!(read[0].title.as_deref(), Some("标题"));
        let _ = std::fs::remove_file(&path);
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
