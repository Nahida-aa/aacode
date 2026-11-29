//! aacode 桌面端：纯 ACP 客户端的 GUI 前端。
//!
//! 第一版只搭骨架：标题栏（左右侧边栏切换 + 窗口控制 3 键）+ 主区占位。
//! 不连 ACP、不读设置。

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    ContextChip, ContextMenu, ContextMenuEntry, PopoverAnchor, PopoverMenu, Toast, Tooltip,
    WindowButtonLayout, WindowControl, toast_overlay,
};
use iced::widget::{
    button, column, container, row, scrollable, text, text_editor, text_input,
};
use iced::{Alignment, Element, Length, Task, window};
use std::path::{Path, PathBuf};
use workspace::{MultiWorkspace, SidebarSide};

mod sidebar;
mod right_sidebar;
mod local_server;
mod server_client;
mod settings_ui;
use right_sidebar::{Entry, RightSidebar, load_entries};
use settings_ui::{Message as SettingsMessage, SettingsUi};
use sidebar::{ProjectGroupInfo, SidebarMessage, ThreadInfo, ThreadSidebar};

/// 已连接 server 的句柄。命令通道由 subscription 建立后回传。
struct ServerSession {
    descriptor: aacode_protocol::ServerDescriptor,
    outgoing: tokio::sync::mpsc::UnboundedSender<aacode_protocol::ClientMessage>,
}

/// 项目头 `+` 弹出的 "New Thread In…" 菜单状态。
///
/// 对应 Zed `sidebar.rs` 的 `project-header-new-thread`：`PopoverMenu` 挂在按钮上，
/// 内容是一条 header、该 project group 下的 workspace 行，以及 worktree 子菜单。
/// aacode 一个项目就是一个 workspace，所以菜单里只有一行。
#[derive(Debug, Clone, PartialEq)]
struct NewThreadMenu {
    /// 触发按钮右下角（窗口坐标）：菜单以 TopRight 贴在这里。
    anchor: iced::Point,
    /// 菜单所属项目（Zed 只列该 project group 下的 workspace）。
    project_id: String,
    /// `Create New Worktree…` 子菜单左上角；None = 未展开。
    worktree_menu: Option<iced::Point>,
}

/// 菜单宽度（Zed `CONTEXT_MENU_MIN_WIDTH`）。
const NEW_THREAD_MENU_WIDTH: f32 = 200.0;
/// 菜单条目行高：Zed 14px 字号 × Comfortable 行高 1.618 ≈ 23px。
const NEW_THREAD_MENU_ITEM_HEIGHT: f32 = 23.0;
/// 菜单/子菜单贴窗口边缘时的最小留白（Zed `snap_to_window_with_margin(8)`）。
const NEW_THREAD_MENU_MARGIN: f32 = 8.0;

/// 应用状态：iced 里所有业务状态都在这里，`view(&self)` 从它构造 UI。
struct App {
    theme: AppTheme,
    /// agent.message_editor_min_lines（Zed 默认 4，max = min*2）。
    message_editor_min_lines: usize,
    /// agent.max_content_width（默认 850）。
    max_content_width: usize,
    /// 主题选择方式（static / dynamic），对应设置 theme.selection。
    theme_selection: String,
    /// static 主题名 / dynamic 的明暗主题名。
    theme_name: String,
    theme_light: String,
    theme_dark: String,
    /// 实际明暗模式（light / dark / system），对应设置 theme.mode。
    theme_mode: String,
    /// 系统明暗（theme.mode = system 时用）。
    system_mode: iced::theme::Mode,
    workspace: MultiWorkspace<ThreadSidebar, RightSidebar>,
    /// 窗口按钮布局：boot 时从系统设置读一次（gsettings/kwinrc），不在 view 里反复读。
    button_layout: WindowButtonLayout,
    /// 正在拖侧边栏宽度手柄（全局指针事件驱动）。
    resizing_sidebar: Option<SidebarSide>,
    /// 标题栏按下后等待第一次移动才真正拖窗口（Zed 同款，避免和双击最大化冲突）。
    pending_window_drag: Option<window::Id>,
    /// 最后指针位置（ButtonPressed 不带坐标）。
    last_cursor: Option<iced::Point>,
    viewport: iced::Size,
    /// 主窗口焦点（标题栏活跃/非活跃取色）。
    main_focused: bool,
    /// 设置窗口焦点（同样要跟踪，不能共用一个 bool）。
    settings_focused: bool,
    /// Add Project popover 的位置与搜索文本（内容在 view 里构造）。
    project_menu: Option<iced::Point>,
    /// 项目头 `+` 的 "New Thread In…" 菜单（Zed `Start New Agent Thread`）。
    new_thread_menu: Option<NewThreadMenu>,
    project_search: String,
    /// 当前打开项目目录（只在内存里，暂不持久化）。
    project_path: Option<PathBuf>,
    /// 设置界面状态。
    settings: SettingsUi,
    /// 独立设置窗口（None = 没开）。
    settings_window: Option<window::Id>,
    /// 连接 server 的浮层锚点。
    connect_menu: Option<iced::Point>,
    remote_host: String,
    remote_code: String,
    /// 当前订阅的 server（host, 凭据）；Some 时启用 WS subscription。
    active_connection: Option<(String, String)>,
    /// 当前连接的 host（自动连接时也要记住，供上报项目用）。
    connected_host: String,
    /// 同机引导文件里的 server_id；连接后校验，防止连错端口上的其它服务。
    expected_server_id: Option<String>,
    /// 已连接的会话：descriptor + 命令通道。
    server: Option<ServerSession>,
    /// server 分配给本次连接的 id（判断广播是不是自己发起的）。
    my_client_id: Option<String>,
    server_status: String,
    prompt_text: String,
    /// 每个会话一个 AgentPanel 实例（Zed ConversationView 同款）。
    panels: std::collections::HashMap<String, acp_ui::AgentPanel>,
    /// 无选中会话时用的面板实例。
    fallback_panel: acp_ui::AgentPanel,
    /// 输入 @ / / 时弹出的补全菜单。
    current_session: Option<String>,
    /// server 推来的会话摘要与项目，用来构建「项目 → 会话」分组。
    server_sessions: Vec<acp_client::SessionSummary>,
    /// 每个 session 的 config options（agent 上报，整体替换）。
    config_options: std::collections::HashMap<String, Vec<acp_client::ConfigOption>>,
    projects: Vec<aacode_protocol::Project>,
    recent_projects: Vec<String>,
    /// 已应用的项目增量版本号；用于忽略过期广播和断线续传。
    project_sequence: Option<u64>,
    current_project: Option<String>,
    agents: Vec<acp_client::AgentDescriptor>,
    selected_agent: Option<String>,
    catalog: aacode_remote_client::ConnectionCatalog,
    /// 设置窗口标题栏按下后等首次移动才 drag（同主窗口逻辑）。
    settings_pending_drag: bool,
    /// 设置窗口内最后的指针位置（给 Theme Mode 菜单定位）。
    settings_cursor: Option<iced::Point>,
    /// 底部 toast（Zed ToastLayer）。
    toast: Option<Toast<Message>>,
    /// toast 计时代次：避免旧计时器清掉新 toast。
    toast_epoch: u64,
    toast_hovered: bool,
}

impl Drop for App {
    fn drop(&mut self) {
        local_server::stop_local_server();
    }
}

/// 所有状态变更都经这里。
#[derive(Debug, Clone)]
enum Message {
    ToggleSidebar(SidebarSide),
    /// 侧边栏自己抛出的消息（新线程 / 打开线程 / 关闭）。
    SidebarMessage(window::Id, SidebarSide, SidebarMessage),
    /// Add Project 菜单：用最后指针位置弹出 / 关闭。
    OpenProjectMenu,
    DismissProjectMenu,
    /// "New Thread In…" 菜单：选中项目行 = 用当前 agent 新建会话。
    NewThreadMenuCreate,
    /// "New Thread In…" 菜单：悬停/点击 `Create New Worktree…` 展开子菜单。
    NewThreadMenuWorktreeHover,
    /// 子菜单占位项 `Based on main`（worktree 尚未接入）。
    NewThreadMenuWorktree,
    DismissNewThreadMenu,
    /// 弹原生目录选择框（Zed `Open Local Folders`）。
    OpenLocalFolder,
    /// 目录选择结果（取消为 None）。
    FolderPicked(Option<PathBuf>),
    /// 异步读完项目目录的文件树。
    ProjectEntriesLoaded(Vec<Entry>),
    /// 设置界面消息。
    SettingsMessage(SettingsMessage),
    SettingsWindowOpened(window::Id),
    SystemThemeChanged(iced::theme::Mode),
    ShowToast(Box<Toast<Message>>),
    DismissToast(u64),
    ToastHovered(bool),
    /// 复制 toast 原文到剪贴板。
    CopyText(String),
    /// 移除当前项目上下文芯片。
    AgentPanel(acp_ui::Message),
    ClearProjectContext,
    /// 某个窗口被关掉（系统 X 按钮）。
    WindowClosed(window::Id),
    OpenRemoteFolder,
    ProjectSearch(String),
    OpenConnectMenu,
    DismissConnectMenu,
    RemoteHostChanged(String),
    RemoteCodeChanged(String),
    ServerConnect { host: String, code: String },
    /// 启动本机 server 的结果（t3code DesktopBackend 同款流程）。
    LocalServerStarted(Result<aacode_protocol::LocalBootstrap, String>),
    ServerEvent(server_client::Event),
    PromptChanged(String),
    PromptEdit(text_editor::Action),
    OpenFileMention,
    MentionOptions(Vec<String>),
    InsertMention(String),
    DismissMention,
    /// 键盘 Enter：普通=发送，Ctrl/Cmd=换行。
    PromptEnter(bool, window::Id),
    SendPrompt,
    WindowControl(window::Id, WindowControl),
    /// 点搜索按钮（占位，还没设计搜索行为）。
    Search,
    DragWindow(window::Id),
    DragResize(window::Id, window::Direction),
    SidebarResizeStart(SidebarSide),
    SidebarResetWidth(SidebarSide),
    CursorMoved(iced::Point, window::Id),
    MouseUp,
    Resized(iced::Size),
    FocusChanged(bool, window::Id),
}

/// 自实现 Program：函数式 `application` 的 view 拿不到 window id，
/// 多窗口（主窗口 + 独立设置窗口）必须按 id 分发视图。
struct AacodeProgram;

impl iced::Program for AacodeProgram {
    type State = App;
    type Message = Message;
    type Theme = iced::Theme;
    type Renderer = iced::Renderer;
    type Executor = iced::executor::Default;

    fn name() -> &'static str {
        "aacode"
    }

    fn settings(&self) -> iced::Settings {
        iced::Settings::default()
    }

    fn window(&self) -> Option<window::Settings> {
        Some(window_settings())
    }

    fn boot(&self) -> (Self::State, Task<Self::Message>) {
        App::boot()
    }

    fn update(&self, state: &mut Self::State, message: Self::Message) -> Task<Self::Message> {
        App::update(state, message)
    }

    fn view<'a>(
        &self,
        state: &'a Self::State,
        window_id: window::Id,
    ) -> Element<'a, Self::Message> {
        if state.settings_window == Some(window_id) {
            let content = settings_ui::window_view(
                &state.settings,
                &state.theme,
                state.button_layout,
                state.settings_focused,
            )
                .map(Message::SettingsMessage);
            // 设置窗口同样关掉了系统装饰，需要自绘缩放热区。
            iced::widget::Stack::with_children(vec![content, resize_handles(window_id)])
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            App::view(state, window_id)
        }
    }

    fn title(&self, state: &Self::State, window_id: window::Id) -> String {
        if state.settings_window == Some(window_id) {
            "aacode — Settings".to_owned()
        } else {
            "aacode".to_owned()
        }
    }

    fn subscription(&self, state: &Self::State) -> iced::Subscription<Self::Message> {
        App::subscription(state)
    }

    fn theme(&self, _state: &Self::State, _window: window::Id) -> Option<Self::Theme> {
        None
    }
}

/// 设置窗口用系统标题栏、居中、固定初始尺寸（对应 Zed 的独立 Settings 窗口）。
fn settings_window_settings() -> window::Settings {
    window::Settings {
        // Zed DEFAULT_ADDITIONAL_WINDOW_SIZE = 900x750（6:5）。
        size: iced::Size::new(900.0, 750.0),
        // 最小宽度 = nav 226 + 内容 400，最小高度 240（Zed 同款）。
        min_size: Some(iced::Size::new(626.0, 240.0)),
        position: window::Position::Centered,
        // Zed 设置窗口用自绘标题栏，我们也关掉系统装饰。
        decorations: false,
        ..window::Settings::default()
    }
}

/// 把已开的窗口提到前台（对应 Zed 的 `activate_window()`）。
///
/// iced 的等价物是 [`window::gain_focus`]，底层走 winit `Window::focus_window`：
/// X11 发 `_NET_ACTIVE_WINDOW`，Windows/macOS 也支持。Wayland 下 winit 的
/// `focus_window` 是空实现（协议不允许客户端直接抢焦点），只能改用
/// [`window::request_user_attention`] 触发 `xdg_activation_v1` 的激活请求 ——
/// compositor 支持时会置前，否则通常表现为任务栏提示。
fn activate_window(id: window::Id) -> Task<Message> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        window::request_user_attention(id, Some(window::UserAttention::Informational))
    } else {
        window::gain_focus(id)
    }
}

fn main() -> Result<(), iced_winit::Error> {
    // 编辑器字体目前没有随包资源，先注册 iced 默认字体作为 buffer_font；
    // SettingsSectionHeader 的 Label 会走这个抽象（Zed buffer_font）。
    aa_ui_iced::set_buffer_font(iced::Font::DEFAULT);
    // 解析 --user-data-dir（Zed 同名参数）：所有状态放进隔离目录。
    // 设置文件路径优先级：AACODE_SETTINGS > <user-data-dir>/settings.jsonc > 默认路径。
    let settings_path = parse_user_data_dir(std::env::args().skip(1).collect())
        .map(|dir| dir.join("settings.jsonc"));
    SETTINGS_PATH.set(settings_path).ok();

    iced_winit::run(AacodeProgram)
}

/// 从 CLI 参数里取 --user-data-dir <DIR>。
fn parse_user_data_dir(args: Vec<String>) -> Option<std::path::PathBuf> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--user-data-dir" {
            return iter.next().map(std::path::PathBuf::from);
        }
    }
    None
}

/// CLI 指定的设置路径（一次性写入，boot 时读）。
static SETTINGS_PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();

impl App {
    /// 当前会话的面板实例（每会话一份状态，Zed ConversationView 同款）。
    fn active_panel(&self) -> &acp_ui::AgentPanel {
        self.current_session
            .as_ref()
            .and_then(|id| self.panels.get(id))
            .unwrap_or(&self.fallback_panel)
    }

    fn active_panel_mut(&mut self) -> &mut acp_ui::AgentPanel {
        if let Some(id) = self.current_session.clone() {
            if !self.panels.contains_key(&id) {
                self.panels.insert(id.clone(), acp_ui::AgentPanel::new(&id));
            }
            self.panels.get_mut(&id).unwrap()
        } else {
            &mut self.fallback_panel
        }
    }

    fn send_prompt_text(&mut self, text: String) -> Task<Message> {
        if self.server.is_some() && self.current_session.is_some() {
            self.active_panel_mut().push_line(format!("you> {text}"));
            let session = self.server.as_ref().unwrap();
            let id = self.current_session.clone().unwrap();
            let _ = session.outgoing.send(aacode_protocol::ClientMessage::Prompt {
                session_id: id,
                text,
                steer: true,
            });
        } else {
            self.server_status = "没有当前会话：先在左侧选择一个会话".to_owned();
        }
        Task::none()
    }

    fn boot() -> (Self, Task<Message>) {
        // 窗口按钮布局只在这里从设置解析一次，标题栏和两侧 sidebar 共用同一份。
        // 之前 sidebar 自己 read_from_system()，导致标题栏隐藏右按钮组后 sidebar
        // 没画出来（设置选 standard 时右侧栏只剩切换按钮）。
        let layout_value = aacode_settings::Settings::load(&settings_file_path())
            .map(|settings| settings.title_bar.button_layout.clone())
            .unwrap_or_else(|_| "platform_default".to_owned());
        let button_layout = button_layout_from_setting(&layout_value);
        let agent_settings = aacode_settings::Settings::load(&settings_file_path())
            .map(|settings| settings.agent)
            .unwrap_or_default();
        let message_editor_min_lines = agent_settings.message_editor_min_lines;
        let max_content_width = agent_settings.max_content_width;
        let theme = aacode_settings::Settings::load(&settings_file_path())
            .map(|settings| settings.theme.clone())
            .unwrap_or_default();
        let theme_selection = theme.selection;
        let theme_name = theme.name;
        let theme_light = theme.light;
        let theme_dark = theme.dark;
        let theme_mode = theme.mode;
        let mut left = ThreadSidebar::new();
        left.set_button_layout(button_layout);
        let mut right = RightSidebar::new();
        right.set_button_layout(button_layout);
        let catalog = aacode_remote_client::ConnectionCatalog::load()
            .unwrap_or_else(|_| unreachable!("连接目录读取失败"));
        // 启动时后台自动连接：同机读 server 写的引导文件（含真实 host + 身份 + token，
        // 免配对码也不会连错端口）；否则用目录里保存的远端长效令牌。
        let (auto, expected_server_id) = match aacode_remote_client::local_bootstrap() {
            Some(bootstrap) => (
                Some((bootstrap.host.clone(), bootstrap.token)),
                Some(bootstrap.server_id),
            ),
            None => (
                catalog.entries().iter()
                    .filter(|entry| std::net::TcpStream::connect(&entry.host).is_ok())
                    .find_map(|entry| {
                        entry.access_token.as_ref().map(|token| (
                            entry.host.clone(), token.clone(),
                        ))
                    }),
                None,
            ),
        };
        let connected_host = auto.as_ref().map(|(host, _)| host.clone()).unwrap_or_default();
        // 手动连接框不写死端口：优先用引导/目录里已知的地址，否则留空让用户填。
        let remote_host_default = if !connected_host.is_empty() {
            connected_host.clone()
        } else {
            catalog.entries().first().map(|entry| entry.host.clone()).unwrap_or_default()
        };
        let initial_status = if auto.is_some() {
            "后台连接已保存的 server…".to_owned()
        } else {
            "未连接：点 Add Project → Open Remote Folder 连接 server".to_owned()
        };
        (
            Self {
                theme: theme_from_settings(
                    &theme_selection,
                    &theme_name,
                    &theme_mode,
                    iced::theme::Mode::Dark,
                ),
                message_editor_min_lines,
                max_content_width,
                theme_selection: theme_selection.clone(),
                theme_name: theme_name.clone(),
                theme_light: theme_light.clone(),
                theme_dark: theme_dark.clone(),
                theme_mode: theme_mode.clone(),
                system_mode: iced::theme::Mode::Dark,
                workspace: MultiWorkspace::new(left, right),
                resizing_sidebar: None,
                pending_window_drag: None,
                last_cursor: None,
                viewport: iced::Size::new(1280.0, 800.0),
                main_focused: true,
                settings_focused: true,
                project_menu: None,
                new_thread_menu: None,
                project_search: String::new(),
                project_path: None,
                settings: SettingsUi::new(layout_value, theme_selection.clone(), theme_mode.clone()),
                settings_window: None,
                connect_menu: None,
                remote_host: remote_host_default,
                remote_code: String::new(),
                connected_host,
                expected_server_id,
                active_connection: auto,
                server: None,
                my_client_id: None,
                server_status: initial_status,
                prompt_text: String::new(),
                panels: std::collections::HashMap::new(),
                fallback_panel: acp_ui::AgentPanel::new("none"),
                current_session: None,
                server_sessions: Vec::new(),
                config_options: std::collections::HashMap::new(),
                projects: Vec::new(),
                recent_projects: Vec::new(),
                project_sequence: None,
                current_project: None,
                agents: Vec::new(),
                selected_agent: None,
                catalog,
                settings_pending_drag: false,
                settings_cursor: None,
                toast: None,
                toast_epoch: 0,
                toast_hovered: false,
                button_layout,
            },
            iced::Task::batch([
                iced::system::theme().map(Message::SystemThemeChanged),
                iced::Task::perform(local_server::ensure_local_server(), Message::LocalServerStarted),
            ])
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::AgentPanel(message) => match message {
                acp_ui::Message::PromptEdit(action) => self.update(Message::PromptEdit(action)),
                // Enter 由全局键盘事件处理，这里不会收到。
                acp_ui::Message::PromptEnter(_) => Task::none(),
                acp_ui::Message::SendPrompt => self.update(Message::SendPrompt),
                acp_ui::Message::ClearProjectContext => self.update(Message::ClearProjectContext),
                acp_ui::Message::OpenFileMention => self.update(Message::OpenFileMention),
                acp_ui::Message::InsertMention(text) => self.update(Message::InsertMention(text)),
                acp_ui::Message::DismissMention => self.update(Message::DismissMention),
                acp_ui::Message::ToggleExpand => {
                    self.active_panel_mut().update(acp_ui::Message::ToggleExpand);
                    Task::none()
                }
            },
            Message::ToggleSidebar(side) => {
                self.workspace.toggle(side);
                Task::none()
            }
            Message::SidebarMessage(window_id, side, sidebar_message) => {
                // 两侧的 Toggle / WindowControl 同款处理；其余只有左侧栏会发。
                match sidebar_message {
                    SidebarMessage::Toggle => {
                        return self.update(Message::ToggleSidebar(side));
                    }
                    SidebarMessage::WindowControl(control) => {
                        return self.update(Message::WindowControl(window_id, control));
                    }
                    SidebarMessage::DragWindow => {
                        return self.update(Message::DragWindow(window_id));
                    }
                    SidebarMessage::ProjectPanel => {
                        eprintln!("Project Panel: 尚未接入");
                    }
                    SidebarMessage::ChangesPanel => {
                        return self.update(Message::ShowToast(Box::new(Toast::new("Changes Panel: 尚未接入"))));
                    }
                    SidebarMessage::ProjectPanel => {
                        if let Some(right) = self.workspace.right_mut() {
                            right.show_project();
                        }
                    }
                    SidebarMessage::ToggleEntry(path) => {
                        if let Some(right) = self.workspace.right_mut() {
                            right.toggle_entry(&path);
                        }
                    }
                    SidebarMessage::Settings => {
                        return self.update(Message::SettingsMessage(SettingsMessage::Open));
                    }
                    SidebarMessage::Search if side == SidebarSide::Left => {
                        return self.update(Message::Search);
                    }
                    SidebarMessage::AddProject if side == SidebarSide::Left => {
                        return self.update(Message::OpenProjectMenu);
                    }
                    SidebarMessage::ActivateThread(id) if side == SidebarSide::Left => {
                        if let Some(left) = self.workspace.left_mut() {
                            left.activate(id);
                        }
                    }
                    SidebarMessage::NewThreadInProject(id) if side == SidebarSide::Left => {
                        // Zed：`+` 先弹 "New Thread In…"（单 workspace 也弹），
                        // 选中菜单里的 workspace 行才真正新建会话。
                        self.open_new_thread_menu(id);
                    }
                    SidebarMessage::ProjectHovered(id, entered) if side == SidebarSide::Left => {
                        if let Some(left) = self.workspace.left_mut() {
                            left.set_hovered_project(if entered { Some(id) } else { None });
                        }
                    }
                    SidebarMessage::ProjectMore(id) if side == SidebarSide::Left => {
                        self.server_status = format!("项目菜单尚未接入: {id}");
                    }
                    SidebarMessage::ActivateProject(id) if side == SidebarSide::Left => {
                        self.current_project = Some(id.clone());
                        if let Some(left) = self.workspace.left_mut() {
                            left.toggle_project(id);
                        }
                        self.server_status = format!(
                            "当前项目: {}",
                            self.projects.iter()
                                .find(|project| project.id == self.current_project.as_deref().unwrap_or_default())
                                .map(|project| project.title.as_str())
                                .unwrap_or("?")
                        );
                    }
                    _ => {}
                }
                Task::none()
            }
            Message::WindowControl(id, control) => match control {
                WindowControl::Minimize => window::minimize(id, true),
                WindowControl::Maximize => window::toggle_maximize(id),
                WindowControl::Close => window::close(id),
            },
            Message::Search => Task::none(),
            Message::OpenProjectMenu => {
                // Zed 把 popover 锚在触发按钮的右下角，不是光标左上角。
                // last_cursor 是点击 Add Project 时的指针（≈按钮中心）；
                // IconButton Small 盒 22×22（14px 图标 + 左右各 4px padding）。
                let center = self.last_cursor.unwrap_or(iced::Point::new(80.0, 40.0));
                let button_half = 11.0;
                self.project_menu = Some(iced::Point::new(
                    center.x + button_half,
                    center.y + button_half,
                ));
                Task::none()
            }
            Message::DismissProjectMenu => {
                self.project_menu = None;
                Task::none()
            }
            Message::NewThreadMenuCreate => match self.new_thread_menu.take() {
                Some(menu) => self.start_new_thread(menu.project_id),
                None => Task::none(),
            },
            Message::NewThreadMenuWorktreeHover => {
                self.show_new_thread_worktree_menu();
                Task::none()
            }
            Message::NewThreadMenuWorktree => {
                // 占位项：Zed 会在这里建 worktree；aacode 还没有仓库/worktree 模型。
                self.new_thread_menu = None;
                self.update(Message::ShowToast(Box::new(Toast::new(
                    "Create New Worktree: 尚未接入",
                ))))
            }
            Message::DismissNewThreadMenu => {
                self.new_thread_menu = None;
                Task::none()
            }
            Message::OpenLocalFolder => {
                self.project_menu = None;
                // Zed 点按钮只是弹系统目录框；真正写库要等项目加载成功后由
                // workspace 序列化触发（见 workspace.rs:1843 WorktreeAdded）。
                // 我们暂时只把选中的目录放进内存，不做持久化。
                Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .set_title("Open Folder")
                            .pick_folder()
                            .await
                            .map(|handle| handle.path().to_path_buf())
                    },
                    Message::FolderPicked,
                )
            }
            Message::FolderPicked(path) => {
                // 取消选择（None）保持当前项目不变，与 Zed 一致。
                let Some(path) = path else {
                    return Task::none();
                };
                self.project_path = Some(path.clone());
                // 本地目录也要登记到 server 的项目表，左栏才能按项目分组。
                if let Some(session) = &self.server {
                    let _ = session.outgoing.send(
                        aacode_protocol::ClientMessage::ProjectAdd {
                            path: path.to_string_lossy().into_owned(),
                            title: None,
                        },
                    );
                } else {
                    // 还没连 server：先在本地登记，左栏立刻有分组；连上后会被 server 项目覆盖。
                    let id = format!("local:{}", path.to_string_lossy());
                    let title = path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "project".into());
                    self.projects.push(aacode_protocol::Project {
                        id: id.clone(),
                        path: path.to_string_lossy().into_owned(),
                        title,
                        created_at: "0".into(),
                    });
                    self.current_project = Some(id);
                    self.rebuild_thread_groups();
                    self.server_status = "本地项目已登记；连接 server 后可新建会话".to_owned();
                }
                // Zed `starts_open()`：有 worktree 就自动展开项目面板。
                if !self.workspace.is_open(SidebarSide::Right) {
                    self.workspace.toggle(SidebarSide::Right);
                }
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || load_entries(&path))
                            .await
                            .unwrap_or_default()
                    },
                    Message::ProjectEntriesLoaded,
                )
            }
            Message::ProjectEntriesLoaded(entries) => {
                if let Some(right) = self.workspace.right_mut() {
                    right.set_project(self.project_path.as_deref().unwrap_or(Path::new("")), entries);
                }
                Task::none()
            }
            Message::SettingsMessage(message) => match message {
                SettingsMessage::Open => {
                    if let Some(id) = self.settings_window {
                        // Zed 这里会 `existing_window.update(... activate_window())`；
                        // iced 的等价物是本文件的 `activate_window`。
                        return activate_window(id);
                    }
                    let (id, task) = window::open(settings_window_settings());
                    self.settings_window = Some(id);
                    task.map(Message::SettingsWindowOpened)
                }
                SettingsMessage::Close => {
                    if let Some(id) = self.settings_window.take() {
                        window::close(id)
                    } else {
                        Task::none()
                    }
                }
                SettingsMessage::SelectCategory(category) => {
                    self.settings.select_root(category);
                    Task::none()
                }
                SettingsMessage::SelectSection(category) => {
                    self.settings.select_section(category);
                    Task::none()
                }
                SettingsMessage::ToggleCategory(category) => {
                    self.settings.toggle_expanded(category);
                    Task::none()
                }
                SettingsMessage::SearchInput(text) => {
                    self.settings.search = text;
                    Task::none()
                }
                SettingsMessage::WindowControl(control) => {
                    if let Some(id) = self.settings_window {
                        self.update(Message::WindowControl(id, control))
                    } else {
                        Task::none()
                    }
                }
                SettingsMessage::DragWindow => {
                    self.settings_pending_drag = true;
                    Task::none()
                }
                SettingsMessage::ToggleMaximize => {
                    if let Some(id) = self.settings_window {
                        window::toggle_maximize(id)
                    } else {
                        Task::none()
                    }
                }
                SettingsMessage::OpenThemeMenu => {
                    let position = self.settings_cursor.unwrap_or(iced::Point::new(300.0, 180.0));
                    self.settings.theme_menu = Some(
                        ContextMenu::new(position)
                            .entry(
                                ContextMenuEntry::new("Static")
                                    .selected(self.theme_selection == "static")
                                    .on_press(SettingsMessage::ThemeSelection("static".into())),
                            )
                            .entry(
                                ContextMenuEntry::new("Dynamic")
                                    .selected(self.theme_selection == "dynamic")
                                    .on_press(SettingsMessage::ThemeSelection("dynamic".into())),
                            ),
                    );
                    Task::none()
                }
                SettingsMessage::OpenAppearanceMenu => {
                    let position = self.settings_cursor.unwrap_or(iced::Point::new(300.0, 260.0));
                    self.settings.appearance_menu = Some(
                        ContextMenu::new(position)
                            .entry(
                                ContextMenuEntry::new("Light")
                                    .selected(self.theme_mode == "light")
                                    .on_press(SettingsMessage::ThemeMode("light".into())),
                            )
                            .entry(
                                ContextMenuEntry::new("Dark")
                                    .selected(self.theme_mode == "dark")
                                    .on_press(SettingsMessage::ThemeMode("dark".into())),
                            )
                            .entry(
                                ContextMenuEntry::new("System")
                                    .selected(self.theme_mode == "system")
                                    .on_press(SettingsMessage::ThemeMode("system".into())),
                            ),
                    );
                    Task::none()
                }
                SettingsMessage::CloseThemeMenu => {
                    self.settings.theme_menu = None;
                    self.settings.appearance_menu = None;
                    Task::none()
                }
                SettingsMessage::ThemeMode(value) => {
                    self.settings.theme_menu = None;
                    self.settings.theme_mode = value.clone();
                    self.theme_mode = value.clone();
                    self.theme = theme_from_settings(
                        &self.theme_selection,
                        &self.theme_name,
                        &self.theme_mode,
                        self.system_mode,
                    );
                    if let Err(error) =
                        aacode_settings::set_string(&settings_file_path(), "theme", "mode", &value)
                    {
                        eprintln!("写回主题设置失败：{error}");
                    }
                    Task::none()
                }
                SettingsMessage::ThemeSelection(value) => {
                    self.settings.theme_menu = None;
                    self.settings.theme_selection = value.clone();
                    self.theme_selection = value.clone();
                    self.theme = theme_from_settings(
                        &self.theme_selection,
                        &self.theme_name,
                        &self.theme_mode,
                        self.system_mode,
                    );
                    if let Err(error) = aacode_settings::set_string(
                        &settings_file_path(),
                        "theme",
                        "selection",
                        &value,
                    ) {
                        eprintln!("写回主题选择方式失败：{error}");
                    }
                    Task::none()
                }
                SettingsMessage::ThemeName(value) => {
                    self.settings.theme_name = value.clone();
                    self.theme_name = value.clone();
                    self.theme = theme_from_settings(
                        &self.theme_selection,
                        &self.theme_name,
                        &self.theme_mode,
                        self.system_mode,
                    );
                    let _ = aacode_settings::set_string(
                        &settings_file_path(),
                        "theme",
                        "name",
                        &value,
                    );
                    Task::none()
                }
                SettingsMessage::UsePreset(value) | SettingsMessage::ButtonLayoutInput(value) => {
                    self.settings.button_layout_value = value.clone();
                    // 无效值不应用、不写盘（明确拒绝，不静默降级）。
                    let valid = matches!(value.as_str(), "platform_default" | "standard")
                        || aa_ui_iced::WindowButtonLayout::parse(&value).is_ok();
                    if !valid {
                        return Task::none();
                    }
                    let layout = button_layout_from_setting(&value);
                    self.button_layout = layout;
                    if let Some(left) = self.workspace.left_mut() {
                        left.set_button_layout(layout);
                    }
                    if let Some(right) = self.workspace.right_mut() {
                        right.set_button_layout(layout);
                    }
                    if let Err(error) = aacode_settings::set_button_layout(&settings_file_path(), &value) {
                        eprintln!("写回设置失败：{error}");
                    }
                    Task::none()
                }
            },
            Message::OpenRemoteFolder => self.update(Message::OpenConnectMenu),
            Message::ProjectSearch(text) => {
                self.project_search = text;
                Task::none()
            }
            Message::DragWindow(id) => {
                // Zed：按下只标记，第一次移动才 start_window_move()。
                // 直接在这里 drag 会和双击 maximize 冲突（第二次按下先抢了 pointer grab）。
                self.pending_window_drag = Some(id);
                Task::none()
            }
            // 自绘边框的缩放热区：交给 winit 的 drag_resize_window
            //（Wayland 下走 xdg_toplevel.resize，X11/Windows 由 WM 处理）。
            Message::DragResize(id, direction) => window::drag_resize(id, direction),
            Message::SidebarResizeStart(side) => {
                self.resizing_sidebar = Some(side);
                Task::none()
            }
            Message::SidebarResetWidth(side) => {
                self.workspace.set_sidebar_width(side, None);
                self.resizing_sidebar = None;
                Task::none()
            }
            Message::CursorMoved(position, id) => {
                self.last_cursor = Some(position);
                if self.settings_window == Some(id) {
                    self.settings_cursor = Some(position);
                }
                if self.settings_window == Some(id) && self.settings_pending_drag {
                    self.settings_pending_drag = false;
                    return window::drag(id);
                }
                if let Some(drag_window) = self.pending_window_drag.take() {
                    return window::drag(drag_window);
                }
                if let Some(side) = self.resizing_sidebar {
                    let width = match side {
                        SidebarSide::Left => position.x,
                        SidebarSide::Right => self.viewport.width - position.x,
                    };
                    self.workspace.set_sidebar_width(side, Some(width));
                }
                Task::none()
            }
            Message::MouseUp => {
                self.resizing_sidebar = None;
                self.pending_window_drag = None;
                self.settings_pending_drag = false;
                Task::none()
            }
            Message::Resized(size) => {
                self.viewport = size;
                Task::none()
            }
            Message::FocusChanged(focused, id) => {
                // 多窗口要按 id 分别记录，否则设置窗口的焦点事件会改掉主窗口标题栏。
                if self.settings_window == Some(id) {
                    self.settings_focused = focused;
                } else {
                    self.main_focused = focused;
                }
                // 主窗口失焦时收掉浮层（和 aa-term 同款）。
                if !focused && self.settings_window != Some(id) {
                    self.project_menu = None;
                }
                Task::none()
            }
            Message::SettingsWindowOpened(id) => {
                self.settings_window = Some(id);
                // Zed 打开设置窗口时把焦点放进搜索框。
                iced::widget::operation::focus::<Message>(settings_ui::search_input_id())
            }
            Message::ShowToast(toast) => {
                self.toast_epoch = self.toast_epoch.wrapping_add(1);
                self.toast_hovered = false;
                self.toast = Some(*toast);
                let epoch = self.toast_epoch;
                Task::perform(
                    async move {
                        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    },
                    move |_| Message::DismissToast(epoch),
                )
            }
            Message::DismissToast(epoch) => {
                if epoch == self.toast_epoch && !self.toast_hovered {
                    self.toast = None;
                }
                Task::none()
            }
            Message::CopyText(text) => iced::clipboard::write(text),
            Message::ClearProjectContext => {
                self.project_path = None;
                Task::none()
            }
            Message::ToastHovered(hovered) => {
                self.toast_hovered = hovered;
                if !hovered && self.toast.is_some() {
                    let epoch = self.toast_epoch;
                    return Task::perform(
                        async move {
                            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        },
                        move |_| Message::DismissToast(epoch),
                    );
                }
                Task::none()
            }
            Message::SystemThemeChanged(mode) => {
                self.system_mode = mode;
                if self.theme_mode == "system" && self.theme_selection != "static" {
                    self.theme = theme_from_settings(
                        &self.theme_selection,
                        &self.theme_name,
                        &self.theme_mode,
                        mode,
                    );
                }
                Task::none()
            }
            Message::WindowClosed(id) => {
                if self.settings_window == Some(id) {
                    self.settings_window = None;
                }
                Task::none()
            }
            Message::OpenConnectMenu => {
                self.connect_menu = Some(
                    self.last_cursor.unwrap_or(iced::Point::new(80.0, 40.0)),
                );
                Task::none()
            }
            Message::DismissConnectMenu => {
                self.connect_menu = None;
                Task::none()
            }
            Message::RemoteHostChanged(value) => {
                self.remote_host = value;
                Task::none()
            }
            Message::RemoteCodeChanged(value) => {
                self.remote_code = value;
                Task::none()
            }
            Message::LocalServerStarted(result) => match result {
                Ok(bootstrap) => {
                    self.expected_server_id = Some(bootstrap.server_id);
                    self.connected_host = bootstrap.host.clone();
                    eprintln!("[desktop] 本机 server 已启动: {}", bootstrap.host);
                    self.active_connection = Some((bootstrap.host, bootstrap.token));
                    self.server_status = "本机 server 已启动，正在连接…".to_owned();
                    Task::none()
                }
                Err(error) => {
                    eprintln!("[desktop] 本机 server 启动失败: {error}");
                    self.server_status = format!("本机 server 未启动: {error}");
                    self.update(Message::ShowToast(Box::new(
                        aa_ui_iced::Toast::error(format!("本机 server 未启动: {error}")),
                    )))
                }
            },
            Message::ServerConnect { host, code } => {
                self.connect_menu = None;
                self.active_connection = Some((host.clone(), code.clone()));
                self.connected_host = host.clone();
                // 手动连接走配对码/目录令牌，不能再拿同机引导的 server_id 校验远端。
                self.expected_server_id = None;
                self.server_status = format!("连接 {host}…");
                self.active_panel_mut().clear_chat();
                Task::none()
            }
            Message::ServerEvent(event) => match event {
                server_client::Event::Connected { descriptor, client_id, access_token, outgoing } => {
                    self.my_client_id = Some(client_id);
                    self.server_status = format!("已连接 {} ({})", descriptor.label, descriptor.server_id);
                    eprintln!("[desktop] 已连接 server {} ({})", descriptor.label, descriptor.server_id);
                    if let Err(error) = self.catalog.remember(
                        &descriptor, &self.connected_host, Some(access_token),
                    ) {
                        eprintln!("记录连接失败: {error}");
                    }
                    let session = ServerSession { descriptor, outgoing };
                    // 连接前登记在本地的项目补报到 server，避免被 Projects 快照覆盖掉。
                    for project in self.projects.iter().filter(|item| item.id.starts_with("local:")) {
                        let _ = session.outgoing.send(
                            aacode_protocol::ClientMessage::ProjectAdd {
                                path: project.path.clone(),
                                title: Some(project.title.clone()),
                            },
                        );
                    }
                    for message in [
                        aacode_protocol::ClientMessage::AgentList,
                        aacode_protocol::ClientMessage::ProjectList {
                            after_sequence: self.project_sequence,
                        },
                        aacode_protocol::ClientMessage::SessionList,
                    ] {
                        let _ = session.outgoing.send(message);
                    }
                    self.server = Some(session);
                    Task::none()
                }
                server_client::Event::Host(message) => self.handle_host_message(message),
                server_client::Event::Disconnected { message, retryable } => {
                    self.server = None;
                    // 可重试时保留 subscription，退避循环还在跑；致命错误才停掉。
                    if !retryable {
                        self.active_connection = None;
                        self.expected_server_id = None;
                    }
                    let status = if retryable {
                        format!("{message} 后台重试中…")
                    } else {
                        format!("连接失败: {message}")
                    };
                    self.server_status = status.clone();
                    if retryable {
                        Task::none() // 重试中不弹 toast，避免刷屏
                    } else {
                        self.update(Message::ShowToast(Box::new(aa_ui_iced::Toast::error(status))))
                    }
                }
            },
            Message::PromptChanged(value) => {
                self.prompt_text = value;
                Task::none()
            }
            Message::PromptEdit(action) => {
                self.active_panel_mut()
                    .update(acp_ui::Message::PromptEdit(action));
                Task::none()
            }
            Message::OpenFileMention => {
                let root = self.project_path.clone();
                return Task::perform(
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
                    Message::MentionOptions,
                );
            }
            Message::MentionOptions(options) => {
                let position = self.last_cursor.unwrap_or(iced::Point::new(400.0, 600.0));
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
                self.active_panel_mut().update(acp_ui::Message::DismissMention);
                Task::none()
            }
            Message::PromptEnter(newline, window_id) => {
                if self.settings_window == Some(window_id) {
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
        }
    }

    /// 追加/更新项目：同 id 或同路径的 local 占位被 server 项目替换。
    fn upsert_project(&mut self, project: aacode_protocol::Project) {
        self.projects.retain(|item| {
            item.id != project.id && !(item.id.starts_with("local:") && item.path == project.path)
        });
        self.projects.push(project);
    }

    /// 按项目 server 元数据把会话分进对应项目，交给左栏渲染。
    fn rebuild_thread_groups(&mut self) {
        let groups: Vec<ProjectGroupInfo> = self.projects.iter().map(|project| {
            let threads = self.server_sessions.iter()
                .filter(|session| session.project_id.as_deref() == Some(project.id.as_str()))
                .map(|session| {
                    let mut info = ThreadInfo::new(
                        session.session_id.clone(),
                        session.title.clone().unwrap_or_else(|| session.session_id.clone()),
                    );
                    info.timestamp = session.updated_at.as_deref().and_then(format_relative_time);
                    info
                })
                .collect();
            ProjectGroupInfo {
                id: project.id.clone(),
                title: project.title.clone(),
                threads,
                active: self.current_project.as_deref() == Some(project.id.as_str()),
            }
        })
        .collect(); // 空项目也要显示（Zed 的 "No threads yet"），不能只留当前项目
        if let Some(left) = self.workspace.left_mut() {
            left.set_groups(groups);
        }
    }

    /// 打开项目头 `+` 的 "New Thread In…" 菜单（Zed `project-header-new-thread`）。
    fn open_new_thread_menu(&mut self, project_id: String) {
        // 与 Add Project 同款：last_cursor ≈ 按钮中心，IconButton Small 是 22×22，
        // +11 得到按钮右下角；菜单用 TopRight 贴在按钮右下 + 1px（Zed offset(0,1)）。
        let center = self.last_cursor.unwrap_or(iced::Point::new(80.0, 40.0));
        self.new_thread_menu = Some(NewThreadMenu {
            anchor: iced::Point::new(center.x + 11.0, center.y + 11.0),
            project_id,
            worktree_menu: None,
        });
    }

    /// 展开 `Create New Worktree…` 子菜单：贴主菜单右侧、与悬停行顶部对齐。
    fn show_new_thread_worktree_menu(&mut self) {
        let Some(menu) = self.new_thread_menu.as_mut() else {
            return;
        };
        if menu.worktree_menu.is_some() {
            return;
        }
        let cursor = self.last_cursor.unwrap_or(menu.anchor);
        let top = (cursor.y - NEW_THREAD_MENU_ITEM_HEIGHT / 2.0).max(NEW_THREAD_MENU_MARGIN);
        // 右侧放不下时翻到主菜单左边（Zed 子菜单同样会翻转）。
        let x = if menu.anchor.x + 1.0 + NEW_THREAD_MENU_WIDTH
            > self.viewport.width - NEW_THREAD_MENU_MARGIN
        {
            (menu.anchor.x - NEW_THREAD_MENU_WIDTH - 1.0).max(NEW_THREAD_MENU_MARGIN)
        } else {
            menu.anchor.x + 1.0
        };
        menu.worktree_menu = Some(iced::Point::new(x, top));
    }

    /// 用当前 agent 在指定项目下新建会话（原 `+` 的直接行为，现在由菜单行触发）。
    fn start_new_thread(&mut self, project_id: String) -> Task<Message> {
        self.current_project = Some(project_id.clone());
        match (self.selected_agent.clone(), &self.server) {
            (Some(agent), Some(session)) => {
                let _ = session
                    .outgoing
                    .send(aacode_protocol::ClientMessage::SessionNew { agent, project_id });
            }
            _ => {
                self.server_status = "需要先连接 server 才能新建会话".to_owned();
            }
        }
        Task::none()
    }

    /// 把 server 推送翻译成 GUI 状态与侧边栏内容。
    fn handle_host_message(&mut self, message: aacode_protocol::HostMessage) -> Task<Message> {
        use aacode_protocol::HostMessage;
        match message {
            HostMessage::SessionListed { sessions } => {
                self.server_sessions = sessions;
                self.rebuild_thread_groups();
                if self.current_session.is_none() {
                    self.current_session = self.server_sessions.iter()
                        .find(|session| !session.archived)
                        .map(|session| session.session_id.clone());
                }
                self.server_status = format!("会话 {} 个", self.server_sessions.len());
            }
            HostMessage::Agents { agents } => {
                self.agents = agents;
                self.selected_agent = self.agents.first().map(|agent| agent.name.clone());
                self.server_status = if self.agents.is_empty() {
                    "server 已连接，但没有 ACP agent：请添加或用 agents.json 配置".to_owned()
                } else {
                    format!("当前 agent: {}", self.selected_agent.as_deref().unwrap_or("无"))
                };
            }
            HostMessage::AgentAdded { agent } => {
                if !self.agents.iter().any(|item| item.name == agent.name) {
                    self.agents.push(agent.clone());
                }
                if self.selected_agent.is_none() {
                    self.selected_agent = Some(agent.name.clone());
                }
                self.server_status = format!("已添加 agent: {}", agent.name);
            }
            HostMessage::SessionConfigOptions { session_id, options } => {
                self.config_options.insert(session_id, options);
            }
            HostMessage::ProjectAdded { project, origin, sequence } => {
                if self.project_sequence.is_some_and(|known| known >= sequence) {
                    return Task::none();
                }
                self.project_sequence = Some(sequence);
                if origin.is_some() && origin == self.my_client_id {
                    self.current_project = Some(project.id.clone());
                }
                self.upsert_project(project);
                self.rebuild_thread_groups();
            }
            HostMessage::Entry { entry, .. } => {
                self.active_panel_mut().push_line(render_entry(&entry));
            }
            HostMessage::Projects { projects, recent, sequence } => {
                if self.project_sequence.is_some_and(|known| known >= sequence) {
                    return Task::none(); // 已有更新的状态，忽略旧快照
                }
                self.project_sequence = Some(sequence);
                // 快照要合并，不能直接替换：ProjectAdded 可能先于/晚于快照到达，
                // 直接替换会把刚追加的项目覆盖掉（Zed 的 Add Project 是追加语义）。
                for project in projects {
                    self.upsert_project(project);
                }
                self.recent_projects = recent;
                self.rebuild_thread_groups();
                self.server_status = format!(
                    "项目 {} 个（最近 {}）", self.projects.len(), self.recent_projects.len()
                );
            }
            HostMessage::ProjectRemoved { project_id, origin: _, sequence } => {
                if self.project_sequence.is_some_and(|known| known >= sequence) {
                    return Task::none();
                }
                self.project_sequence = Some(sequence);
                self.projects.retain(|project| project.id != project_id);
                if self.current_project.as_deref() == Some(project_id.as_str()) {
                    self.current_project = None;
                }
                self.rebuild_thread_groups();
            }
            HostMessage::AgentSessions { sessions } => {
                self.server_status = format!("agent 会话 {} 个", sessions.len());
            }
            HostMessage::SessionCreated { session_id, .. } => {
                self.server_status = format!("已创建会话 {session_id}");
            }
            HostMessage::SessionEnded { session_id, .. } => {
                self.server_status = format!("会话 {session_id} 已结束");
            }
            HostMessage::Error { message } => {
                let text = format!("错误: {message}");
                self.server_status = text.clone();
                return self.update(Message::ShowToast(Box::new(aa_ui_iced::Toast::error(text))));
            }
            HostMessage::PermissionRequest { session_id, prompt } => {
                let option_id = prompt.options.iter()
                    .find(|option| option.kind.starts_with("Allow"))
                    .map(|option| option.id.clone());
                if let Some(session) = &self.server {
                    let _ = session.outgoing.send(
                        aacode_protocol::ClientMessage::PermissionDecision {
                            session_id,
                            decision: aacode_client_decision(option_id),
                        },
                    );
                }
            }
            HostMessage::ElicitationRequest { session_id, .. } => {
                if let Some(session) = &self.server {
                    let _ = session.outgoing.send(
                        aacode_protocol::ClientMessage::ElicitationDecision {
                            session_id,
                            decision: acp_client::ElicitationDecision::Decline,
                        },
                    );
                }
            }
            HostMessage::SubagentUpdate { child_session_id, title, .. } => {
                self.active_panel_mut().push_line(format!(
                    "[subagent {child_session_id}] {}",
                    title.unwrap_or_default()
                ));
            }
            _ => {}
        }
        Task::none()
    }

    fn subscription(&self) -> iced::Subscription<Message> {
        let mut subs = vec![
            iced::event::listen_with(on_event),
            iced::system::theme_changes().map(Message::SystemThemeChanged),
        ];
        if let Some((host, code)) = &self.active_connection {
            subs.push(
                server_client::subscription(
                    host.clone(), code.clone(), self.expected_server_id.clone(),
                ).map(Message::ServerEvent),
            );
        }
        iced::Subscription::batch(subs)
    }

    fn view(&self, window_id: window::Id) -> Element<'_, Message> {
        let colors = self.theme.colors();

        // Zed 的真实结构：MultiWorkspace 的 h_flex() = [sidebar(全高), workspace 列]。
        // 标题栏是 workspace 列的第一个 child，不横跨全宽。
        // 最顶部左侧那一段是 sidebar 自己的 header（等高、sidebar 背景），
        // sidebar 的 1px 竖线从 top(0) 开始 → 越过最顶部。
        // Zed agent 面板根背景和侧边栏同色（surface/panel background）；
        // 只有输入框、编辑器、终端才是 editor_background。
        // agent 面板 UI 在 acp_ui crate；这里只传会话标签和转发消息。
        let session_label = self.current_session.as_deref().unwrap_or("未选择会话");
        let main_content = self.active_panel().view(
            &self.theme,
            &self.server_status,
            session_label,
            self.project_path.as_deref(),
            self.message_editor_min_lines,
            self.max_content_width,
            self.viewport.width,
        ).map(Message::AgentPanel);

        // 标题栏隐藏 sidebar 所在那一侧的按钮（由 sidebar header 画同组，像素不变）。
        // 切换按钮在标题栏两端：位置天然固定（标题栏的宽度变化是主区那一列的事，
        // 但按钮贴在窗口两端，x 不变），点击发 ToggleSidebar。
        // 侧边栏关闭时按钮在标题栏；打开时按钮移到 sidebar header（见 sidebar.rs）。
        let left_toggle = (!self.workspace.is_open(SidebarSide::Left)).then(|| {
            aa_ui_iced::IconButton::new(
                aa_icons::IconName::ThreadsSidebarLeftClosed,
                Some(Message::ToggleSidebar(SidebarSide::Left)),
            )
            .icon_size(aa_ui_iced::IconSize::Small)
            .into_element(&self.theme)
        });
        // Settings 在右侧切换按钮的右边，必须和切换按钮作为一个整体：
        // 侧边栏关闭时也要在标题栏画出来，否则开关侧边栏时切换按钮会跳一个图标宽度。
        // Changes / Project 在切换按钮左边、由 Fill 推着，不影响切换按钮位置，
        // 所以只留在 sidebar header。
        let mut right_slot: Vec<Element<'_, Message>> = Vec::new();
        if !self.workspace.is_open(SidebarSide::Right) {
            right_slot.push(
                aa_ui_iced::IconButton::new(
                    aa_icons::IconName::ThreadsSidebarRightClosed,
                    Some(Message::ToggleSidebar(SidebarSide::Right)),
                )
                .icon_size(aa_ui_iced::IconSize::Small)
                .into_element(&self.theme),
            );
            right_slot.push(
                aa_ui_iced::IconButton::new(
                    aa_icons::IconName::Settings,
                    Some(Message::SidebarMessage(
                        window_id,
                        SidebarSide::Right,
                        SidebarMessage::Settings,
                    )),
                )
                .icon_size(aa_ui_iced::IconSize::Small)
                .into_element(&self.theme),
            );
        }

        let mut title_bar = aa_ui_iced::TitleBar::new(&self.theme)
            .focused(self.main_focused)
            .left(maybe_element(left_toggle))
            .window_controls(true)
            .hide_left_controls(self.workspace.is_open(SidebarSide::Left))
            .hide_right_controls(self.workspace.is_open(SidebarSide::Right))
            .button_layout(self.button_layout)
            .on_drag(Message::DragWindow(window_id))
            .on_double_click(Message::WindowControl(window_id, WindowControl::Maximize))
            .on_window_control(move |control| Message::WindowControl(window_id, control));
        for element in right_slot {
            title_bar = title_bar.right(element);
        }
        let title_bar = title_bar.into_element();

        let main = iced::widget::column![title_bar, main_content]
            .width(Length::Fill)
            .height(Length::Fill);

        // 侧边栏全高；当窗口按钮布局把它放在 sidebar 侧时，sidebar header 画同组按钮，
        // 标题栏隐藏那一侧 —— 两边同款同 padding，像素位置不变。
        let sidebars = self.workspace.sidebar_views(
            &self.theme,
            move |message| Message::SidebarMessage(window_id, SidebarSide::Left, message),
            move |message| Message::SidebarMessage(window_id, SidebarSide::Right, message),
            self.workspace.sidebar_width(SidebarSide::Left),
            self.workspace.sidebar_width(SidebarSide::Right),
            {
                let map: &dyn Fn(aa_ui_iced::WindowControl) -> SidebarMessage =
                    &|control| SidebarMessage::WindowControl(control);
                Some(map)
            },
            {
                let map: &dyn Fn(aa_ui_iced::WindowControl) -> SidebarMessage =
                    &|control| SidebarMessage::WindowControl(control);
                Some(map)
            },
        );

        // gpui 的 resize handle 是 sidebar 的 absolute child（不占布局空间）。
        // iced 没有 absolute，用 Stack：底层 [sidebar, main, right]，上层叠透明手柄
        // —— 手柄完全不画背景，只捕获鼠标，露出下面 sidebar 的 1px 竖线。
        let left_width = self.workspace.sidebar_width(SidebarSide::Left);
        let right_width = self.workspace.sidebar_width(SidebarSide::Right);

        // 透明手柄：只提供命中区 + resize 光标，叠在 sidebar 右边缘 / 左边缘。
        let handle = |which: SidebarSide| {
            iced::widget::mouse_area(
                iced::widget::container(iced::widget::Space::new())
                    .width(workspace::SIDEBAR_RESIZE_HANDLE_SIZE)
                    .height(Length::Fill),
            )
            .interaction(iced::mouse::Interaction::ResizingHorizontally)
            .on_press(Message::SidebarResizeStart(which))
            .on_double_click(Message::SidebarResetWidth(which))
        };

        let mut base = iced::widget::row![].height(Length::Fill);
        let mut stack = iced::widget::Stack::new().width(Length::Fill).height(Length::Fill);

        // 底层：sidebar(left) + main + sidebar(right)
        if let Some(left) = sidebars.left {
            base = base.push(left);
        }
        base = base.push(main);
        if let Some(right) = sidebars.right {
            base = base.push(right);
        }
        stack = stack.push(base);

        // 上层：透明手柄，定位在 sidebar 内侧边缘（不占布局空间）。
        if self.workspace.is_open(SidebarSide::Left) {
            stack = stack.push(
                iced::widget::container(
                    iced::widget::row![
                        iced::widget::Space::new().width(left_width - workspace::SIDEBAR_RESIZE_HANDLE_SIZE),
                        handle(SidebarSide::Left),
                    ],
                )
                .width(Length::Fill)
                .height(Length::Fill),
            );
        }
        if self.workspace.is_open(SidebarSide::Right) {
            // 右侧栏的竖线在它的左边缘（viewport.width - right_width）。
            let separator_x = (self.viewport.width - right_width).max(0.0);
            let handle_x = (separator_x - workspace::SIDEBAR_RESIZE_HANDLE_SIZE + 1.0).max(0.0);
            stack = stack.push(
                iced::widget::container(
                    iced::widget::row![
                        iced::widget::Space::new().width(handle_x),
                        handle(SidebarSide::Right),
                    ],
                )
                .width(Length::Fill)
                .height(Length::Fill),
            );
        }
        if let Some(position) = self.connect_menu {
            let popover = PopoverMenu::new(position)
                .anchor(PopoverAnchor::TopRight)
                .offset(iced::Vector::new(-4.0, 4.0))
                .content(connect_popover_content(&self.remote_host, &self.remote_code))
                .min_width(300.0);
            stack = stack.push(popover.overlay(
                &self.theme,
                self.viewport,
                Message::DismissConnectMenu,
            ));
        }
        if let Some(position) = self.project_menu {
            let content = project_popover_content(&self.theme, &self.project_search);
            // Zed Add Project：浮层 TopRight 贴在按钮 BottomRight 的 (-4,+4) 处
            // （.anchor(BottomRight) + 顶部溢出翻转，offset(-2,-2) 翻倍）。
            let popover = PopoverMenu::new(position)
                .anchor(PopoverAnchor::TopRight)
                .offset(iced::Vector::new(-4.0, 4.0))
                .content(content)
                .min_width(288.0);
            stack = stack.push(popover.overlay(
                &self.theme,
                self.viewport,
                Message::DismissProjectMenu,
            ));
        }
        if let Some(menu) = &self.new_thread_menu {
            let project_title = self
                .projects
                .iter()
                .find(|project| project.id == menu.project_id)
                .map(|project| project.title.as_str())
                .unwrap_or_default();
            let is_active = self.current_project.as_deref() == Some(menu.project_id.as_str());
            stack = stack.push(new_thread_menu_overlay(
                &self.theme,
                self.viewport,
                menu,
                project_title,
                is_active,
            ));
        }
        stack = stack.push(toast_overlay(
            &self.theme,
            self.toast.as_ref(),
            Message::DismissToast(self.toast_epoch),
            Message::ToastHovered,
            Message::CopyText,
        ));
        // 最上层：自绘窗口的边/角缩放热区，保证任何浮层都不会挡住边框。
        stack = stack.push(resize_handles(window_id));
        stack.into()
    }
}

/// Add Project popover 的三段内容：搜索框 / Recent Projects / 两个按钮。
/// 对应 Zed `SidebarRecentProjects::render`（`sidebar_recent_projects.rs:106`）。
/// 对应 Zed `SidebarRecentProjects::popover`：每次点击按钮才构造并异步查询
/// `recent_project_workspaces`（`sidebar_recent_projects.rs:72`），不是启动时缓存。
/// 我们暂时没有项目存储，所以内容是空列表占位；接了存储后在这里发异步查询。
fn project_popover_content<'a>(
    theme: &'a aa_theme_iced::Theme,
    search: &'a str,
) -> iced::Element<'a, Message> {
    use iced::widget::button;

    let colors = theme.colors();

    // 1. 搜索框：Zed picker 的 editor 无边框、14px UI 字号、h_9(36px) px_2p5(10px)。
    //    placeholder 用 text_placeholder（不是 text_muted，暗色主题下两者不同色）。
    let search_box = iced::widget::text_input("Search projects…", search)
        .on_input(Message::ProjectSearch)
        .size(14.0)
        .padding(iced::Padding { top: 8.0, right: 10.0, bottom: 8.0, left: 10.0 })
        .style(move |_theme, _status| iced::widget::text_input::Style {
            background: iced::Background::Color(iced::Color::TRANSPARENT),
            border: iced::Border {
                width: 0.0,
                ..Default::default()
            },
            icon: colors.icon_muted,
            placeholder: colors.text_placeholder,
            value: colors.text,
            selection: colors.text,
        });
    let search_box = container(search_box)
        .height(36.0)
        .align_y(Alignment::Center);

    // Zed `render_editor`（picker/render.rs:96）：editor 在 Start 位置时，
    // 后面接一条 `Divider::horizontal()`，默认色 BorderVariant。
    let divider = iced::widget::rule::horizontal(1.0).style(move |_| iced::widget::rule::Style {
        color: colors.border_variant,
        radius: 0.0.into(),
        fill_mode: iced::widget::rule::FillMode::Full,
        snap: true,
    });

    // 2. Recent Projects：空列表文案用 text_muted，撑满宽度。
    let recent = iced::widget::container(
        iced::widget::text("Recently opened projects will show up here").color(colors.text_muted),
    )
    .padding(iced::Padding {
        top: 16.0,
        right: 12.0,
        bottom: 20.0,
        left: 12.0,
    })
    .width(iced::Length::Fill);

    // 3. 底部分隔线 + 两个按钮（Zed `sidebar_recent_projects.rs:393`）：
    //    border_t_1 / border_variant；按钮是 ButtonLike 默认样式——透明底、
    //    文字左对齐、宽度撑满、悬停才显 ghost_element_hover。
    let rule = iced::widget::rule::horizontal(1.0).style(move |_| iced::widget::rule::Style {
        color: colors.border_variant,
        radius: 0.0.into(),
        fill_mode: iced::widget::rule::FillMode::Full,
        snap: true,
    });
    let footer_button = |label: &'static str, message: Message| {
        button(
            iced::widget::container(iced::widget::text(label).size(13.))
                .width(iced::Length::Fill)
                .align_x(iced::alignment::Horizontal::Left),
        )
        .on_press(message)
        .width(iced::Length::Fill)
        .padding([5, 8])
        .style(move |_theme, status| button::Style {
            background: match status {
                button::Status::Hovered | button::Status::Pressed => {
                    Some(iced::Background::Color(colors.ghost_element_hover))
                }
                _ => None,
            },
            text_color: colors.text,
            border: iced::Border::default(),
            shadow: iced::Shadow::default(),
            snap: false,
        })
    };
    let buttons = iced::widget::column![
        footer_button("Open Local Folders", Message::OpenLocalFolder),
        footer_button("Open Remote Folder", Message::OpenRemoteFolder),
    ]
    .spacing(2);

    iced::widget::column![search_box, divider, recent, rule, buttons]
        .spacing(0)
        .into()
}

/// "New Thread In…" 菜单的覆盖层：主菜单 +（展开时）worktree 子菜单。
///
/// 和 [`PopoverMenu`] 一样，底下垫一层整屏「点空白关闭」。区别是主菜单与子菜单
/// 共用这一层：子菜单若自己再盖一层，点主菜单条目会被那层吞掉。
fn new_thread_menu_overlay<'a>(
    theme: &'a AppTheme,
    viewport: iced::Size,
    menu: &'a NewThreadMenu,
    project_title: &'a str,
    is_active: bool,
) -> Element<'a, Message> {
    let margin = NEW_THREAD_MENU_MARGIN;
    let x = menu
        .anchor
        .x
        .clamp(margin, (viewport.width - margin).max(margin));
    let y = (menu.anchor.y + 1.0).clamp(margin, (viewport.height - margin).max(margin));

    // 主菜单：TopRight 贴按钮右下角 + 1px（Zed `anchor(TopRight).offset(0,1)`）。
    let main = positioned_new_thread_menu(
        new_thread_menu_surface(theme, new_thread_menu_content(theme, project_title, is_active)),
        Alignment::End,
        iced::Padding {
            top: y,
            right: viewport.width - x,
            left: margin,
            bottom: margin,
        },
    );

    let mut stack = iced::widget::stack![
        iced::widget::container(iced::widget::Space::new())
            .width(Length::Fill)
            .height(Length::Fill),
        iced::widget::mouse_area(
            iced::widget::container(iced::widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::DismissNewThreadMenu),
        main,
    ];

    if let Some(point) = menu.worktree_menu {
        let sx = point.x.clamp(margin, (viewport.width - margin).max(margin));
        let sy = point.y.clamp(margin, (viewport.height - margin).max(margin));
        stack = stack.push(positioned_new_thread_menu(
            new_thread_menu_surface(theme, new_thread_worktree_content(theme)),
            Alignment::Start,
            iced::Padding {
                top: sy,
                left: sx,
                right: margin,
                bottom: margin,
            },
        ));
    }

    stack.into()
}

/// 菜单主体 —— Zed `sidebar.rs:2825` 的 `ContextMenu::build`：
/// `header("New Thread In…")` + workspace 行（带 Check）+ 分隔线 + worktree 子菜单触发器。
fn new_thread_menu_content<'a>(
    theme: &'a AppTheme,
    project_title: &'a str,
    is_active: bool,
) -> Element<'a, Message> {
    let colors = theme.colors();

    // header：Zed `ListSubHeader`（Small=12px、text_muted、h_5=20px、pb_1=4px）。
    let header = iced::widget::container(
        iced::widget::text("New Thread In…")
            .size(12.0)
            .color(colors.text_muted),
    )
    .width(Length::Fill)
    .padding(iced::Padding {
        top: 2.0,
        right: 6.0,
        bottom: 4.0,
        left: 6.0,
    });

    // workspace 行：Zed 用 Check 标出当前激活的 workspace；普通项目（非 worktree）
    // 没有 worktree 图标，和 `workspace_menu_worktree_labels` 一致。
    // iced 侧只内嵌了窗口控制那几枚 SVG（见 `aa_icons::IconName::svg_bytes`），
    // 所以勾选态和 `aa_ui_iced::ContextMenu` 一样用文本 ✓。
    let check: Option<Element<'_, Message>> = is_active.then(|| {
        iced::widget::text("✓")
            .size(13.0)
            .color(colors.text_accent)
            .into()
    });
    let workspace = new_thread_menu_entry(theme, project_title, check, Message::NewThreadMenuCreate);

    // 分隔线：Zed `ListSeparator`（border_variant、上下各 6px）。
    let separator = iced::widget::container(
        iced::widget::rule::horizontal(1.0).style(move |_| iced::widget::rule::Style {
            color: colors.border_variant,
            radius: 0.0.into(),
            fill_mode: iced::widget::rule::FillMode::Full,
            snap: true,
        }),
    )
    .width(Length::Fill)
    .padding(iced::Padding {
        top: 6.0,
        bottom: 6.0,
        ..iced::Padding::ZERO
    });

    // 子菜单触发器：Zed `menu.submenu(...)` —— 左侧文字、右侧 chevron，悬停即展开。
    let chevron: Element<'_, Message> = iced::widget::text("›")
        .size(14.0)
        .color(colors.text_muted)
        .into();
    let worktree = new_thread_menu_entry(
        theme,
        "Create New Worktree…",
        Some(chevron),
        Message::NewThreadMenuWorktreeHover,
    );
    let worktree: Element<'_, Message> = iced::widget::mouse_area(worktree)
        .on_enter(Message::NewThreadMenuWorktreeHover)
        .into();

    iced::widget::column![header, workspace, separator, worktree]
        .spacing(0)
        .into()
}

/// `Create New Worktree…` 的占位子菜单。Zed 按 `worktree_create_targets` 列
/// `Based on {branch}`；aacode 还没有仓库快照，先用默认分支名占位。
fn new_thread_worktree_content<'a>(theme: &'a AppTheme) -> Element<'a, Message> {
    new_thread_menu_entry(theme, "Based on main", None, Message::NewThreadMenuWorktree)
}

/// 菜单条目 —— Zed `ContextMenu` 的 `ListItem`（14px 字、行高 23px、圆角 4px、
/// 悬停 `ghost_element_hover`、左右 6px；加上菜单本体 4px 内边距后文字距边缘 10px）。
fn new_thread_menu_entry<'a>(
    theme: &'a AppTheme,
    label: &str,
    end: Option<Element<'a, Message>>,
    on_press: Message,
) -> Element<'a, Message> {
    let colors = theme.colors();
    let mut content = iced::widget::row![
        iced::widget::text(label.to_owned())
            .size(14.0)
            .color(colors.text),
        iced::widget::Space::new().width(Length::Fill),
    ]
    .align_y(Alignment::Center);
    if let Some(end) = end {
        content = content.push(end);
    }

    button(
        iced::widget::container(content)
            .clip(true)
            .padding([0.0, 6.0])
            .height(NEW_THREAD_MENU_ITEM_HEIGHT)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .width(Length::Fill)
    .style(move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: hovered.then(|| iced::Background::Color(colors.ghost_element_hover)),
            text_color: colors.text,
            border: iced::Border {
                radius: 4.0.into(),
                ..iced::Border::default()
            },
            shadow: iced::Shadow::default(),
            snap: false,
        }
    })
    .on_press(on_press)
    .into()
}

/// 菜单浮层本体：Zed `elevation_2`（elevated 底色 + border_variant 1px + 圆角 + 阴影）
/// 加 4px 内边距，和 [`PopoverMenu`] 的浮层一致。
fn new_thread_menu_surface<'a>(
    theme: &'a AppTheme,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    let colors = theme.colors();
    iced::widget::container(content)
        .padding(4.0)
        .width(Length::Fixed(NEW_THREAD_MENU_WIDTH))
        .style(move |_| iced::widget::container::Style {
            background: Some(iced::Background::Color(colors.elevated_surface_background)),
            border: iced::Border {
                color: colors.border_variant,
                width: 1.0,
                radius: 6.0.into(),
            },
            shadow: iced::Shadow {
                offset: iced::Vector::new(0.0, 4.0),
                blur_radius: 16.0,
                color: iced::Color::from_rgba(0.0, 0.0, 0.0, 0.35),
            },
            ..iced::widget::container::Style::default()
        })
        .into()
}

/// 把菜单推到 (x, y)：外层 Fill + 对齐 + 单侧 padding（iced 没有绝对定位）。
/// 只有菜单本体包 `mouse_area`（占住命中区），其余空白让底层关闭层接收点击。
fn positioned_new_thread_menu<'a>(
    body: Element<'a, Message>,
    align_x: Alignment,
    padding: iced::Padding,
) -> Element<'a, Message> {
    iced::widget::container(
        iced::widget::mouse_area(body).interaction(iced::mouse::Interaction::Idle),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(align_x)
    .align_y(Alignment::Start)
    .padding(padding)
    .into()
}

/// 缩放热区 id（测试用来确认四边/四角都在）。
fn resize_handle_id(direction: window::Direction) -> iced::widget::Id {
    iced::widget::Id::from(match direction {
        window::Direction::North => "window-resize-north",
        window::Direction::South => "window-resize-south",
        window::Direction::East => "window-resize-east",
        window::Direction::West => "window-resize-west",
        window::Direction::NorthEast => "window-resize-north-east",
        window::Direction::NorthWest => "window-resize-north-west",
        window::Direction::SouthEast => "window-resize-south-east",
        window::Direction::SouthWest => "window-resize-south-west",
    })
}

/// 自绘窗口（decorations = false）没有系统边框，四边/四角拖动缩放要自己画
/// 透明热区，按下时交给 winit 的 `drag_resize_window`。
fn resize_handles<'a>(window_id: window::Id) -> Element<'a, Message> {
    use iced::window::Direction;

    const EDGE: f32 = 5.0;
    const CORNER: f32 = 10.0;

    let area = |width: Length, height: Length, direction: Direction| {
        let interaction = match direction {
            Direction::North | Direction::South => {
                iced::mouse::Interaction::ResizingVertically
            }
            Direction::East | Direction::West => {
                iced::mouse::Interaction::ResizingHorizontally
            }
            // NWSE（↖↘）与 NESW（↗↙）在 iced 里的命名正好相反。
            Direction::NorthWest | Direction::SouthEast => {
                iced::mouse::Interaction::ResizingDiagonallyDown
            }
            Direction::NorthEast | Direction::SouthWest => {
                iced::mouse::Interaction::ResizingDiagonallyUp
            }
        };

        container(
            iced::widget::mouse_area(
                iced::widget::Space::new().width(width).height(height),
            )
            .on_press(Message::DragResize(window_id, direction))
            .interaction(interaction),
        )
        .id(resize_handle_id(direction))
        .width(width)
        .height(height)
    };

    // 上下边：整宽 5px。
    let vertical = column![
        area(Length::Fill, Length::Fixed(EDGE), Direction::North),
        iced::widget::Space::new()
            .width(Length::Fill)
            .height(Length::Fill),
        area(Length::Fill, Length::Fixed(EDGE), Direction::South),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    // 左右边：整高 5px。
    let horizontal = row![
        area(Length::Fixed(EDGE), Length::Fill, Direction::West),
        iced::widget::Space::new()
            .width(Length::Fill)
            .height(Length::Fill),
        area(Length::Fixed(EDGE), Length::Fill, Direction::East),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    // 四角：10x10，放在最后盖住边条，缩放目标更大。
    let corners = column![
        row![
            area(
                Length::Fixed(CORNER),
                Length::Fixed(CORNER),
                Direction::NorthWest
            ),
            iced::widget::Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(CORNER)),
            area(
                Length::Fixed(CORNER),
                Length::Fixed(CORNER),
                Direction::NorthEast
            ),
        ]
        .width(Length::Fill)
        .height(Length::Fixed(CORNER)),
        iced::widget::Space::new()
            .width(Length::Fill)
            .height(Length::Fill),
        row![
            area(
                Length::Fixed(CORNER),
                Length::Fixed(CORNER),
                Direction::SouthWest
            ),
            iced::widget::Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(CORNER)),
            area(
                Length::Fixed(CORNER),
                Length::Fixed(CORNER),
                Direction::SouthEast
            ),
        ]
        .width(Length::Fill)
        .height(Length::Fixed(CORNER)),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    iced::widget::Stack::with_children(vec![
        vertical.into(),
        horizontal.into(),
        corners.into(),
    ])
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// Option<Element> 转成 TitleBar 插槽需要的 Element（None 用空占位）。
fn maybe_element<'a>(element: Option<iced::Element<'a, Message>>) -> iced::Element<'a, Message> {
    element.unwrap_or_else(|| iced::widget::text("").into())
}

/// 全局事件：记录指针位置与窗口尺寸；鼠标按下/松开驱动拖拽状态。
fn on_event(event: iced::Event, _status: iced::event::Status, window_id: window::Id) -> Option<Message> {
    match event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter),
            modifiers,
            ..
        }) => Some(Message::PromptEnter(
            // Zed: Enter 发送；Shift/Ctrl/Cmd+Enter 换行。
            modifiers.shift() || modifiers.control() || modifiers.command(),
            window_id,
        )),
        iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
            Some(Message::CursorMoved(position, window_id))
        }
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(_)) => None,
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(_)) => Some(Message::MouseUp),
        iced::Event::Window(iced::window::Event::Resized(size)) => Some(Message::Resized(size)),
        iced::Event::Window(iced::window::Event::Focused) => {
            Some(Message::FocusChanged(true, window_id))
        }
        iced::Event::Window(iced::window::Event::Unfocused) => {
            Some(Message::FocusChanged(false, window_id))
        }
        iced::Event::Window(iced::window::Event::Closed) => Some(Message::WindowClosed(window_id)),
        _ => None,
    }
}

/// 按设置里的 mode 选主题；system 跟随系统明暗。
fn theme_from_mode(mode: &str, system: iced::theme::Mode) -> AppTheme {
    match mode {
        "light" => AppTheme::light(),
        "dark" => AppTheme::dark(),
        _ => match system {
            iced::theme::Mode::Light => AppTheme::light(),
            _ => AppTheme::dark(),
        },
    }
}

/// static 按主题名选，dynamic 按明暗模式选。
fn theme_from_settings(
    selection: &str,
    name: &str,
    mode: &str,
    system: iced::theme::Mode,
) -> AppTheme {
    if selection == "static" {
        let lower = name.to_lowercase();
        if lower.contains("latte") || lower.contains("light") {
            AppTheme::light()
        } else {
            AppTheme::dark()
        }
    } else {
        theme_from_mode(mode, system)
    }
}

/// 设置文件路径（与 boot 同源）。
fn settings_file_path() -> std::path::PathBuf {
    SETTINGS_PATH
        .get()
        .and_then(|path| path.clone())
        .unwrap_or_else(aacode_settings::default_path)
}

/// 把设置里的 button_layout 字符串解析成布局（Zed 同款三种取值）。
fn button_layout_from_setting(value: &str) -> aa_ui_iced::WindowButtonLayout {
    match value {
        "platform_default" => aa_ui_iced::WindowButtonLayout::read_from_system(),
        "standard" => aa_ui_iced::WindowButtonLayout::linux_default(),
        custom => aa_ui_iced::WindowButtonLayout::parse(custom).unwrap_or_else(|_| {
            eprintln!("无效的 title_bar.button_layout `{custom}`，回退到系统布局");
            aa_ui_iced::WindowButtonLayout::read_from_system()
        }),
    }
}

/// 自绘标题栏（CSD）必须关掉窗口管理器的装饰，否则会出现两层标题栏。
/// aa-term `main.rs:1745` 同款。
fn window_settings() -> window::Settings {
    window::Settings {
        decorations: false,
        ..window::Settings::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_renders_server_projects_and_new_thread_uses_current_agent() {
        use aacode_protocol::{HostMessage, Project, ServerCapabilities, ServerDescriptor};
        use acp_client::AgentDescriptor;

        let (mut app, _) = App::boot();
        let (outgoing, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let descriptor = ServerDescriptor {
            server_id: "test-server".into(),
            label: "test".into(),
            platform: "linux".into(),
            version: "0.1.0".into(),
            protocol_version: 1,
            capabilities: ServerCapabilities {
                agents: true,
                session_import: true,
                session_fork: false,
                steering: true,
            },
        };
        let _ = app.update(Message::ServerEvent(server_client::Event::Connected {
            descriptor,
            client_id: "c1".into(),
            access_token: "t1".into(),
            outgoing,
        }));
        let agent = AgentDescriptor {
            name: "fake".into(),
            command: "aacode-fake-agent".into(),
            args: vec![],
        };
        let _ = app.update(Message::ServerEvent(server_client::Event::Host(
            HostMessage::Agents { agents: vec![agent] },
        )));
        let project = Project {
            id: "p1".into(),
            path: "/tmp".into(),
            title: "tmp-project".into(),
            created_at: "0".into(),
        };
        let _ = app.update(Message::ServerEvent(server_client::Event::Host(
            HostMessage::Projects { projects: vec![project], recent: vec![], sequence: 1 },
        )));
        let _ = app.update(Message::ServerEvent(server_client::Event::Host(
            HostMessage::SessionListed { sessions: vec![] },
        )));

        // 真正的 GUI 视图里能看到项目标题和空态文案。
        {
            let mut ui = iced_test::simulator(app.view(window::Id::unique()));
            assert!(ui.find("tmp-project").is_ok(), "左栏应显示 server 的项目");
            assert!(ui.find("No threads yet").is_ok(), "空项目应显示 Zed 式空态");
        }

        // 项目头的 + 先弹 "New Thread In…" 菜单（Zed 单 workspace 也弹）。
        app.last_cursor = Some(iced::Point::new(100.0, 60.0));
        let _ = app.update(Message::SidebarMessage(
            window::Id::unique(),
            SidebarSide::Left,
            SidebarMessage::NewThreadInProject("p1".into()),
        ));
        {
            let menu = app.new_thread_menu.as_ref().expect("+ 应弹出菜单");
            assert_eq!(menu.project_id, "p1");
            // 锚点 = 按钮右下角（光标 ≈ 按钮中心 + 半尺寸 11）。
            assert_eq!(menu.anchor, iced::Point::new(111.0, 71.0));
            let mut ui = iced_test::simulator(app.view(window::Id::unique()));
            assert!(ui.find("New Thread In…").is_ok(), "菜单应有 Zed 同款 header");
            assert!(
                ui.find("Create New Worktree…").is_ok(),
                "菜单应有 worktree 子菜单触发器"
            );
        }

        // 选中菜单里的 workspace 行后，用当前 agent 在该项目下新建会话。
        let _ = app.update(Message::NewThreadMenuCreate);
        assert!(app.new_thread_menu.is_none(), "选择后菜单应关闭");
        let mut found = false;
        while let Ok(message) = rx.try_recv() {
            if let aacode_protocol::ClientMessage::SessionNew { agent, project_id } = message {
                assert_eq!(agent, "fake");
                assert_eq!(project_id, "p1");
                found = true;
                break;
            }
        }
        assert!(found, "应发出 SessionNew");
    }

    /// `Create New Worktree…` 子菜单是占位：悬停展开、点击只给提示，不新建会话。
    #[test]
    fn new_thread_menu_worktree_submenu_is_a_placeholder() {
        use aacode_protocol::Project;

        let (mut app, _) = App::boot();
        app.projects.push(Project {
            id: "p1".into(),
            path: "/tmp".into(),
            title: "tmp-project".into(),
            created_at: "0".into(),
        });
        app.current_project = Some("p1".into());
        app.last_cursor = Some(iced::Point::new(100.0, 60.0));
        let _ = app.update(Message::SidebarMessage(
            window::Id::unique(),
            SidebarSide::Left,
            SidebarMessage::NewThreadInProject("p1".into()),
        ));

        // 悬停 `Create New Worktree…`：子菜单贴在主菜单右侧、与悬停行顶部对齐。
        app.last_cursor = Some(iced::Point::new(120.0, 120.0));
        let _ = app.update(Message::NewThreadMenuWorktreeHover);
        let menu = app.new_thread_menu.as_ref().expect("菜单应打开");
        let submenu = menu.worktree_menu.expect("子菜单应展开");
        assert_eq!(submenu.x, menu.anchor.x + 1.0);
        assert_eq!(submenu.y, 120.0 - NEW_THREAD_MENU_ITEM_HEIGHT / 2.0);

        {
            let mut ui = iced_test::simulator(app.view(window::Id::unique()));
            assert!(ui.find("tmp-project").is_ok(), "菜单行应显示项目名");
            assert!(ui.find("Based on main").is_ok(), "应画出占位子菜单");
        }

        // 占位项点击：关菜单 + toast，不新建会话。
        let _ = app.update(Message::NewThreadMenuWorktree);
        assert!(app.new_thread_menu.is_none());
        assert!(app.toast.is_some());
    }

    #[test]
    fn left_sidebar_is_open_by_default() {
        let (app, _) = App::boot();
        assert!(app.workspace.is_open(SidebarSide::Left));
        assert!(!app.workspace.is_open(SidebarSide::Right));
    }

    #[test]
    fn sidebar_resize_clamps_to_min_max() {
        let (mut app, _) = App::boot();
        let _ = app.update(Message::SidebarResizeStart(SidebarSide::Left));
        let _ = app.update(Message::CursorMoved(iced::Point::new(1.0, 0.0), window::Id::unique()));
        assert_eq!(
            app.workspace.sidebar_width(SidebarSide::Left),
            sidebar::THREADS_LIST_MIN_WIDTH
        );
        let _ = app.update(Message::CursorMoved(iced::Point::new(9999.0, 0.0), window::Id::unique()));
        assert_eq!(
            app.workspace.sidebar_width(SidebarSide::Left),
            sidebar::THREADS_LIST_MAX_WIDTH
        );
        let _ = app.update(Message::MouseUp);
        assert!(app.resizing_sidebar.is_none());
    }

    #[test]
    fn add_project_menu_opens_and_dismisses() {
        let (mut app, _) = App::boot();
        assert!(app.project_menu.is_none());
        app.last_cursor = Some(iced::Point::new(100.0, 20.0));
        let _ = app.update(Message::OpenProjectMenu);
        // 锚点 = 按钮右下角（光标 ≈ 按钮中心 + 半尺寸 11）。
        assert_eq!(app.project_menu, Some(iced::Point::new(111.0, 31.0)));
        let _ = app.update(Message::DismissProjectMenu);
        assert!(app.project_menu.is_none());
    }

    #[test]
    fn toast_show_and_dismiss() {
        let (mut app, _) = App::boot();
        let _ = app.update(Message::ShowToast(Box::new(Toast::new("hello"))));
        assert!(app.toast.is_some());
        let epoch = app.toast_epoch;
        let _ = app.update(Message::DismissToast(epoch.wrapping_sub(1)));
        assert!(app.toast.is_some());
        let _ = app.update(Message::DismissToast(epoch));
        assert!(app.toast.is_none());
    }

    #[test]
    #[test]
    fn slash_opens_menu_and_inserts_mention() {
        let (mut app, _) = App::boot();
        assert!(app.active_panel().has_mention_menu() == false);
        let slash = text_editor::Action::Edit(text_editor::Edit::Insert('/'));
        let _ = app.update(Message::PromptEdit(slash));
        assert!(app.active_panel().has_mention_menu());
        let _ = app.update(Message::InsertMention("@project".into()));
        assert!(app.active_panel().has_mention_menu() == false);
        assert!(app.active_panel().draft_text().contains("@project"));
    }

    #[test]
    fn prompt_editor_handles_enter_and_newline() {
        let (mut app, _) = App::boot();
        let action = text_editor::Action::Edit(text_editor::Edit::Insert('a'));
        let _ = app.update(Message::PromptEdit(action));
        assert_eq!(app.active_panel().draft_text(), "a");

        // Ctrl/Cmd+Enter 插入换行
        let id = window::Id::unique();
        let _ = app.update(Message::PromptEnter(true, id));
        assert_eq!(app.active_panel().draft_text(), "a\n");

        // 普通 Enter 发送并清空草稿
        let _ = app.update(Message::PromptEnter(false, id));
        assert!(app.active_panel().draft_text().is_empty());
    }

    #[test]
    fn theme_selection_switches_static_and_dynamic() {
        let (mut app, _) = App::boot();
        assert_eq!(app.theme_selection, "dynamic");
        let _ = app.update(Message::SettingsMessage(
            SettingsMessage::ThemeSelection("static".into()),
        ));
        assert_eq!(app.theme_selection, "static");
        assert_eq!(app.settings.theme_selection, "static");
    }

    #[test]
    fn error_toast_carries_copy_text() {
        let (mut app, _) = App::boot();
        let _ = app.update(Message::ShowToast(Box::new(Toast::error(
            "连接断开: http://127.0.0.1:19999",
        ))));
        let toast = app.toast.as_ref().unwrap();
        assert_eq!(
            toast.copy_text.as_deref(),
            Some("连接断开: http://127.0.0.1:19999")
        );
    }

    #[test]
    fn toast_hover_pauses_dismissal() {
        let (mut app, _) = App::boot();
        let _ = app.update(Message::ShowToast(Box::new(Toast::new("hello"))));
        let epoch = app.toast_epoch;
        let _ = app.update(Message::ToastHovered(true));
        let _ = app.update(Message::DismissToast(epoch));
        assert!(app.toast.is_some());
        let _ = app.update(Message::ToastHovered(false));
        let _ = app.update(Message::DismissToast(epoch));
        assert!(app.toast.is_none());
    }

    #[test]
    fn settings_window_opens_and_closes() {
        let (mut app, _) = App::boot();
        assert!(app.settings_window.is_none());
        let _ = app.update(Message::SettingsMessage(SettingsMessage::Open));
        assert!(app.settings_window.is_some());
        let _ = app.update(Message::SettingsMessage(SettingsMessage::Close));
        assert!(app.settings_window.is_none());
    }

    /// 已开的设置窗口不重复开，但要请求激活（不能像以前那样直接 `Task::none()`）。
    #[test]
    fn reopening_settings_requests_activation() {
        let (mut app, _) = App::boot();
        let _ = app.update(Message::SettingsMessage(SettingsMessage::Open));
        let opened = app.settings_window.expect("第一次应开窗");

        let task = app.update(Message::SettingsMessage(SettingsMessage::Open));
        assert_eq!(app.settings_window, Some(opened), "不应重复开窗");
        assert!(task.units() > 0, "已开时应请求激活，而不是什么都不做");
    }

    #[test]
    fn unfocus_closes_project_popover() {
        let (mut app, _) = App::boot();
        let _ = app.update(Message::OpenProjectMenu);
        assert!(app.project_menu.is_some());
        let _ = app.update(Message::FocusChanged(false, window::Id::unique()));
        assert!(!app.main_focused);
        assert!(app.project_menu.is_none());
        let _ = app.update(Message::FocusChanged(true, window::Id::unique()));
        assert!(app.main_focused);
    }

    #[test]
    fn window_drag_waits_for_movement() {
        let (mut app, _) = App::boot();
        let window_id = window::Id::unique();
        let _ = app.update(Message::DragWindow(window_id));
        assert_eq!(app.pending_window_drag, Some(window_id));
        let _ = app.update(Message::MouseUp);
        assert_eq!(app.pending_window_drag, None);
    }

    /// 设置窗口开着时，主窗口标题栏的拖拽 / 双击必须仍指向主窗口，
    /// 不能像以前那样落到 `window::latest()`（最新窗口 = 设置窗口）上。
    #[test]
    fn main_title_bar_actions_target_the_main_window_with_settings_open() {
        let (mut app, _) = App::boot();
        let _ = app.update(Message::SettingsMessage(SettingsMessage::Open));
        let settings_window = app.settings_window.expect("设置窗口已打开");
        let main_window = window::Id::unique();
        assert_ne!(main_window, settings_window);

        let _ = app.update(Message::DragWindow(main_window));
        assert_eq!(
            app.pending_window_drag,
            Some(main_window),
            "拖拽目标是按下的标题栏所在窗口"
        );
        let drag = app.update(Message::CursorMoved(iced::Point::new(1.0, 1.0), main_window));
        assert!(drag.units() > 0, "移动后应真正开始拖拽");
        assert_eq!(app.pending_window_drag, None);

        let control = app.update(Message::WindowControl(
            main_window,
            WindowControl::Maximize,
        ));
        assert!(control.units() > 0, "双击 maximize 也应作用于主窗口");
    }

    /// decorations = false 的窗口没有系统边框，四边/四角必须都有缩放热区。
    #[test]
    fn window_view_has_all_resize_handles() {
        let (app, _) = App::boot();
        let mut ui = iced_test::simulator(app.view(window::Id::unique()));
        for direction in [
            window::Direction::North,
            window::Direction::South,
            window::Direction::East,
            window::Direction::West,
            window::Direction::NorthEast,
            window::Direction::NorthWest,
            window::Direction::SouthEast,
            window::Direction::SouthWest,
        ] {
            assert!(
                ui.find(resize_handle_id(direction)).is_ok(),
                "缺少 {direction:?} 缩放热区"
            );
        }
    }

    #[test]
    fn drag_resize_returns_side_effect() {
        let (mut app, _) = App::boot();
        let task = app.update(Message::DragResize(
            window::Id::unique(),
            window::Direction::East,
        ));
        assert!(task.units() > 0, "按下缩放热区后应交给 winit 的 drag_resize_window");
    }

    #[test]
    fn boot_shares_button_layout_with_both_sidebars() {
        let (app, _) = App::boot();
        // 只断言三者同源，不写死具体布局：用户配置可能是 standard / platform_default / 自定义。
        let expected = app.button_layout;
        assert_eq!(app.workspace.left().unwrap().button_layout(), expected);
        assert_eq!(app.workspace.right().unwrap().button_layout(), expected);
    }

    #[test]
    fn standard_button_layout_maps_to_linux_default() {
        let standard = button_layout_from_setting("standard");
        let default = aa_ui_iced::WindowButtonLayout::linux_default();
        assert_eq!(standard.left, default.left);
        assert_eq!(standard.right, default.right);
    }

    #[test]
    fn right_sidebar_toggle_closes_and_opens() {
        let (mut app, _) = App::boot();
        assert!(!app.workspace.is_open(SidebarSide::Right));
        // 标题栏按钮打开。
        let _ = app.update(Message::ToggleSidebar(SidebarSide::Right));
        assert!(app.workspace.is_open(SidebarSide::Right));
        // sidebar header 里的切换按钮关闭。
        let _ = app.update(Message::SidebarMessage(
            window::Id::unique(),
            SidebarSide::Right,
            SidebarMessage::Toggle,
        ));
        assert!(!app.workspace.is_open(SidebarSide::Right));
    }

    #[test]
    fn folder_picked_sets_project_path() {
        let (mut app, _) = App::boot();
        assert!(app.project_path.is_none());
        let _ = app.update(Message::FolderPicked(Some(PathBuf::from("/tmp/proj"))));
        assert_eq!(app.project_path.as_deref(), Some(std::path::Path::new("/tmp/proj")));
        // 取消选择不覆盖已有项目。
        let _ = app.update(Message::FolderPicked(None));
        assert_eq!(app.project_path.as_deref(), Some(std::path::Path::new("/tmp/proj")));
    }

    #[test]
    fn parses_user_data_dir_argument() {
        assert_eq!(
            parse_user_data_dir(vec!["--user-data-dir".into(), "/tmp/zed-test".into()]),
            Some(std::path::PathBuf::from("/tmp/zed-test"))
        );
        assert_eq!(parse_user_data_dir(vec!["--other".into()]), None);
    }

    #[test]
    fn button_layout_setting_matches_zed_three_forms() {
        // platform_default 跟随系统；standard 全在右；自定义 GNOME 语法解析。
        let _ = button_layout_from_setting("platform_default");
        assert_eq!(
            button_layout_from_setting("standard").right[0],
            Some(aa_ui_iced::WindowControl::Minimize)
        );
        assert_eq!(
            button_layout_from_setting("close:minimize,maximize").left[0],
            Some(aa_ui_iced::WindowControl::Close)
        );
    }

    #[test]
    fn csd_decorations_are_disabled() {
        assert!(!window_settings().decorations, "自绘标题栏必须关掉窗口装饰");
    }

    #[test]
    fn separator_width_tracks_sidebar() {
        let (mut app, _) = App::boot();
        let open_width = app.workspace.sidebar_width(SidebarSide::Left);
        assert!(open_width > 0.0);
        let _ = app.update(Message::ToggleSidebar(SidebarSide::Left));
        assert_eq!(app.workspace.sidebar_width(SidebarSide::Left), 0.0);
    }

    #[test]
    fn toggling_sides_is_independent() {
        let (mut app, _) = App::boot();
        let _ = app.update(Message::ToggleSidebar(SidebarSide::Right));
        assert!(app.workspace.is_open(SidebarSide::Left));
        assert!(app.workspace.is_open(SidebarSide::Right));
        let _ = app.update(Message::ToggleSidebar(SidebarSide::Left));
        assert!(!app.workspace.is_open(SidebarSide::Left));
        assert!(app.workspace.is_open(SidebarSide::Right));
    }
}

fn aacode_client_decision(option_id: Option<String>) -> acp_client::PermissionDecision {
    acp_client::PermissionDecision { option_id }
}

fn render_entry(entry: &acp_client::ThreadEntry) -> String {
    match entry {
        acp_client::ThreadEntry::UserText(text) => format!("you> {text}"),
        acp_client::ThreadEntry::Assistant { text, .. } => format!("agent> {text}"),
        acp_client::ThreadEntry::ToolCall { title, .. } => format!("tool> {title}"),
        other => format!("{other:?}"),
    }
}

fn connect_popover_content<'a>(host: &'a str, code: &'a str) -> iced::Element<'a, Message> {
    column![
        text("连接 aacode-server").size(14),
        text_input("主机地址:端口", host)
            .on_input(Message::RemoteHostChanged)
            .padding(8),
        text_input("配对码", code)
            .on_input(Message::RemoteCodeChanged)
            .on_submit(Message::ServerConnect {
                host: host.to_owned(),
                code: code.to_owned(),
            }),
        button("连接").on_press(Message::ServerConnect {
            host: host.to_owned(),
            code: code.to_owned(),
        }),
    ]
    .spacing(8)
    .padding(12)
    .into()
}

/// RFC3339 的 agent 时间戳 → Zed 风格 "Nm/Nh/Nd/Nw/Nmo"。
fn format_relative_time(value: &str) -> Option<String> {
    let date = value.get(0..10)?;
    let time = value.get(11..19)?;
    let parse = |part: &str| part.parse::<u64>().ok();
    let (year, month, day) = (parse(date.get(0..4)?)?, parse(date.get(5..7)?)?, parse(date.get(8..10)?)?);
    let (hour, minute, second) = (parse(time.get(0..2)?)?, parse(time.get(3..5)?)?, parse(time.get(6..8)?)?);
    // days-from-civil（Howard Hinnant 算法），避开 chrono 依赖。
    let year = year as i64;
    let month = month as i64;
    let day = day as i64;
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let stamp = days as i64 * 86400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    let minutes = (now - stamp).max(0) / 60;
    let text = if minutes < 60 { format!("{}m", minutes.max(1)) }
        else if minutes < 1440 { format!("{}h", minutes / 60) }
        else if minutes < 10080 { format!("{}d", minutes / 1440) }
        else if minutes < 57600 { format!("{}w", minutes / 10080) }
        else { format!("{}mo", minutes / 43200) };
    Some(text)
}
