//! Web 客户端的状态与视图。
//!
//! 连接不在 UI 里管：探测、认证、退避、重连全在 `aacode_connection::ConnectionManager`，
//! 这里只消费 `Event`、往 `ConnectionHandle` 发命令（和桌面端同一条路径）。
//! 浏览器没有 tokio runtime：supervisor 由 iced 的 wasm executor 跑，定时与时钟在
//! `aacode_connection::clock` 里已经分平台实现。

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use acp_types::ThreadSummary;
use aacode_contracts::{
    ClientInfo, ClientKind, ClientMessage, HostFrame, HostMessage, Project, ResponseResult,
    ServerDescriptor,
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
    projects: Vec<Project>,
    sessions: Vec<ThreadSummary>,
    selected: Option<String>,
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
            projects: Vec::new(),
            sessions: Vec::new(),
            selected: None,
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
                // 向 server 要条目快照：Web 端不保留本地历史，刷新/重连后靠它重建。
                self.send(ClientMessage::ThreadOpen { thread_id })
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

    fn send(&mut self, message: ClientMessage) -> Task<Message> {
        match &self.handle {
            Some(handle) => {
                if let Err(error) = handle.send(message) {
                    self.notice = Some(error);
                }
            }
            None => self.notice = Some("还没有连上 server，命令没有发出".to_owned()),
        }
        Task::none()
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
                    return Task::batch(vec![
                        self.send(ClientMessage::ThreadList),
                        self.send(ClientMessage::AgentList),
                        self.send(ClientMessage::ProjectList { after_sequence: None }),
                    ]);
                }
                Task::none()
            }
            RuntimeEvent::Host(frame) => self.on_host_frame(frame),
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

    /// 应答与推送走同一套处理；Web 首版不做缺口检测（重连后靠 ThreadOpen 快照）。
    fn on_host_frame(&mut self, frame: HostFrame) -> Task<Message> {
        let message = match frame {
            HostFrame::Event { event, .. } => event,
            HostFrame::Response { result, .. } => match result {
                ResponseResult::Ok { message } => message,
                ResponseResult::Ack => return Task::none(),
                ResponseResult::Error { message } => HostMessage::Error { message },
            },
        };
        self.on_host(message)
    }

    fn on_host(&mut self, message: HostMessage) -> Task<Message> {
        match message {
            HostMessage::ThreadListed { threads } => self.sessions = sessions,
            HostMessage::Agents { agents, .. } => {
                self.agents = agents.into_iter().map(|agent| agent.name).collect();
            }
            HostMessage::Projects { projects, .. } => self.projects = projects,
            HostMessage::ThreadCreated {
                thread_id,
                summary,
                ..
            } => {
                if !self
                    .sessions
                    .iter()
                    .any(|session| session.thread_id == thread_id)
                {
                    self.sessions.push(summary);
                }
                self.selected = Some(thread_id.clone());
                self.draft.clear();
                self.notice = None;
                // 协议 v3：条目只推给打开过该线程的连接，新建后先订阅。
                return self.send(ClientMessage::ThreadOpen { thread_id });
            }
            HostMessage::Entry { thread_id, entry } => {
                let lines = self.lines.entry(thread_id).or_default();
                thread::upsert(lines, &entry);
            }
            HostMessage::ThreadEntries {
                thread_id, entries, ..
            } => {
                // 快照是权威内容：先清空再按序重放，避免重连后重复堆叠。
                let lines = self.lines.entry(thread_id).or_default();
                lines.clear();
                for entry in &entries {
                    thread::upsert(lines, entry);
                }
            }
            HostMessage::TurnEnd { .. } => self.notice = None,
            HostMessage::PermissionRequest { thread_id, .. } => {
                // TODO(web)：权限弹层还没接（acp_ui 的确认组件是桌面端路径）。
                // 先明确告知用户去桌面端处理，避免会话看起来「卡住」。
                self.notice =
                    Some(format!("会话 {thread_id} 在等待权限确认：Web 端暂不支持，请用桌面端处理"));
            }
            HostMessage::ElicitationRequest { thread_id, .. } => {
                // TODO(web)：elicitation 弹层同上。
                self.notice = Some(format!(
                    "会话 {thread_id} 在等待补充信息：Web 端暂不支持，请用桌面端处理"
                ));
            }
            HostMessage::ThreadEnded {
                thread_id,
                reason,
            } => {
                self.notice = Some(match reason {
                    Some(reason) => format!("会话 {thread_id} 已结束：{reason}"),
                    None => format!("会话 {thread_id} 已结束"),
                });
            }
            HostMessage::Error { message } => self.notice = Some(message),
            // 模型选择、导入、worktree 等桌面端能力 Web 首版不展示。
            _ => {}
        }
        Task::none()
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
        self.send(ClientMessage::ThreadNew {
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
        let task = self.send(ClientMessage::Prompt {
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
        // 凭据按接入配置 id 落库；主环境没有 id，退回 server_id。
        let key = entry.connection_id.unwrap_or(entry.server_id);
        credentials
            .token(&key)
            .map(|credential| (entry.host, credential))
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
