//! 会话状态：会话摘要、agent 列表、每个会话的 ThreadPanel、输入与 @ 补全。
//!
//! 对应 Zed 的 agent 会话侧。面板外观在 `acp_ui` crate，这里只持有状态并
//! 把消息翻译成对面板的更新或发给 server 的命令。

use iced::widget::Widget;
use std::collections::HashMap;
use std::time::SystemTime;

use iced::{Task, window};

use crate::app::{App, Message as AppMessage};
use crate::thread_status::ThreadStatus;

/// 一条正在等用户处理的 ACP 请求；状态栏据此显示 Approval / Input。
#[derive(Debug, Clone)]
pub enum PendingRequest {
    /// `session/request_permission`：标题 + 若干 allow/reject 选项。
    Approval(acp_types::PermissionPrompt),
    /// `session/elicitation`（v2）：表单或 URL。
    Input(acp_types::ElicitationPrompt),
}

/// 环境线程同步状态：客户端对某条线程的数据同步到哪了。
/// 对齐 t3code `EnvironmentThreadStatus`（per-thread，不是整个环境共享）。
/// 与 `acp_types::ThreadStatus`（线程工作态，server 权威）是两个不同维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EnvironmentThreadSyncStatus {
    /// 没打开过、没有缓存。
    #[default]
    Empty,
    /// 有本地缓存但未订阅实时流。
    Cached,
    /// 已发订阅，等待 server 回快照。
    Synchronizing,
    /// 已拿到快照并跟随实时流。
    Live,
    /// server 确认线程已删除。
    Deleted,
}

/// 应用状态：会话与 agent。
pub struct Threads {
    /// server 推来的会话摘要与项目，用来构建「项目 → 会话」分组。
    pub server_sessions: Vec<acp_types::ThreadShell>,
    /// 每个 session 的 config options（agent 上报，整体替换）。
    pub config_options: HashMap<String, Vec<acp_types::ConfigOption>>,
    pub agents: Vec<acp_types::AgentDescriptor>,
    /// 每个 agent 的可选模型（capabilities 探测结果）。
    pub agent_models: HashMap<String, Vec<acp_ui::UiModel>>,
    pub selected_agent: Option<String>,
    /// 每个会话一个 ThreadPanel 实例（Zed ConversationView 同款）。
    pub panels: HashMap<String, acp_ui::ThreadPanel>,
    /// 无选中会话时用的面板实例。
    pub fallback_panel: acp_ui::ThreadPanel,
    /// 每条线程的环境线程同步状态（aacode 单环境，thread_id 即键）。
    pub thread_sync_statuses: HashMap<String, EnvironmentThreadSyncStatus>,
    /// 当前打开的会话。
    pub current: Option<String>,
    /// 等用户决策的请求：有值就显示 Approval / Input，处理完才发回 server。
    pub pending: HashMap<String, PendingRequest>,
    /// 跨 agent / 草稿发送时暂存的用户文本：新线程建好后补发 Prompt。
    pub pending_continue_text: Option<String>,
    /// 有内容但未发送的新线程（对齐 Zed `retained_threads` 里的 draft）：
    /// id → (panel, 所属项目)。切走时保留，侧边栏可见，点回可继续编辑。
    pub retained_new_threads: HashMap<String, (acp_ui::ThreadPanel, String)>,
    /// 当前 fallback 面板里活跃的新线程 id（`current` 仍是 None）。
    pub active_new_thread: Option<String>,
    /// 草稿已发送、等 server ThreadCreated 确认的草稿 id（对齐 t3code promoting 阶段）。
    pub pending_promoting_draft: Option<String>,
    /// park 草稿时递增的 id 后缀。
    pub(crate) next_new_thread_id: u64,
}

impl Default for Threads {
    fn default() -> Self {
        Self {
            server_sessions: Vec::new(),
            config_options: HashMap::new(),
            agents: Vec::new(),
            agent_models: HashMap::new(),
            selected_agent: None,
            panels: HashMap::new(),
            fallback_panel: acp_ui::ThreadPanel::new("none"),
            thread_sync_statuses: HashMap::new(),
            current: None,
            pending: HashMap::new(),
            pending_continue_text: None,
            retained_new_threads: HashMap::new(),
            active_new_thread: None,
            pending_promoting_draft: None,
            next_new_thread_id: 0,
        }
    }

}

#[derive(Debug, Clone)]
pub enum Message {
    /// 打开某条线程。
    OpenThread(String),
    /// 项目头的 `+`：弹出 "New Thread In…" 菜单（Zed `Start New Agent Thread`）。
    NewThreadInProject(String),
    /// 编辑器文本动作。
    PromptEdit(iced::widget::text_editor::Action),
    /// 键盘 Enter：普通=发送，Ctrl/Cmd=换行。
    PromptEnter(bool, window::Id),
    SendPrompt,
    OpenFileMention,
    MentionOptions(Vec<String>),
    InsertMention(String),
    DismissMention,
    /// 展开/收起面板里的条目。
    ToggleExpand,
    ToggleFollow,
    ToggleModelMenu,
    DismissModelMenu,
    ToggleThoughtLevelMenu,
    DismissThoughtLevelMenu,
    ToggleModeMenu,
    DismissModeMenu,
    ToggleFastMode,
    ToggleOverflowMenu,
    DismissOverflowMenu,
    BooleanToggled(String),
    SelectOptionValue { config_id: String, value: String },
    StopGeneration,
    /// 选中模型；`agent` 与当前线程不同时改为「新线程继续」。
    SelectModel { agent: Option<String>, model: String },
    SelectThoughtLevel(String),
    SelectMode(String),
    HoverExpand(bool),
    /// 用户对权限请求做出选择（option_id=None = 拒绝）。
    PermissionDecision {
        thread_id: String,
        option_id: Option<String>,
    },
    /// 用户取消/拒绝 elicitation。
    ElicitationDecision {
        thread_id: String,
        cancel: bool,
    },
}

impl App {

    /// 把当前 fallback 面板里有内容的新线程 park 起来（对齐 Zed
    /// `retain_running_thread`）：空草稿直接丢弃。返回 park 后的 id。
    pub(crate) fn park_current_new_thread(&mut self) -> Option<String> {
        if self.sessions.current.is_some() {
            return None;
        }
        let Some(id) = self.sessions.active_new_thread.take() else {
            return None;
        };
        if self.sessions.fallback_panel.draft_text().trim().is_empty() {
            // 空草稿不保留（Zed：drop empty draft）。
            self.sessions.retained_new_threads.remove(&id);
            return None;
        }
        if let Some((panel, _)) = self.sessions.retained_new_threads.get_mut(&id) {
            // 把前台的 panel 换回 park 区，侧边栏条目始终保留。
            std::mem::swap(&mut self.sessions.fallback_panel, panel);
        }
        Some(id)
    }
    /// 线程是否处于权威 Live 状态（用于"跟随最新"门槛，防止重放冲掉锚点）。
    pub(crate) fn is_thread_live(&self, id: &str) -> bool {
        self.sessions.thread_sync_statuses.get(id)
            == Some(&EnvironmentThreadSyncStatus::Live)
    }

    /// 线程是否已被删除（禁止发送）。
    pub(crate) fn is_thread_deleted(&self, id: &str) -> bool {
        self.sessions.thread_sync_statuses.get(id)
            == Some(&EnvironmentThreadSyncStatus::Deleted)
    }

    /// 当前会话的面板实例（每会话一份状态，Zed ConversationView 同款）。
    /// 从真相源派生当前线程的同步阶段（view 时调用，纯函数，不物化）。
    ///
    /// 映射对齐 t3code resolveThreadSyncPhase：Deleted 优先；未 live 且无内容 →
    /// Loading；未 live 但有内容 → Syncing；Live → 不显示状态行。
    pub(crate) fn derive_sync_phase(&self) -> Option<acp_ui::SyncPhase> {
        let id = self.sessions.current.as_deref()?;
        let status = self.sessions.thread_sync_statuses.get(id)?;
        match status {
            EnvironmentThreadSyncStatus::Deleted => Some(acp_ui::SyncPhase::Deleted),
            EnvironmentThreadSyncStatus::Live => None,
            _ => {
                let has_entries = self
                    .sessions
                    .panels
                    .get(id)
                    .is_some_and(|panel| !panel.entries.is_empty());
                Some(if has_entries {
                    acp_ui::SyncPhase::Syncing
                } else {
                    acp_ui::SyncPhase::Loading
                })
            }
        }
    }

    pub(crate) fn active_panel(&self) -> &acp_ui::ThreadPanel {
        self.sessions
            .current
            .as_ref()
            .and_then(|id| self.sessions.panels.get(id))
            .unwrap_or(&self.sessions.fallback_panel)
    }

    pub(crate) fn active_panel_mut(&mut self) -> &mut acp_ui::ThreadPanel {
        if let Some(id) = self.sessions.current.clone() {
            if !self.sessions.panels.contains_key(&id) {
                self.sessions
                    .panels
                    .insert(id.clone(), acp_ui::ThreadPanel::new(&id));
            }
            self.sessions.panels.get_mut(&id).unwrap()
        } else {
            &mut self.sessions.fallback_panel
        }
    }

    /// 菜单锚点用点击时记录的指针位置（chrome.last_cursor）；没有鼠标事件时
    /// 退回 acp_ui 的默认值。这样弹出菜单才贴着触发按钮，而不是写死坐标。
    fn set_menu_anchor_from_cursor(&mut self) {
        let position = self
            .chrome
            .last_cursor
            .unwrap_or(iced::Point::new(400.0, 600.0));
        self.active_panel_mut().set_menu_anchor(position);
    }

    /// 校验模型 id 是否属于目标 agent（对齐 t3code：只在对应 provider 的
    /// 模型列表里选，避免把 A 的模型 id 发给 B）。不属于则返回 None。
    fn validated_model(&self, agent: &str, model: Option<String>) -> Option<String> {
        let model = model?;
        match self.sessions.agent_models.get(agent) {
            // 能力还没探测到时不能拦住发送（server 会按自己的默认模型处理）。
            None => Some(model),
            Some(models) if models.iter().any(|candidate| candidate.value == model) => Some(model),
            // 探测到了但 model 不属于该 agent：丢掉，避免把 A 的模型发给 B。
            Some(_) => None,
        }
    }

    pub(crate) fn send_prompt_text(&mut self, text: String) -> Task<AppMessage> {
        if self.connection.server.is_none() {
            self.connection.status = "未连接 server：无法发送".to_owned();
            return Task::none();
        }
        // 项目草稿：还没有线程，首条消息负责建线程（t3code 的草稿线程）。
        if self.sessions.current.is_none() {
            return self.new_and_prompt(text);
        }
        let parent_thread_id = self.sessions.current.clone().unwrap();
        if self.is_thread_deleted(&parent_thread_id) {
            self.connection.status = "该会话已被删除，无法发送".to_owned();
            return Task::none();
        }
        // 两种草稿都在发送时才提交：跨 agent 用 handoff 新建线程（新线程的
        // `ThreadCreated` 应答到达后再补发 Prompt）；同 agent 的模型选择已在点选时
        // 作为线程级命令发出，prompt 不再携带模型。
        let pending_agent = self.active_panel_mut().take_pending_agent();
        // 以线程元数据里的 agent 为准（面板的 agent_name 只是展示用，可能未知）。
        let current_agent = self
            .sessions
            .current
            .as_ref()
            .and_then(|id| {
                self.sessions
                    .server_sessions
                    .iter()
                    .find(|thread| &thread.thread_id == id)
            })
            .map(|thread| thread.agent_id.clone());
        let cross_agent = pending_agent
            .as_deref()
            .is_some_and(|target| current_agent.as_deref() != Some(target));
        if cross_agent {
            let target_agent = pending_agent.clone().unwrap_or_default();
            let model = self.validated_model(
                &target_agent,
                self.active_panel().selected_model_id().map(str::to_owned),
            );
            self.sessions.pending_continue_text = Some(text);
            if let Some(session) = &self.connection.server {
                let _ = session.outgoing.send(aacode_contracts::ClientMethod::ThreadContinue(
                    aacode_contracts::ThreadContinueRequest {
                        parent_thread_id,
                        agent: target_agent.clone(),
                        model_selection: model
                            .map(|model| acp_types::ModelSelection::new(target_agent, model)),
                    },
                ));
            }
            return Task::none();
        }
        self.active_panel_mut().push_user(text.clone());
        let session = self.connection.server.as_ref().unwrap();
        let _ = session
            .outgoing
            .send(aacode_contracts::ClientMethod::Prompt(
                aacode_contracts::PromptRequest {
                    thread_id: parent_thread_id,
                    text,
                    steer: true,
                },
            ));
        Task::none()
    }

    /// 用户点选模型：同 agent 的线程立刻发线程级命令。
    ///
    /// 对齐 t3code `thread.model-selection.set`：选择属于线程（写进线程壳），
    /// 而不是随某条 prompt 临时提交。跨 agent 的选择仍是 handoff 草稿，
    /// 只在发送时用 `ThreadContinue` 建新线程。
    fn commit_model_selection(
        &mut self,
        agent: Option<String>,
        model: String,
    ) -> Task<AppMessage> {
        let Some(thread_id) = self.sessions.current.clone() else {
            // 还没有线程（项目草稿）：选择在 `NewThreadAndPrompt` 里带过去。
            return Task::none();
        };
        let Some(thread) = self
            .sessions
            .server_sessions
            .iter()
            .find(|thread| thread.thread_id == thread_id)
        else {
            return Task::none();
        };
        let target_agent = agent.unwrap_or_else(|| thread.agent_id.clone());
        if target_agent != thread.agent_id {
            return Task::none();
        }
        if thread
            .model_selection
            .as_ref()
            .is_some_and(|selection| selection.model == model)
        {
            return Task::none();
        }
        self.send_method(aacode_contracts::ClientMethod::ThreadModelSelectionSet(
            aacode_contracts::ThreadModelSelectionSetRequest {
                thread_id,
                model_selection: acp_types::ModelSelection::new(thread.agent_id.clone(), model),
            },
        ));
        Task::none()
    }

    /// 草稿首条消息：先 `ThreadNew`，线程建好后由 `ThreadCreated` 补发这条 prompt。
    fn new_and_prompt(&mut self, text: String) -> Task<AppMessage> {
        let Some(project_id) = self.projects.current.clone() else {
            self.connection.status = "没有打开的项目：先在左侧打开一个项目".to_owned();
            return Task::none();
        };
        // 草稿没有父线程：跨 agent 的选择就是「这个新线程用哪个 agent」
        // （对齐 Zed select_agent 开新草稿）。model picker 里选了别的 agent 的
        // 模型时 pending_agent 有值，用它创建线程；否则用全局默认 agent。
        let Some(agent) = self
            .sessions
            .fallback_panel
            .take_pending_agent()
            .or_else(|| self.sessions.selected_agent.clone())
        else {
            self.connection.status = "没有可用的 agent：先选择一个 agent".to_owned();
            return Task::none();
        };
        let model = self
            .sessions
            .fallback_panel
            .selected_model_id()
            .map(str::to_owned);
        let model = self.validated_model(&agent, model);
        // 发送即进入 promoting 阶段（对齐 t3code markDraftThreadPromoting）：
        // 草稿行立即从列表消失，retained 条目保留到 ThreadCreated 确认后才移除。
        self.sessions.pending_promoting_draft = self.sessions.active_new_thread.take();
        self.sessions.fallback_panel = acp_ui::ThreadPanel::new("none");
        // new_and_prompt 是一个原子动作（对齐 t3code launchThread）：server 在同一
        // 请求里建线程（标题从 text 派生）并提交首条 prompt，不再分两次往返。
        self.send_method(aacode_contracts::ClientMethod::NewThreadAndPrompt(
            aacode_contracts::NewThreadAndPromptRequest {
                agent: agent.clone(),
                project_id,
                // 草稿的模型选择随建线程写入线程壳（对齐 t3code 建线程带 modelSelection）。
                model_selection: model
                    .map(|model| acp_types::ModelSelection::new(agent, model)),
                text,
            },
        ));
        Task::none()
    }

    pub(crate) fn update_sessions(&mut self, message: Message) -> Task<AppMessage> {
        match message {
            Message::OpenThread(id) => self.open_thread(id),
            Message::NewThreadInProject(project_id) => {
                // Zed：`+` 先弹 "New Thread In…"（单 workspace 也弹），
                // 选中菜单里的 workspace 行才进入该项目草稿；发送时才建会话。
                self.open_new_thread_menu(project_id);
                Task::none()
            }
            Message::PromptEdit(action) => {
                self.set_menu_anchor_from_cursor();
                self.active_panel_mut()
                    .update(acp_ui::Message::PromptEdit(action));
                // draft_text 单一源在 panel 里；App::update 末尾会统一 derive 到视图模型。
                Task::none()
            }
            Message::PromptEnter(newline, window_id) => {
                if self.settings.window == Some(window_id) {
                    return Task::none();
                }
                // 标题栏标题正在编辑时，Enter 交给输入框的 on_submit 处理，
                // 不要当成「发送提示词」。
                if self.chrome.title_editing {
                    return Task::none();
                }
                if let Some(text) = self
                    .active_panel_mut()
                    .update(acp_ui::Message::PromptEnter(newline))
                {
                    return self.send_prompt_text(text);
                }
                Task::none()
            }
            Message::SendPrompt => {
                if let Some(text) = self.active_panel_mut().update(acp_ui::Message::SendPrompt) {
                    return self.send_prompt_text(text);
                }
                Task::none()
            }
            Message::OpenFileMention => {
                let root = self.projects.path.clone();
                Task::perform(
                    async move {
                        let Some(root) = root else {
                            return Vec::new();
                        };
                        let Ok(entries) = std::fs::read_dir(root) else {
                            return Vec::new();
                        };
                        let mut names: Vec<String> = entries
                            .filter_map(Result::ok)
                            .map(|e| {
                                let mut name = e.file_name().to_string_lossy().into_owned();
                                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                                    name.push('/');
                                }
                                name
                            })
                            .collect();
                        names.sort();
                        names.truncate(20);
                        names
                    },
                    |options| AppMessage::Threads(Message::MentionOptions(options)),
                )
            }
            Message::MentionOptions(options) => {
                self.set_menu_anchor_from_cursor();
                let position = self
                    .chrome
                    .last_cursor
                    .unwrap_or(iced::Point::new(400.0, 600.0));
                self.active_panel_mut()
                    .set_mention_menu(acp_ui::mention_menu(position, options));
                Task::none()
            }
            Message::InsertMention(text) => {
                self.active_panel_mut()
                    .update(acp_ui::Message::InsertMention(text));
                Task::none()
            }
            Message::DismissMention => {
                self.active_panel_mut()
                    .update(acp_ui::Message::DismissMention);
                Task::none()
            }
            Message::ToggleExpand => {
                self.active_panel_mut()
                    .update(acp_ui::Message::ToggleExpand);
                Task::none()
            }
            Message::ToggleFollow => {
                self.active_panel_mut()
                    .update(acp_ui::Message::ToggleFollow);
                Task::none()
            }
            Message::ToggleModelMenu => {
                self.set_menu_anchor_from_cursor();
                self.active_panel_mut()
                    .update(acp_ui::Message::ToggleModelMenu);
                Task::none()
            }
            Message::DismissModelMenu => {
                self.active_panel_mut()
                    .update(acp_ui::Message::DismissModelMenu);
                Task::none()
            }
            Message::ToggleThoughtLevelMenu => {
                self.set_menu_anchor_from_cursor();
                self.active_panel_mut()
                    .update(acp_ui::Message::ToggleThoughtLevelMenu);
                Task::none()
            }
            Message::DismissThoughtLevelMenu => {
                self.active_panel_mut()
                    .update(acp_ui::Message::DismissThoughtLevelMenu);
                Task::none()
            }
            Message::ToggleFastMode => {
                self.active_panel_mut()
                    .update(acp_ui::Message::ToggleFastMode);
                Task::none()
            }
            Message::ToggleOverflowMenu => {
                self.set_menu_anchor_from_cursor();
                self.active_panel_mut()
                    .update(acp_ui::Message::ToggleOverflowMenu);
                Task::none()
            }
            Message::DismissOverflowMenu => {
                self.active_panel_mut()
                    .update(acp_ui::Message::DismissOverflowMenu);
                Task::none()
            }
            Message::BooleanToggled(config_id) => {
                self.active_panel_mut()
                    .update(acp_ui::Message::BooleanToggled(config_id));
                Task::none()
            }
            Message::SelectOptionValue { config_id, value } => {
                self.active_panel_mut()
                    .update(acp_ui::Message::SelectOptionValue { config_id, value });
                Task::none()
            }
            Message::StopGeneration => Task::none(), // 宿主处理：发 Cancel
            Message::SelectModel { agent, model } => {
                self.active_panel_mut()
                    .update(acp_ui::Message::SelectModel { agent: agent.clone(), model: model.clone() });
                // 同 agent 的选择立刻写成线程级命令（对齐 t3code
                // `thread.model-selection.set`）；跨 agent 只是 handoff 草稿。
                self.commit_model_selection(agent, model)
            }
            Message::SelectThoughtLevel(level) => {
                self.active_panel_mut()
                    .update(acp_ui::Message::SelectThoughtLevel(level));
                Task::none()
            }
            Message::ToggleModeMenu => {
                self.set_menu_anchor_from_cursor();
                self.active_panel_mut()
                    .update(acp_ui::Message::ToggleModeMenu);
                Task::none()
            }
            Message::DismissModeMenu => {
                self.active_panel_mut()
                    .update(acp_ui::Message::DismissModeMenu);
                Task::none()
            }
            Message::SelectMode(value) => {
                self.active_panel_mut()
                    .update(acp_ui::Message::SelectMode(value));
                Task::none()
            }
            Message::HoverExpand(hovered) => {
                self.active_panel_mut()
                    .update(acp_ui::Message::HoverExpand(hovered));
                Task::none()
            }
            Message::PermissionDecision {
                thread_id,
                option_id,
            } => {
                self.sessions.pending.remove(&thread_id);
                self.set_thread_activity(&thread_id, ThreadStatus::Working);
                if let Some(server) = &self.connection.server {
                    let _ = server
                        .outgoing
                        .send(aacode_contracts::ClientMethod::PermissionDecide(
                            aacode_contracts::PermissionDecideRequest {
                                thread_id,
                                decision: acp_types::PermissionDecision { option_id },
                            },
                        ));
                }
                Task::none()
            }
            Message::ElicitationDecision { thread_id, cancel } => {
                self.sessions.pending.remove(&thread_id);
                self.set_thread_activity(&thread_id, ThreadStatus::Working);
                let decision = if cancel {
                    acp_types::ElicitationDecision::Cancel
                } else {
                    acp_types::ElicitationDecision::Decline
                };
                if let Some(server) = &self.connection.server {
                    let _ = server
                        .outgoing
                        .send(aacode_contracts::ClientMethod::ElicitationDecide(
                            aacode_contracts::ElicitationDecideRequest {
                                thread_id,
                                decision,
                            },
                        ));
                }
                Task::none()
            }
        }
    }

    /// ACP 事件到达时即时刷新消息编辑器的活动指示（纯 UI，不写权威状态）。
    /// 侧边栏的 ThreadStatus 完全来自 server 下发的 ThreadShell.status，
    /// 对齐 t3code：客户端不推导工作态（乐观更新只用于用户命令，不用于事件流）。
    pub(crate) fn set_thread_activity(&mut self, thread_id: &str, status: ThreadStatus) {
        if let Some(panel) = self.sessions.panels.get_mut(thread_id) {
            let working = matches!(
                status,
                ThreadStatus::Working | ThreadStatus::Waiting | ThreadStatus::Approval | ThreadStatus::Input
            );
            let activity = if status == ThreadStatus::Ready {
                None
            } else {
                Some(status.label().to_owned())
            };
            panel.set_activity(working, activity);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_opens_menu_and_inserts_mention() {
        let (mut app, _) = App::boot();
        assert!(!app.active_panel().has_mention_menu());
        let slash =
            iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('/'));
        let _ = app.update(AppMessage::Threads(Message::PromptEdit(slash)));
        assert!(app.active_panel().has_mention_menu());
        let _ = app.update(AppMessage::Threads(Message::InsertMention(
            "@project".into(),
        )));
        assert!(!app.active_panel().has_mention_menu());
        assert!(app.active_panel().draft_text().contains("@project"));
    }

    /// 点左栏的一条会话，右侧面板必须跟着切到该会话的独立草稿。
    #[test]
    fn activating_thread_switches_the_agent_panel() {
        let (mut app, _) = App::boot();
        app.sessions
            .panels
            .insert("a".into(), acp_ui::ThreadPanel::new("a"));
        app.sessions
            .panels
            .insert("b".into(), acp_ui::ThreadPanel::new("b"));

        // 只给 b 的面板写草稿，用来区分当前显示的是哪一个。
        let insert_b =
            iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('B'));
        app.sessions
            .panels
            .get_mut("b")
            .unwrap()
            .update(acp_ui::Message::PromptEdit(insert_b));

        assert!(
            app.active_panel().draft_text().is_empty(),
            "初始是 fallback 面板"
        );
        let _ = app.update(AppMessage::Threads(Message::OpenThread("b".into())));

        assert_eq!(app.sessions.current.as_deref(), Some("b"));
        assert_eq!(app.workspace.left().unwrap().active(), Some("b"));
        assert_eq!(app.active_panel().draft_text(), "B");
    }

    #[test]
    fn new_thread_with_content_is_parked_and_can_be_reopened() {
        let (mut app, _) = App::boot();
        // 两个项目，让 new_thread 切走时能 park 前一个草稿。
        for id in ["p1", "p2"] {
            app.upsert_project(aacode_contracts::Project {
                id: id.into(),
                path: format!("/tmp/{id}"),
                title: id.to_uppercase(),
                created_at: "0".into(),
                repository: None,
                favicon_data: None,
            opened: true,
            });
        }
        let _ = app.new_thread("p1".into());
        // 新建的线程立刻在侧边栏高亮（对齐 Zed active_thread_id）。
        assert!(app.workspace.left().unwrap().active().unwrap().starts_with("draft:"));
        let insert = iced::widget::text_editor::Action::Edit(
            iced::widget::text_editor::Edit::Insert('A'),
        );
        let _ = app.update(AppMessage::Threads(Message::PromptEdit(insert)));
        assert_eq!(app.active_panel().draft_text(), "A");

        // 切到另一个项目的新线程：有内容的草稿被 park，新线程也预置条目。
        let _ = app.new_thread("p2".into());
        assert_eq!(app.sessions.retained_new_threads.len(), 2);
        assert!(app.active_panel().draft_text().is_empty(), "新线程是空的");
        // 侧边栏里能看到 park 的草稿条目；标题取草稿首行。
        let groups = crate::sidebar_view::derive_groups(&app);
        let draft_row = groups
            .iter()
            .flat_map(|g| g.threads.iter())
            .find(|t| t.metadata.thread_id.starts_with("draft:"))
            .expect("park 的草稿应出现在侧边栏");
        assert_eq!(draft_row.display_title(), "A");

        // 点回草稿：文本恢复，侧边栏条目不消失。
        let draft_id = draft_row.metadata.thread_id.clone();
        let _ = app.update(AppMessage::Threads(Message::OpenThread(draft_id.clone())));
        assert_eq!(app.active_panel().draft_text(), "A");
        assert!(app.sessions.retained_new_threads.contains_key(&draft_id));

        // 打开后继续输入：侧边栏标题实时同步。
        let insert_b = iced::widget::text_editor::Action::Edit(
            iced::widget::text_editor::Edit::Insert('B'),
        );
        let _ = app.update(AppMessage::Threads(Message::PromptEdit(insert_b)));
        assert!(crate::sidebar_view::derive_groups(&app).iter().flat_map(|g| g.threads.iter())
            .any(|t| t.metadata.thread_id == draft_id && t.display_title() == "AB"));
    }

    #[test]
    fn message_editor_handles_enter_and_newline() {
        let (mut app, _) = App::boot();
        let action =
            iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('a'));
        let _ = app.update(AppMessage::Threads(Message::PromptEdit(action)));
        assert_eq!(app.active_panel().draft_text(), "a");

        // Ctrl/Cmd+Enter 插入换行
        let id = window::Id::unique();
        let _ = app.update(AppMessage::Threads(Message::PromptEnter(true, id)));
        assert_eq!(app.active_panel().draft_text(), "a\n");

        // 普通 Enter 发送并清空草稿
        let _ = app.update(AppMessage::Threads(Message::PromptEnter(false, id)));
        assert!(app.active_panel().draft_text().is_empty());
    }
}
