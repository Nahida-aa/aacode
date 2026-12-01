//! Web 客户端的状态与视图。
//!
//! 连接不在 UI 里管：探测、认证、退避、重连全在 `aacode_connection::ConnectionManager`，
//! 这里只消费 `Event`、往 `ConnectionHandle` 发命令（和桌面端同一条路径）。
//! 浏览器没有 tokio runtime：supervisor 由 iced 的 wasm executor 跑，定时与时钟在
//! `aacode_connection::clock` 里已经分平台实现。

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use acp_types::{ThreadEntry, ThreadState, ThreadSummary};
use aacode_contracts::{
    AgentsSnapshot, ClientInfo, ClientKind, ClientMethod, Project, ResponseResult, ResponseValue,
    ServerConfigItem, ServerDescriptor, ServerFrame, ShellSnapshot, ShellStreamItem, StreamItem,
    ThreadEvent, ThreadStreamItem,
};
use aacode_connection::{
    ClientConnector, ConnectRequest, ConnectionCatalog, ConnectionHandle, ConnectionManager,
    ConnectionProfiles, ConnectionState, Credentials, Event as RuntimeEvent, RetryPolicy, Started,
};
use aacode_storage::IndexedDbStorage;
use iced::futures::{SinkExt, Stream};
use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length, Subscription, Task};
use tokio::sync::mpsc;

use crate::pairing;
use crate::thread::{self, Line};

type Store = IndexedDbStorage;

/// 一条流（壳一条、每个线程各一条）的序号推进结论。
enum Step {
    /// 序号连续，可以应用。
    Apply,
    /// 重复或重放期间的越序项：丢弃。
    Drop,
    /// 缺口：调用方应带游标重订阅。
    Gap,
}

/// 订阅流的游标。
///
/// v4 的顺序保证是「快照 → 重放 → 实时」，所以只接受 `last + 1`：重复项直接丢弃
/// （同一线程重复订阅、重放与实时重叠时会出现），缺口则重订阅让 server 从
/// `last` 之后补齐——桌面端是同一套规则，Web 只是少了几个面板。
#[derive(Debug, Default)]
struct Cursor {
    last: Option<u64>,
    /// 已因缺口重订阅：等重放期间的非连续项都丢掉，免得越序应用。
    awaiting_replay: bool,
}

impl Cursor {
    fn accept(&mut self, sequence: u64) -> Step {
        match self.last {
            Some(last) if sequence <= last => Step::Drop,
            Some(last) if sequence == last + 1 => {
                self.last = Some(sequence);
                self.awaiting_replay = false;
                Step::Apply
            }
            Some(_) if self.awaiting_replay => Step::Drop,
            Some(_) => {
                self.awaiting_replay = true;
                Step::Gap
            }
            // 还没有快照作起点：server 保证订阅先发快照，这里直接接受。
            None => {
                self.last = Some(sequence);
                Step::Apply
            }
        }
    }

    /// 收到快照：整体替换本地状态，游标对齐到快照序号。
    fn reset(&mut self, sequence: u64) {
        self.last = Some(sequence);
        self.awaiting_replay = false;
    }

    /// 收到 `snapshot-required`：游标作废，下次订阅不带游标。
    fn invalidate(&mut self) {
        self.last = None;
        self.awaiting_replay = false;
    }
}

/// supervisor → UI 的事件桥。
///
/// `Subscription::run` 只接受无捕获的函数指针，所以通道用全局槽位交接；事件带
/// 连接代号，重新配对后旧连接迟到的事件会被丢弃。
static EVENTS: Mutex<Option<mpsc::UnboundedReceiver<(u64, RuntimeEvent)>>> = Mutex::new(None);
static SENDER: Mutex<Option<mpsc::UnboundedSender<(u64, RuntimeEvent)>>> = Mutex::new(None);
/// 新连接的命令句柄：由后台任务放进槽位，UI 在下一轮消息里取走。
static HANDLE: Mutex<Option<(u64, ConnectionHandle)>> = Mutex::new(None);

fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 手动/自动配对的目标。
#[derive(Debug, Clone, PartialEq, Eq)]
struct PairRequest {
    host: String,
    code: String,
}

/// 后台启动连接的结果。
#[derive(Debug, Clone)]
pub enum Outcome {
    /// 已经在连接（或重试）了；附带本地存储的告警（需求 R10）。
    Connecting(Option<String>),
    /// 连页面自己都不知道该连谁（没有 fragment、也没有 `location.host`）。
    NeedsPairing,
}

#[derive(Debug, Clone)]
pub enum Message {
    Started {
        generation: u64,
        outcome: Outcome,
    },
    HostChanged(String),
    CodeChanged(String),
    Pair,
    Runtime {
        generation: u64,
        event: RuntimeEvent,
    },
    SelectThread(String),
    NewSession,
    DraftChanged(String),
    SendPrompt,
    Back,
}

pub struct App {
    /// 连接代号：每次重新配对递增，用来丢弃旧连接的事件。
    generation: u64,
    host: String,
    code: String,
    handle: Option<ConnectionHandle>,
    connection: ConnectionState,
    server: Option<ServerDescriptor>,
    agents: Vec<String>,
    /// agent 列表版本：比已收到的更旧的一版直接丢弃（server 的 `revision` 单调递增）。
    agents_revision: u64,
    projects: Vec<Project>,
    sessions: Vec<ThreadSummary>,
    selected: Option<String>,
    /// 壳流的游标：重连后带它续传，server 重放不了才回 `snapshot-required`。
    shell: Cursor,
    /// 每个线程一条游标：切走再切回来、重连都靠它续传。
    thread_cursors: HashMap<String, Cursor>,
    /// 每个会话的行：本地投影（协议条目是快照，见 [`crate::thread`]）。
    lines: HashMap<String, Vec<Line>>,
    draft: String,
    error: Option<String>,
    notice: Option<String>,
}

/// 浏览器入口：单窗口 iced 应用。
///
/// `font` 是启动前从 server 的 `/font` 取到的中文字体：wasm 里没有系统字体，
/// 不加载的话中文全是方块（拿不到时退回 iced 自带的拉丁字体，页面仍可用）。
pub fn run(font: Option<Vec<u8>>) -> iced::Result {
    let app = iced::application(App::boot, App::update, App::view)
        .title("aacode")
        .theme(theme)
        .subscription(App::subscription);
    match font {
        Some(font) => app.font(font).run(),
        None => app.run(),
    }
}

/// 从同源 server 读中文字体（`GET /font`）；没有就返回 None。
pub async fn load_font() -> Option<Vec<u8>> {
    let response = gloo_net::http::Request::get("/font").send().await.ok()?;
    if !response.ok() {
        return None;
    }
    response.binary().await.ok()
}

/// 浏览器入口的固定暗色主题（跟随桌面端观感，暂不做主题切换）。
fn theme(_state: &App) -> iced::Theme {
    iced::Theme::Dark
}

impl App {
    fn boot() -> (Self, Task<Message>) {
        let (sender, receiver) = mpsc::unbounded_channel();
        *lock(&SENDER) = Some(sender);
        *lock(&EVENTS) = Some(receiver);

        let request = pairing::take_request().map(|request| PairRequest {
            host: request.host,
            code: request.code,
        });
        let host = request
            .as_ref()
            .map(|request| request.host.clone())
            .unwrap_or_else(pairing::default_host);
        let mut app = Self {
            generation: 0,
            host,
            code: String::new(),
            handle: None,
            connection: ConnectionState::Disconnected,
            server: None,
            agents: Vec::new(),
            agents_revision: 0,
            projects: Vec::new(),
            sessions: Vec::new(),
            selected: None,
            shell: Cursor::default(),
            thread_cursors: HashMap::new(),
            lines: HashMap::new(),
            draft: String::new(),
            error: None,
            notice: None,
        };
        let task = app.begin(request);
        (app, task)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        self.adopt_handle();
        match message {
            Message::Started {
                generation,
                outcome,
            } => {
                if generation != self.generation {
                    return Task::none();
                }
                match outcome {
                    Outcome::Connecting(warning) => {
                        self.connection = ConnectionState::Connecting;
                        self.notice = warning;
                    }
                    Outcome::NeedsPairing => {
                        self.notice =
                            Some("需要配对码：地址已填好，输入 server 启动信息里的配对码".into());
                    }
                }
                Task::none()
            }
            Message::HostChanged(host) => {
                self.host = host;
                Task::none()
            }
            Message::CodeChanged(code) => {
                self.code = code;
                Task::none()
            }
            Message::Pair => {
                let host = self.host.trim().to_owned();
                let code = self.code.trim().to_owned();
                if host.is_empty() || code.is_empty() {
                    self.notice = Some("地址与配对码都要填".into());
                    return Task::none();
                }
                self.begin(Some(PairRequest { host, code }))
            }
            Message::Runtime { generation, event } => {
                if generation != self.generation {
                    return Task::none();
                }
                self.on_runtime(event)
            }
            Message::SelectThread(thread_id) => {
                self.selected = Some(thread_id.clone());
                // 条目只从线程流来：切换会话 = 换订阅，游标带这个线程上次追平的位置。
                let after = self
                    .thread_cursors
                    .get(&thread_id)
                    .and_then(|cursor| cursor.last);
                self.resubscribe_thread(&thread_id, after)
            }
            Message::NewSession => self.new_session(),
            Message::DraftChanged(draft) => {
                self.draft = draft;
                Task::none()
            }
            Message::SendPrompt => self.send_prompt(),
            Message::Back => {
                self.selected = None;
                Task::none()
            }
        }
    }

    /// 开始一次连接：递增代号、清空上一条连接的界面状态，再后台组装 supervisor。
    fn begin(&mut self, request: Option<PairRequest>) -> Task<Message> {
        self.generation += 1;
        let generation = self.generation;
        self.handle = None;
        self.connection = ConnectionState::Disconnected;
        self.server = None;
        self.sessions.clear();
        self.lines.clear();
        self.selected = None;
        // 重新配对可能换了一台 server：游标不能跨 server 复用。
        self.shell = Cursor::default();
        self.thread_cursors.clear();
        self.agents_revision = 0;
        self.error = None;
        self.notice = None;
        if let Some(request) = &request {
            self.host = request.host.clone();
        }
        Task::perform(start_connection(generation, request), move |outcome| {
            Message::Started {
                generation,
                outcome,
            }
        })
    }

    fn adopt_handle(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let mut slot = lock(&HANDLE);
        if slot.as_ref().is_some_and(|(generation, _)| *generation == self.generation) {
            self.handle = slot.take().map(|(_, handle)| handle);
        }
    }

    fn send(&mut self, method: ClientMethod) -> Task<Message> {
        match &self.handle {
            Some(handle) => {
                if let Err(error) = handle.send(method) {
                    self.notice = Some(error);
                }
            }
            None => self.notice = Some("还没有连上 server，命令没有发出".to_owned()),
        }
        Task::none()
    }

    /// 重发壳订阅：`after` 为 `None` = 重新拿快照（首次连接或 `snapshot-required`）。
    fn resubscribe_shell(&mut self, after: Option<u64>) -> Task<Message> {
        self.send(ClientMethod::SubscribeShell {
            after_sequence: after,
            request_completion_marker: Some(true),
        })
    }

    /// 订阅/续传一个线程的流。
    fn resubscribe_thread(&mut self, thread_id: &str, after: Option<u64>) -> Task<Message> {
        self.send(ClientMethod::SubscribeThread {
            thread_id: thread_id.to_owned(),
            after_sequence: after,
            request_completion_marker: Some(true),
        })
    }

    fn on_runtime(&mut self, event: RuntimeEvent) -> Task<Message> {
        match event {
            RuntimeEvent::StateChanged(state) => {
                let ready = matches!(state, ConnectionState::Ready { .. });
                if let ConnectionState::Ready { descriptor, .. } = &state {
                    self.server = Some(descriptor.clone());
                }
                self.connection = state;
                if ready {
                    self.error = None;
                    // v4：状态只有订阅才有。带游标订阅壳，断线期间漏的增量由 server 重放；
                    // agent 列表是 server 配置，另走一条整份覆盖的流。
                    let after = self.shell.last;
                    Task::batch(vec![
                        self.resubscribe_shell(after),
                        self.send(ClientMethod::SubscribeServerConfig),
                    ])
                } else {
                    Task::none()
                }
            }
            RuntimeEvent::Host(frame) => self.on_frame(frame),
            RuntimeEvent::Failed { reason } => {
                // 不可重试：supervisor 已退出，等用户重新配对或改地址。
                self.error = Some(reason);
                self.handle = None;
                self.connection = ConnectionState::Disconnected;
                Task::none()
            }
            RuntimeEvent::Warning(warning) => {
                self.notice = Some(warning);
                Task::none()
            }
        }
    }

    /// 应答与流项分开处理：v4 的应答只带一元方法的返回值，状态变化一律从流来。
    fn on_frame(&mut self, frame: ServerFrame) -> Task<Message> {
        match frame {
            ServerFrame::Response { result, .. } => match result {
                ResponseResult::Ack => Task::none(),
                ResponseResult::Error { message } => {
                    self.notice = Some(message);
                    Task::none()
                }
                ResponseResult::Ok { value } => self.on_value(value),
            },
            ServerFrame::Stream { item, .. } => self.on_stream(item),
        }
    }

    fn on_value(&mut self, value: ResponseValue) -> Task<Message> {
        match value {
            ResponseValue::Threads(threads) => self.sessions = threads,
            // `/agents` 类查询的应答仍可用（同样按 revision 更新）。
            ResponseValue::Agents(configured) => self.merge_agents(configured),
            ResponseValue::Projects(projects) => self.projects = projects,
            ResponseValue::ThreadCreated { thread_id, thread } => {
                self.upsert_session(thread);
                self.selected = Some(thread_id.clone());
                self.draft.clear();
                self.notice = None;
                // 新建后立刻订阅它的线程流：条目只从流来。
                let after = self
                    .thread_cursors
                    .get(&thread_id)
                    .and_then(|cursor| cursor.last);
                return self.resubscribe_thread(&thread_id, after);
            }
            // 模型选择、导入、worktree、客户端管理等桌面端能力 Web 首版不展示。
            _ => {}
        }
        Task::none()
    }

    fn on_stream(&mut self, item: StreamItem) -> Task<Message> {
        match item {
            StreamItem::Shell(item) => self.on_shell(item),
            // 线程项自带 thread_id：不用记订阅时的流 id。
            StreamItem::Thread { thread_id, item } => self.on_thread(thread_id, item),
            // server 配置：整份覆盖、无序号，不进壳游标。
            StreamItem::ServerConfig(ServerConfigItem::Configured { agents }) => {
                self.merge_agents(agents);
                Task::none()
            }
        }
    }

    fn on_shell(&mut self, item: ShellStreamItem) -> Task<Message> {
        // 有号项统一先过游标：重复的丢、缺口的重订阅，别把越序状态画到界面上。
        let sequence = match &item {
            ShellStreamItem::ProjectUpdated { sequence, .. }
            | ShellStreamItem::ProjectRemoved { sequence, .. }
            | ShellStreamItem::ThreadUpdated { sequence, .. }
            | ShellStreamItem::ThreadRemoved { sequence, .. } => Some(*sequence),
            ShellStreamItem::Synchronized
            | ShellStreamItem::SnapshotRequired
            | ShellStreamItem::Snapshot { .. } => None,
        };
        if let Some(sequence) = sequence {
            match self.shell.accept(sequence) {
                Step::Apply => {}
                Step::Drop => return Task::none(),
                Step::Gap => {
                    let after = self.shell.last;
                    return self.resubscribe_shell(after);
                }
            }
        }
        match item {
            ShellStreamItem::Synchronized => {}
            ShellStreamItem::SnapshotRequired => {
                // 重放不了（缺口太大 / 已被裁剪）：丢掉游标重新拿快照。
                self.shell.invalidate();
                return self.resubscribe_shell(None);
            }
            ShellStreamItem::Snapshot { snapshot } => {
                let ShellSnapshot {
                    snapshot_sequence,
                    projects,
                    threads,
                    archived_threads,
                } = snapshot;
                self.shell.reset(snapshot_sequence);
                self.projects = projects;
                self.sessions = threads;
                self.sessions.extend(archived_threads);
            }
            ShellStreamItem::ProjectUpdated { project, .. } => {
                match self
                    .projects
                    .iter_mut()
                    .find(|existing| existing.id == project.id)
                {
                    Some(existing) => *existing = project,
                    None => self.projects.push(project),
                }
            }
            ShellStreamItem::ProjectRemoved { project_id, .. } => {
                self.projects.retain(|project| project.id != project_id);
            }
            ShellStreamItem::ThreadUpdated { thread, .. } => self.upsert_session(thread),
            ShellStreamItem::ThreadRemoved { thread_id, .. } => {
                self.sessions
                    .retain(|session| session.thread_id != thread_id);
                self.lines.remove(&thread_id);
                self.thread_cursors.remove(&thread_id);
                if self.selected.as_deref() == Some(thread_id.as_str()) {
                    self.selected = None;
                }
            }
        }
        Task::none()
    }

    fn on_thread(&mut self, thread_id: String, item: ThreadStreamItem) -> Task<Message> {
        match item {
            ThreadStreamItem::Synchronized => Task::none(),
            ThreadStreamItem::SnapshotRequired => {
                if let Some(cursor) = self.thread_cursors.get_mut(&thread_id) {
                    cursor.invalidate();
                }
                self.resubscribe_thread(&thread_id, None)
            }
            ThreadStreamItem::Snapshot { snapshot } => {
                // 快照是权威内容：先清空再按序重放，避免重连后重复堆叠。
                let lines = self.lines.entry(thread_id.clone()).or_default();
                lines.clear();
                for entry in &snapshot.entries {
                    thread::upsert(lines, entry);
                }
                self.thread_cursors
                    .entry(thread_id)
                    .or_default()
                    .reset(snapshot.snapshot_sequence);
                Task::none()
            }
            ThreadStreamItem::Event { sequence, event } => {
                let step = self
                    .thread_cursors
                    .entry(thread_id.clone())
                    .or_default()
                    .accept(sequence);
                match step {
                    Step::Apply => self.on_thread_event(&thread_id, event),
                    Step::Drop => Task::none(),
                    Step::Gap => {
                        let after = self
                            .thread_cursors
                            .get(&thread_id)
                            .and_then(|cursor| cursor.last);
                        self.resubscribe_thread(&thread_id, after)
                    }
                }
            }
        }
    }

    fn on_thread_event(&mut self, thread_id: &str, event: ThreadEvent) -> Task<Message> {
        match event {
            ThreadEvent::Entries { entries } => {
                let lines = self.lines.entry(thread_id.to_owned()).or_default();
                for entry in &entries {
                    // 回合结束由 `State` 条目表达：顺手清掉「等待权限」之类的提示。
                    if matches!(entry, ThreadEntry::State(ThreadState::Idle { .. })) {
                        self.notice = None;
                    }
                    thread::upsert(lines, entry);
                }
            }
            ThreadEvent::PermissionRequested { .. } => {
                // TODO(web)：权限弹层还没接（acp_ui 的确认组件是桌面端路径）。
                // 先明确告知用户去桌面端处理，避免会话看起来「卡住」。
                self.notice =
                    Some(format!("会话 {thread_id} 在等待权限确认：Web 端暂不支持，请用桌面端处理"));
            }
            ThreadEvent::ElicitationRequested { .. } => {
                // TODO(web)：elicitation 弹层同上。
                self.notice = Some(format!(
                    "会话 {thread_id} 在等待补充信息：Web 端暂不支持，请用桌面端处理"
                ));
            }
            ThreadEvent::ThreadEnded { reason } => {
                self.notice = Some(match reason {
                    Some(reason) => format!("会话 {thread_id} 已结束：{reason}"),
                    None => format!("会话 {thread_id} 已结束"),
                });
            }
            // 配置选项与子 agent 状态 Web 首版不展示。
            ThreadEvent::ConfigOptions { .. } | ThreadEvent::SubagentUpdate { .. } => {}
        }
        Task::none()
    }

    fn upsert_session(&mut self, session: ThreadSummary) {
        match self
            .sessions
            .iter_mut()
            .find(|existing| existing.thread_id == session.thread_id)
        {
            Some(existing) => *existing = session,
            None => self.sessions.push(session),
        }
    }

    /// agent 配置是整份覆盖：只按 `revision` 丢掉比已收到的更旧的一版。
    fn merge_agents(&mut self, configured: AgentsSnapshot) {
        if configured.revision < self.agents_revision {
            return;
        }
        self.agents_revision = configured.revision;
        self.agents = configured
            .agents
            .into_iter()
            .map(|agent| agent.name)
            .collect();
    }

    fn new_session(&mut self) -> Task<Message> {
        let Some(agent) = self.agents.first().cloned() else {
            self.notice = Some("server 上还没有可用 agent：先在桌面端配置".into());
            return Task::none();
        };
        let Some(project) = self.projects.first().cloned() else {
            self.notice = Some("server 上还没有项目：先在桌面端添加".into());
            return Task::none();
        };
        self.send(ClientMethod::ThreadNew {
            agent,
            project_id: project.id,
            model: None,
        })
    }

    fn send_prompt(&mut self) -> Task<Message> {
        let Some(thread_id) = self.selected.clone() else {
            return Task::none();
        };
        let text = self.draft.trim().to_owned();
        if text.is_empty() {
            return Task::none();
        }
        let task = self.send(ClientMethod::Prompt {
            thread_id: thread_id.clone(),
            text: text.clone(),
            steer: false,
        });
        self.draft.clear();
        // 用户输入不会由 server 广播回来（桌面端同样本地回显）。
        self.lines.entry(thread_id).or_default().push(Line::User(text));
        task
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::run(runtime_events)
    }

    fn view(&self) -> Element<'_, Message> {
        let body: Element<'_, Message> = match &self.selected {
            Some(thread_id) => self.view_thread(thread_id),
            None if self.connected() => self.view_sessions(),
            None => self.view_pairing(),
        };
        container(column![self.view_header(), body].spacing(12))
            .padding(16)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn connected(&self) -> bool {
        matches!(
            self.connection,
            ConnectionState::Ready { .. } | ConnectionState::Reconnecting { .. }
        )
    }

    fn view_header(&self) -> Element<'_, Message> {
        let status = match &self.connection {
            ConnectionState::Disconnected => "未连接".to_owned(),
            ConnectionState::Connecting => "正在连接…".to_owned(),
            ConnectionState::Authenticating => "正在认证…".to_owned(),
            ConnectionState::Ready { .. } => match &self.server {
                Some(server) => format!("已连接 {}（{}）", server.label, self.host),
                None => format!("已连接 {}", self.host),
            },
            ConnectionState::Reconnecting { attempt, .. } => {
                format!("连接断开，重试第 {attempt} 次…")
            }
        };
        column![
            row![text("aacode").size(18), text(status).size(12)].spacing(12),
            self.view_notice(),
        ]
        .spacing(4)
        .into()
    }

    fn view_notice(&self) -> Element<'_, Message> {
        match (&self.error, &self.notice) {
            (Some(error), _) => text(error.clone()).size(12).into(),
            (None, Some(notice)) => text(notice.clone()).size(12).into(),
            (None, None) => text("").size(12).into(),
        }
    }

    fn view_pairing(&self) -> Element<'_, Message> {
        let form = column![
            text("连接 aacode-server").size(20),
            text("地址填 server 启动信息里的「其它设备」那一行（host:port）").size(12),
            text_input("192.168.1.10:19999", &self.host).on_input(Message::HostChanged),
            text_input("配对码", &self.code).on_input(Message::CodeChanged),
            button("连接").on_press(Message::Pair),
        ]
        .spacing(8)
        .width(Length::Fixed(360.0));

        container(form).center(Length::Fill).into()
    }

    fn view_sessions(&self) -> Element<'_, Message> {
        let mut list = column![
            row![text("会话").size(16), button("新建").on_press(Message::NewSession)].spacing(8),
        ]
        .spacing(8);

        if self.sessions.is_empty() {
            list = list.push(text("还没有会话：点「新建」在 server 上开一个").size(12));
        }
        for session in &self.sessions {
            let title = session.title.clone().unwrap_or_else(|| session.cwd.clone());
            list = list.push(
                button(text(format!("{title} · {}", session.agent)))
                    .on_press(Message::SelectThread(session.thread_id.clone()))
                    .width(Length::Fill),
            );
        }

        scrollable(list).height(Length::Fill).into()
    }

    fn view_thread(&self, thread_id: &str) -> Element<'_, Message> {
        let title = self
            .sessions
            .iter()
            .find(|session| session.thread_id == thread_id)
            .and_then(|session| session.title.clone())
            .unwrap_or_else(|| thread_id.to_owned());

        let mut messages = column![].spacing(6);
        for line in self.lines.get(thread_id).into_iter().flatten() {
            messages = messages.push(line_view(line));
        }

        column![
            row![
                button("← 会话列表").on_press(Message::Back),
                text(title).size(16),
            ]
            .spacing(8),
            scrollable(messages).height(Length::Fill),
            row![
                text_input("输入消息，回车发送", &self.draft)
                    .on_input(Message::DraftChanged)
                    .on_submit(Message::SendPrompt),
                button("发送").on_press(Message::SendPrompt),
            ]
            .spacing(8),
        ]
        .spacing(8)
        .height(Length::Fill)
        .into()
    }
}

fn line_view(line: &Line) -> Element<'_, Message> {
    match line {
        Line::User(body) => container(iced::widget::text(body.clone()).size(14))
            .width(Length::Fill)
            .align_x(Alignment::End)
            .into(),
        Line::Assistant { text: body, .. } => iced::widget::text(body.clone()).size(14).into(),
        Line::Tool {
            title, status, ..
        } => iced::widget::text(format!("{title}（{status}）"))
            .size(12)
            .into(),
        Line::Notice(message) => iced::widget::text(format!("— {message} —")).size(12).into(),
    }
}

/// 订阅：把 supervisor 事件桥成 UI 消息。
fn runtime_events() -> impl Stream<Item = Message> {
    iced::stream::channel(64, async |mut output| {
        let Some(mut events) = lock(&EVENTS).take() else {
            return;
        };
        while let Some((generation, event)) = events.recv().await {
            if output
                .send(Message::Runtime { generation, event })
                .await
                .is_err()
            {
                break;
            }
        }
    })
}

/// 后台组装连接：读本地目录/凭据 → 决定目标 → 起 supervisor。
///
/// 目录与凭据只在这里出现，不进 UI 状态：它们不在浏览器里展示，也不需要跨消息传递。
async fn start_connection(generation: u64, request: Option<PairRequest>) -> Outcome {
    let store = Store::default();
    let mut warning = None;

    let catalog = match ConnectionCatalog::load(store.clone()).await {
        Ok(catalog) => catalog,
        Err(error) => {
            warning = Some(format!("连接目录损坏，已按空目录启动：{error}"));
            ConnectionCatalog::empty(store.clone())
        }
    };
    let profiles = match ConnectionProfiles::load(store.clone()).await {
        Ok(profiles) => profiles,
        Err(error) => {
            warning = Some(format!("连接配置损坏，已按空配置启动：{error}"));
            ConnectionProfiles::empty(store.clone())
        }
    };
    let credentials = match Credentials::load(store.clone()).await {
        Ok(credentials) => credentials,
        Err(error) => {
            warning = Some(format!("凭据库损坏，需要重新配对：{error}"));
            Credentials::empty(store)
        }
    };

    let Some((host, credential)) = resolve_target(&catalog, &credentials, request) else {
        return Outcome::NeedsPairing;
    };

    // 浏览器侧只有「地址 + 凭据」两个输入（fragment / 同源默认值）：按配对处理，
    // 首次连上后由 supervisor 落一条接入配置。
    let target = ConnectRequest::pairing(host, credential).identifying(web_client());
    let Started {
        manager,
        handle,
        events,
    } = ConnectionManager::start(
        ClientConnector,
        target,
        catalog,
        profiles,
        credentials,
        RetryPolicy::default(),
    );

    *lock(&HANDLE) = Some((generation, handle));
    wasm_bindgen_futures::spawn_local(manager.run());
    wasm_bindgen_futures::spawn_local(forward(generation, events));
    Outcome::Connecting(warning)
}

/// 连谁：显式配对优先，其次用目录里最近一台还留着凭据的 server（需求 R5），
/// 最后退回「页面同源的 server + 空凭据」——同机 loopback 免配对（R1）靠它，
/// 需要配对时 server 会用 `AuthFailure::CredentialRequired` 明确拒绝。
fn resolve_target(
    catalog: &ConnectionCatalog<Store>,
    credentials: &Credentials<Store>,
    request: Option<PairRequest>,
) -> Option<(String, String)> {
    if let Some(request) = request {
        return Some((request.host, request.code));
    }
    if let Some((host, credential)) = catalog.entries().into_iter().rev().find_map(|entry| {
        // 目录按「环境 → 路由」存：这里只用有直连地址的那条路由。
        let host = entry.direct_hosts().next()?;
        // 凭据按接入配置 id 落库；主环境没有 id，退回 server_id。
        let key = entry
            .route_for_host(host)
            .and_then(|route| route.target.connection_id())
            .map(str::to_owned)
            .unwrap_or_else(|| entry.server_id.clone());
        credentials
            .token(&key)
            .map(|credential| (host.to_owned(), credential))
    }) {
        return Some((host, credential));
    }
    let host = pairing::default_host();
    (!host.is_empty()).then_some((host, String::new()))
}

async fn forward(generation: u64, mut events: mpsc::UnboundedReceiver<RuntimeEvent>) {
    while let Some(event) = events.recv().await {
        let sender = lock(&SENDER).as_ref().cloned();
        let Some(sender) = sender else {
            return;
        };
        if sender.send((generation, event)).is_err() {
            return;
        }
    }
}

fn web_client() -> ClientInfo {
    ClientInfo {
        label: pairing::device_label(),
        kind: ClientKind::Web,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        // 协议版本由传输层（aacode_transport）填，这里不猜。
        protocol_version: 0,
    }
}
