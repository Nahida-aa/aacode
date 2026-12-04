//! 应用根状态与消息分发。
//!
//! `App` 只负责组装各模块状态（chrome / overlays / settings / projects /
//! sessions / connection / toast），`update` 只做一层 `match` 转发；
//! 每个模块在自己的文件里处理自己的消息。

use iced::widget::Widget;
use aa_theme_iced::Theme as AppTheme;
use aacode_client_state::EnvironmentCacheStore;
use iced::{Element, Length, Subscription, Task, window};
use workspace::{MultiWorkspace, SidebarSide};

use crate::connection::{self, Connection};
use crate::overlays::{self, Overlays};
use crate::pane;
use crate::projects::{self, Projects};
use crate::right_sidebar::RightSidebar;
use crate::threads::{self, Threads};
use crate::settings::SettingsState;
use crate::sidebar::ThreadSidebar;
use crate::sync_indicator::DelayedIndicator;
use crate::notifications::{self, NotificationState};

use aacode_local_api::{ClientSettings, LocalApi, NativeLocalApi};
use crate::toast::{self, ToastState};
use crate::{chrome, settings_ui};

/// 应用状态：所有业务状态按所有者分组。
pub struct App {
    /// 客户端本地设置（主题/布局/编辑器/proxy）——唯一真相源，异步写 client-settings.json。
    pub client_settings: ClientSettings,
    /// 本机能力（写 client settings / 文件系统等），测试可换 FakeLocalApi。
    pub local_api: NativeLocalApi,
    /// 系统当前明暗（运行时状态，不持久化；mode = system 时用于派生调色板）。
    pub system_mode: iced::theme::Mode,
    /// 渲染用的调色板，由 [`theme::palette`] 从 client_settings.theme 派生。
    pub theme_palette: AppTheme,
    /// agent.message_editor_min_lines（Zed 默认 4，max = min*2）。
    pub message_editor_min_lines: usize,
    /// agent.max_content_width：默认空 = 不限宽。
    pub max_content_width: Option<usize>,
    pub workspace: MultiWorkspace<ThreadSidebar, RightSidebar>,
    /// 主区与右侧边栏之间的 Pane（默认空；项目面板在右侧边栏，不在这里）。
    pub pane: pane::Pane,
    pub chrome: chrome::Chrome,
    pub overlays: Overlays,
    pub settings: SettingsState,
    pub projects: Projects,
    pub sessions: Threads,
    pub connection: Connection,
    /// 协议投影：壳（项目 / 线程表）、server 配置、每条线程的游标。
    /// UI 状态仍在自己手里（项目列表混有本地占位、会话面板是 acp_ui 的），这里只做协议。
    pub projection: aacode_client_state::ClientState,
    pub toast: ToastState,
    /// 右下角错误/警告通知（Zed `Workspace::notifications`）。
    pub notifications: NotificationState,
    /// 同步状态指示器的防闪烁状态机（App 级调度，不写回 Threads）。
    pub sync_indicator: DelayedIndicator,
}

impl Drop for App {
    fn drop(&mut self) {
        crate::local_server::stop_local_server();
    }
}

/// 所有状态变更都经这里；只做分发，具体处理在各自模块。
#[derive(Debug, Clone)]
pub enum Message {
    Chrome(chrome::Message),
    Overlays(overlays::Message),
    Settings(settings_ui::Message),
    /// client settings 异步写盘完成（无 UI 动作，仅让 Task 有消息类型）。
    SettingsSaved,
    /// 同步指示器 400ms 显示计时到点。
    SyncIndicatorShow { epoch: u64 },
    /// 同步指示器最小展示期到点。
    SyncIndicatorHide { epoch: u64 },
    Projects(projects::Message),
    /// Pane（Agent 主区与右侧边栏之间的区域）。
    Pane(pane::Message),
    Threads(threads::Message),
    Connection(connection::Message),
    Toast(toast::Message),
    /// 右下角通知（错误/警告，需手动关闭）。
    Notification(notifications::Message),
    /// 左侧栏自己抛出的消息（带窗口 id，窗口按钮/拖拽要用）。
    LeftSidebar(window::Id, crate::sidebar::Message),
    /// 右侧栏自己抛出的消息。
    RightSidebar(window::Id, crate::right_sidebar::Message),
    /// agent 面板消息（转成会话消息，或就地更新面板）。
    ThreadPanel(acp_ui::Message),
    SettingsWindowOpened(window::Id),
    SystemThemeChanged(iced::theme::Mode),
    FontsLoaded,
    /// 周期刷新：侧边栏的 working / waiting 持续时间。
    Tick,
}

/// 测试不要写用户的真实连接状态：并行测试会互相覆盖，也会污染真实配置。
#[cfg(test)]
fn isolate_test_catalog() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("aacode-desktop-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: Once 保证只设置一次，且发生在任何连接目录读写之前。
        unsafe {
            std::env::set_var("AACODE_CONNECTIONS", dir);
        }
    });
}

/// 客户端本地状态（连接目录 / 凭据）的根目录：`$AACODE_CONNECTIONS` 供 dev 与测试隔离，
/// 否则就是数据根（`--user-data-dir` 会改写）。
fn client_state_root() -> std::path::PathBuf {
    std::env::var_os("AACODE_CONNECTIONS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::home)
}

impl App {
    /// 把内存中的 client settings 异步写盘（唯一写回口）。
    pub(crate) fn persist_client_settings(&self) -> Task<Message> {
        let settings = self.client_settings.clone();
        let api = self.local_api.clone();
        Task::perform(
            async move {
                if let Err(error) = api.set_client_settings(&settings).await {
                    eprintln!("写回 client settings 失败：{error}");
                }
            },
            |_| Message::SettingsSaved,
        )
    }


    pub fn boot() -> (Self, Task<Message>) {
        #[cfg(test)]
        isolate_test_catalog();
        let settings =
            aacode_settings::Settings::load(&crate::settings_file_path()).unwrap_or_default();
        // client settings 从独立文件读；缺失时从 settings.jsonc 迁移一次（首启）。
        let local_api = NativeLocalApi::new();
        let client_settings = iced::futures::executor::block_on(local_api.get_client_settings())
            .ok()
            .flatten()
            .unwrap_or_else(|| ClientSettings {
                theme: aacode_local_api::ThemeSettings {
                    selection: settings.theme.selection.clone(),
                    name: settings.theme.name.clone(),
                    light: settings.theme.light.clone(),
                    dark: settings.theme.dark.clone(),
                    mode: settings.theme.mode.clone(),
                },
                title_bar: aacode_local_api::TitleBarSettings {
                    button_layout: settings.title_bar.button_layout.clone(),
                },
                agent: aacode_local_api::AgentSettings {
                    message_editor_min_lines: settings.agent.message_editor_min_lines,
                    max_content_width: settings.agent.max_content_width,
                },
                proxy: settings.proxy.clone(),
            });
        // 窗口按钮布局只在这里从设置解析一次，标题栏和两侧 sidebar 共用同一份。
        let layout_value = client_settings.title_bar.button_layout.clone();
        // 顶层 proxy（空串 = 跟随环境变量），设置页 Network → Proxy 可改。
        let proxy_value = client_settings.proxy.clone().unwrap_or_default();
        let button_layout = chrome::button_layout_from_setting(&layout_value);
        let system_mode = iced::theme::Mode::Dark;
        let theme_palette = crate::theme::palette(&client_settings.theme, system_mode);
        let message_editor_min_lines = client_settings.agent.message_editor_min_lines;
        let max_content_width = client_settings.agent.max_content_width;

        // 客户端本地状态：连接目录与凭据分开落盘（需求 R8）。
        // 路径由桌面端给（--user-data-dir 会改写 home），存储层不自己猜。
        // boot 是同步路径，而 Storage 接口是异步的；文件实现是本地小文件同步读写，
        // block_on 不会真的阻塞（浏览器端由自己的入口异步加载）。
        let catalog_store = aacode_storage::FileStorage::new(client_state_root());
        let catalog = iced::futures::executor::block_on(aacode_connection::ConnectionCatalog::load(
            catalog_store.clone(),
        ))
        .unwrap_or_else(|error| {
            eprintln!("[desktop] 连接目录不可用，按空目录启动: {error}");
            aacode_connection::ConnectionCatalog::empty(catalog_store)
        });
        let credentials_store = aacode_storage::FileStorage::new(client_state_root());
        let credentials = iced::futures::executor::block_on(aacode_connection::Credentials::load(
            credentials_store.clone(),
        ))
        .unwrap_or_else(|error| {
            eprintln!("[desktop] 凭据库不可用，按空库启动（需要重新配对）: {error}");
            aacode_connection::Credentials::empty(credentials_store)
        });
        let profiles_store = aacode_storage::FileStorage::new(client_state_root());
        let profiles = iced::futures::executor::block_on(
            aacode_connection::ConnectionProfiles::load(profiles_store.clone()),
        )
        .unwrap_or_else(|error| {
            eprintln!("[desktop] 连接配置不可用，按空配置启动（需要重新配对）: {error}");
            aacode_connection::ConnectionProfiles::empty(profiles_store)
        });
        // 启动时后台自动连接：同机读 server 写的引导文件（含真实 host + 身份 + token，
        // 免配对码也不会连错端口）；否则用目录里保存的远端长效凭据。
        // 同时记下这次用的地址（上报项目、手动连接框默认值都按它）。
        //
        // dev 例外：boot 不直接连引导文件——那可能是上一轮残留 server 的地址，
        // 界面会看起来「连着旧进程」。本机 server 一律等 `ensure_local_server`
        // 处理完（它会换掉残留进程）再连。
        let local_bootstrap = if crate::local_server::is_dev() {
            None
        } else {
            aacode_connection::local_bootstrap(&crate::home())
        };
        let auto = match local_bootstrap {
            Some(bootstrap) => Some((
                crate::connection::desktop_target(
                    aacode_connection::ConnectionTarget::primary(bootstrap.host.clone()),
                    bootstrap.token,
                )
                .expecting(bootstrap.environment_id),
                bootstrap.host,
            )),
            // 目录里的远端：地址可达且有长效凭据才自动连（否则等用户重新配对）。
            None => catalog
                .entries()
                .into_iter()
                .find_map(|environment| {
                    // TODO(routes)：按 RouteKind 顺序探测（loopback → lan → tailnet → …），
                    // 现在只尝试已知地址的直连路由；relay / SSH 实现后再加入。
                    let route = environment.routes.iter().find(|route| {
                        route
                            .host
                            .as_deref()
                            .is_some_and(|host| std::net::TcpStream::connect(host).is_ok())
                    })?;
                    let host = route.host.clone()?;
                    // 存档直连：地址从接入配置取、凭据按同一个 connection_id 取。
                    if let Some(connection_id) = route.target.connection_id() {
                        if profiles
                            .get(&aacode_connection::ConnectionId::new(
                                connection_id.to_owned(),
                            ))
                            .is_some()
                        {
                            let credential = credentials.token(connection_id)?;
                            let request = crate::connection::desktop_target(
                                aacode_connection::ConnectionTarget::bearer(connection_id),
                                credential,
                            )
                            .expecting(environment.environment_id);
                            return Some((request, host));
                        }
                    }
                    // 目录里没有可用接入配置：按地址临时配对（凭据按落库的键取）。
                    let credential = credentials.token(&environment.environment_id)?;
                    let request = crate::connection::desktop_pairing(host.clone(), credential)
                        .expecting(environment.environment_id);
                    Some((request, host))
                }),
        };
        let connected_host = auto
            .as_ref()
            .map(|(_, host)| host.clone())
            .unwrap_or_default();
        let auto = auto.map(|(request, _)| request);
        // 环境缓存：和服务端身份绑定的壳 / server 配置（t3code 的 cache-first）。
        // 先用自动连接的期望 environment_id 水合上屏，连上后以握手结果为准写回。
        let cache = aacode_client_state::StorageCacheStore::new(aacode_storage::FileStorage::new(
            client_state_root(),
        ));
        let environment_id = auto
            .as_ref()
            .and_then(|request| request.expected_environment_id.clone());
        let mut projection = aacode_client_state::ClientState::new();
        if let Some(environment_id) = &environment_id {
            // boot 是同步路径，文件存储内部也是同步小文件读写（和上面的目录 / 凭据一致）。
            match iced::futures::executor::block_on(cache.load_shell(environment_id)) {
                Ok(Some(snapshot)) => projection.restore_shell(snapshot),
                Ok(None) => {}
                Err(error) => eprintln!("[desktop] 读取缓存壳失败: {error}"),
            }
            match iced::futures::executor::block_on(cache.load_server_config(environment_id)) {
                Ok(Some(config)) => projection.restore_server_config(config),
                Ok(None) => {}
                Err(error) => eprintln!("[desktop] 读取缓存配置失败: {error}"),
            }
        }
        // 手动连接框不写死端口：优先用引导/目录里已知的地址，否则留空让用户填。
        let remote_host_default = if !connected_host.is_empty() {
            connected_host.clone()
        } else {
            catalog
                .entries()
                .into_iter()
                .next()
                .map(|entry| entry.primary_host().to_owned())
                .unwrap_or_default()
        };
        let initial_status = if auto.is_some() {
            "后台连接已保存的 server…".to_owned()
        } else {
            "未连接：点 Add Project → Open Remote Folder 连接 server".to_owned()
        };

        let mut app = Self {
            client_settings,
            local_api,
            system_mode,
            theme_palette,
            message_editor_min_lines,
            max_content_width,
            workspace: MultiWorkspace::new(ThreadSidebar::new(), RightSidebar::new()),
            pane: pane::Pane::new(),
            chrome: chrome::Chrome::new(button_layout),
            overlays: Overlays::default(),
            settings: SettingsState::new(layout_value, proxy_value),
            projects: Projects::default(),
            sessions: Threads::default(),
            connection: Connection {
                remote_host: remote_host_default,
                remote_code: String::new(),
                active: auto,
                connected_host,
                server: None,
                server_label: None,
                server_machine: None,
                server_version: None,
                server_channel: None,
                local_server_pid: None,
                local_server_reused: false,
                recovery_in_progress: false,
                status: initial_status,
                catalog,
                profiles,
                credentials,
                environment_id,
                cache,
            },
            projection,
            toast: ToastState::default(),
            notifications: NotificationState::default(),
            sync_indicator: DelayedIndicator::default(),
        };
        // 缓存先上屏：项目 / 会话 / agent 立刻可见；连上后同一条订阅流负责纠正。
        let mut restore = Task::none();
        if app.projection.shell().is_loaded() {
            app.apply_providers();
            restore = Task::batch([app.sync_shell_ui(), app.agent_icon_download_task()]);
            app.connection.status = format!(
                "显示本地缓存 · {}",
                app.connection.connected_host
            );
        }
        (
            app,
            Task::batch([
                restore,
                aa_ui_iced::load_fonts().map(|_| Message::FontsLoaded),
                iced::system::theme().map(Message::SystemThemeChanged),
                Task::perform(crate::local_server::ensure_local_server(), |result| {
                    Message::Connection(connection::Message::LocalServerStarted(result))
                }),
            ]),
        )
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = match message {
            Message::Chrome(message) => self.update_chrome(message),
            Message::Overlays(message) => self.update_overlays(message),
            Message::Settings(message) => self.update_settings(message),
            Message::SettingsSaved => Task::none(),
            Message::Projects(message) => self.update_projects(message),
            Message::Pane(message) => {
                self.pane.update(message);
                Task::none()
            }
            Message::Threads(message) => self.update_sessions(message),
            Message::Connection(message) => self.update_connection(message),
            Message::Toast(message) => self.update_toast(message),
            Message::Notification(message) => self.update_notification(message),
            Message::LeftSidebar(window_id, message) => {
                self.update_left_sidebar(window_id, message)
            }
            Message::RightSidebar(window_id, message) => {
                self.update_right_sidebar(window_id, message)
            }
            Message::ThreadPanel(message) => self.update_agent_panel(message),
            Message::SettingsWindowOpened(id) => {
                self.settings.window = Some(id);
                // Zed 打开设置窗口时把焦点放进搜索框。
                iced::widget::operation::focus::<Message>(settings_ui::search_input_id())
            }
            Message::FontsLoaded => Task::none(),
            Message::Tick => Task::none(),
            Message::SyncIndicatorShow { epoch } => {
                self.sync_indicator.on_show_timer(epoch, std::time::Instant::now());
                // 最小展示期：400ms 后尝试隐藏（若期间没有新 pending）。
                Task::perform(
                    async {
                        tokio::time::sleep(crate::sync_indicator::MIN_VISIBLE).await;
                    },
                    move |_| Message::SyncIndicatorHide { epoch },
                )
            }
            Message::SyncIndicatorHide { epoch } => {
                self.sync_indicator.on_hide_timer(epoch);
                Task::none()
            }
            Message::SystemThemeChanged(mode) => {
                self.system_mode = mode;
                if self.client_settings.theme.mode == "system"
                    && self.client_settings.theme.selection != "static"
                {
                    self.apply_theme();
                }
                Task::none()
            }
        };
        // 同步指示器：真相源派生值变化时启动 400ms 显示计时（防闪烁）。
        // 放在 update 末尾统一检测，避免在每个写入点手动发消息。
        let mut sync_task = Task::none();
        let raw = self.derive_sync_phase();
        if let Some((epoch, _)) = self.sync_indicator.on_raw_change(raw, std::time::Instant::now()) {
            let show = Task::perform(
                async {
                    tokio::time::sleep(crate::sync_indicator::SHOW_DELAY).await;
                },
                move |_| Message::SyncIndicatorShow { epoch },
            );
            sync_task = show;
        }
        // 面板共享字段集中同步（唯一写入点；纯派生在 view 时进行）。
        self.sync_panel_catalog();
        Task::batch([task, sync_task])
    }

    /// 把 UI 的 config option 选择发给 server：从当前会话的 options 里按 category 找 config_id。
    fn send_config_select(&self, category: &str, value: String) {
        let Some(thread_id) = self.sessions.current.clone() else {
            return;
        };
        let Some(config_id) = self
            .sessions
            .config_options
            .get(&thread_id)
            .and_then(|options| options.iter().find(|option| option.category == category))
            .map(|option| option.config_id.clone())
        else {
            return;
        };
        self.send_method(aacode_contracts::ClientMethod::ConfigOptionSet(
            aacode_contracts::ConfigOptionSetRequest {
                thread_id,
                choice: acp_types::ConfigOptionChoice {
                    config_id,
                    value: acp_types::ConfigOptionValueChoice::Id { value },
                },
            },
        ));
    }

    /// 直接按 config_id 发一个 value id 选择（overflow 菜单里 Select option 用）。
    fn send_config_id(&self, config_id: &str, value: String) {
        let Some(thread_id) = self.sessions.current.clone() else {
            return;
        };
        self.send_method(aacode_contracts::ClientMethod::ConfigOptionSet(
            aacode_contracts::ConfigOptionSetRequest {
                thread_id,
                choice: acp_types::ConfigOptionChoice {
                    config_id: config_id.to_owned(),
                    value: acp_types::ConfigOptionValueChoice::Id { value },
                },
            },
        ));
    }

    /// 直接按 config_id 发一个 Boolean 选择（overflow 菜单用；值由调用方给出）。
    fn send_config_bool(&self, config_id: &str, value: bool) {
        let Some(thread_id) = self.sessions.current.clone() else {
            return;
        };
        self.send_method(aacode_contracts::ClientMethod::ConfigOptionSet(
            aacode_contracts::ConfigOptionSetRequest {
                thread_id,
                choice: acp_types::ConfigOptionChoice {
                    config_id: config_id.to_owned(),
                    value: acp_types::ConfigOptionValueChoice::Boolean { value },
                },
            },
        ));
    }

    fn update_agent_panel(&mut self, message: acp_ui::Message) -> Task<Message> {
        use threads::Message as SessionsMessage;
        match message {
            acp_ui::Message::PromptEdit(action) => {
                self.update_sessions(SessionsMessage::PromptEdit(action))
            }
            // Enter 由全局键盘事件处理，这里不会收到。
            acp_ui::Message::PromptEnter(_) => Task::none(),
            acp_ui::Message::SendPrompt => self.update_sessions(SessionsMessage::SendPrompt),
            acp_ui::Message::OpenFileMention => {
                self.update_sessions(SessionsMessage::OpenFileMention)
            }
            acp_ui::Message::InsertMention(text) => {
                self.update_sessions(SessionsMessage::InsertMention(text))
            }
            acp_ui::Message::DismissMention => {
                self.update_sessions(SessionsMessage::DismissMention)
            }
            acp_ui::Message::ToggleExpand => self.update_sessions(SessionsMessage::ToggleExpand),
            acp_ui::Message::ToggleFollow => self.update_sessions(SessionsMessage::ToggleFollow),
            acp_ui::Message::ToggleModelMenu => {
                self.update_sessions(SessionsMessage::ToggleModelMenu)
            }
            acp_ui::Message::DismissModelMenu => {
                self.update_sessions(SessionsMessage::DismissModelMenu)
            }
            // 选择器的查询串 / 分栏是纯 UI 状态，直接落在当前面板上。
            acp_ui::Message::ModelSearchChanged(query) => {
                self.active_panel_mut()
                    .update(acp_ui::Message::ModelSearchChanged(query));
                Task::none()
            }
            acp_ui::Message::SelectModelTab(tab) => {
                self.active_panel_mut()
                    .update(acp_ui::Message::SelectModelTab(tab));
                Task::none()
            }
            // 收藏写回 server：全量替换（server 校验后写回 settings.jsonc 并广播）。
            // 星标态不在这里乐观改：以 server 的 `SettingsUpdated` 为准。
            acp_ui::Message::ToggleFavorite { agent, model } => {
                let mut favorites = self
                    .projection
                    .server_config()
                    .settings()
                    .favorites
                    .clone();
                match favorites
                    .iter()
                    .position(|favorite| favorite.agent == agent && favorite.model == model)
                {
                    Some(index) => {
                        favorites.remove(index);
                    }
                    None => favorites.push(aacode_contracts::FavoriteModel { agent, model }),
                }
                self.send_method(aacode_contracts::ClientMethod::FavoriteModelsSet(
                    aacode_contracts::FavoriteModelsSetRequest { favorites },
                ));
                Task::none()
            }
            acp_ui::Message::ToggleThoughtLevelMenu => {
                self.update_sessions(SessionsMessage::ToggleThoughtLevelMenu)
            }
            acp_ui::Message::DismissThoughtLevelMenu => {
                self.update_sessions(SessionsMessage::DismissThoughtLevelMenu)
            }
            acp_ui::Message::ToggleModeMenu => {
                self.update_sessions(SessionsMessage::ToggleModeMenu)
            }
            acp_ui::Message::DismissModeMenu => {
                self.update_sessions(SessionsMessage::DismissModeMenu)
            }
            acp_ui::Message::SelectModel { agent, model } => {
                // 模型选择都只是客户端草稿：同 agent 随下次发送的 prompt 提交，
                // 跨 agent 在发送时用 handoff 新建线程。选中本身不通知 server。
                self.update_sessions(SessionsMessage::SelectModel { agent, model })
            }
            acp_ui::Message::SelectThoughtLevel(level) => {
                let task = self.update_sessions(SessionsMessage::SelectThoughtLevel(level.clone()));
                self.send_config_select("thought_level", level);
                task
            }
            acp_ui::Message::SelectMode(value) => {
                let task = self.update_sessions(SessionsMessage::SelectMode(value.clone()));
                self.send_config_select("mode", value);
                task
            }
            acp_ui::Message::StopGeneration => {
                if let Some(thread_id) = self.sessions.current.clone() {
                    self.send_method(aacode_contracts::ClientMethod::Cancel(
                        aacode_contracts::CancelRequest { thread_id },
                    ));
                }
                Task::none()
            }
            acp_ui::Message::ToggleFastMode => {
                let task = self.update_sessions(SessionsMessage::ToggleFastMode);
                if let Some(thread_id) = self.sessions.current.clone() {
                    if let Some(options) = self.sessions.config_options.get(&thread_id) {
                        if let Some(option) = options.iter().find(|o| o.category == "speed") {
                            if let acp_types::ConfigOptionKind::Boolean { current_value } = &option.kind {
                                self.send_config_bool(&option.config_id, !current_value);
                            }
                        }
                    }
                }
                task
            }
            acp_ui::Message::ToggleOverflowMenu => {
                self.update_sessions(SessionsMessage::ToggleOverflowMenu)
            }
            acp_ui::Message::DismissOverflowMenu => {
                self.update_sessions(SessionsMessage::DismissOverflowMenu)
            }
            acp_ui::Message::BooleanToggled(config_id) => {
                // 从当前会话的整包 options 里按 config_id 找当前值，取反后发回。
                let mut next = None;
                if let Some(thread_id) = self.sessions.current.clone() {
                    if let Some(option) = self
                        .sessions
                        .config_options
                        .get(&thread_id)
                        .and_then(|options| options.iter().find(|o| o.config_id == config_id))
                    {
                        if let acp_types::ConfigOptionKind::Boolean { current_value } = &option.kind {
                            next = Some(!current_value);
                        }
                    }
                }
                if let Some(value) = next {
                    self.send_config_bool(&config_id, value);
                }
                let task = self.update_sessions(SessionsMessage::BooleanToggled(config_id));
                Task::batch([task, self.update_sessions(SessionsMessage::DismissOverflowMenu)])
            }
            acp_ui::Message::SelectOptionValue { config_id, value } => {
                self.send_config_id(&config_id, value.clone());
                let task = self.update_sessions(SessionsMessage::SelectOptionValue {
                    config_id,
                    value,
                });
                Task::batch([task, self.update_sessions(SessionsMessage::DismissOverflowMenu)])
            }
            acp_ui::Message::HoverExpand(hovered) => {
                self.update_sessions(SessionsMessage::HoverExpand(hovered))
            }
        }
    }

    fn update_left_sidebar(
        &mut self,
        window_id: window::Id,
        message: crate::sidebar::Message,
    ) -> Task<Message> {
        use crate::sidebar::Message as SidebarMessage;
        match message {
            SidebarMessage::Toggle => {
                self.update_chrome(chrome::Message::ToggleSidebar(SidebarSide::Left))
            }
            SidebarMessage::WindowControl(control) => {
                self.update_chrome(chrome::Message::WindowControl(window_id, control))
            }
            SidebarMessage::DragWindow => {
                self.update_chrome(chrome::Message::DragWindow(window_id))
            }
            SidebarMessage::Search => self.update_chrome(chrome::Message::Search),
            SidebarMessage::AddProject => self.update_overlays(overlays::Message::OpenProjectMenu),
            SidebarMessage::OpenProject => {
                self.update_projects(crate::projects::Message::OpenLocalFolder)
            }
            SidebarMessage::CloneRepository => {
                self.show_status_toast(aa_ui_iced::Toast::new("Clone Repository: 尚未接入"))
            }
            SidebarMessage::OpenThread(id) => {
                self.update_sessions(threads::Message::OpenThread(id))
            }
            SidebarMessage::ActivateProject(id) => {
                self.update_projects(projects::Message::ActivateProject(id))
            }
            SidebarMessage::NewThreadInProject(id) => {
                self.update_sessions(threads::Message::NewThreadInProject(id))
            }
            SidebarMessage::ProjectMore(id) => {
                self.update_overlays(overlays::Message::ProjectMore(id))
            }
        }
    }

    fn update_right_sidebar(
        &mut self,
        window_id: window::Id,
        message: crate::right_sidebar::Message,
    ) -> Task<Message> {
        use crate::right_sidebar::Message as SidebarMessage;
        match message {
            SidebarMessage::Toggle => {
                self.update_chrome(chrome::Message::ToggleSidebar(SidebarSide::Right))
            }
            SidebarMessage::WindowControl(control) => {
                self.update_chrome(chrome::Message::WindowControl(window_id, control))
            }
            SidebarMessage::DragWindow => {
                self.update_chrome(chrome::Message::DragWindow(window_id))
            }
            SidebarMessage::ProjectPanel => {
                if let Some(right) = self.workspace.right_mut() {
                    right.show_project();
                }
                Task::none()
            }
            SidebarMessage::OpenProject => {
                self.update_projects(crate::projects::Message::OpenLocalFolder)
            }
            SidebarMessage::CloneRepository => {
                self.show_status_toast(aa_ui_iced::Toast::new("Clone Repository: 尚未接入"))
            }
            SidebarMessage::ChangesPanel => {
                if let Some(right) = self.workspace.right_mut() {
                    right.show_changes();
                }
                Task::none()
            }
            SidebarMessage::ToggleEntry(path) => {
                if let Some(right) = self.workspace.right_mut() {
                    right.toggle_entry(&path);
                }
                Task::none()
            }
            SidebarMessage::Settings => self.update_settings(settings_ui::Message::Open),
        }
    }

    /// 当前会话（或任意一个会话）在等 ACP 请求时，主区顶部显示决策条。
    fn view_pending_request(&self) -> Option<Element<'_, Message>> {
        let thread_id = self
            .sessions
            .current
            .as_ref()
            .filter(|id| self.sessions.pending.contains_key(*id))
            .cloned()
            .or_else(|| self.sessions.pending.keys().next().cloned())?;
        let pending = self.sessions.pending.get(&thread_id)?;
        let colors = self.theme_palette.colors();

        let mut line = iced::widget::row![]
            .spacing(8)
            .align_y(iced::Alignment::Center)
            .padding([6, 10]);
        match pending {
            threads::PendingRequest::Approval(prompt) => {
                line = line.push(
                    iced::widget::text(format!("需要批准: {}", prompt.title))
                        .size(13)
                        .boxed(),
                );
                for option in &prompt.options {
                    let id = option.id.clone();
                    line = line.push(
                        iced::widget::button(iced::widget::text(option.name.clone()).size(12))
                            .on_press(Message::Threads(threads::Message::PermissionDecision {
                                thread_id: thread_id.clone(),
                                option_id: Some(id),
                            }))
                            .boxed(),
                    );
                }
                line = line.push(
                    iced::widget::button(iced::widget::text("拒绝").size(12))
                        .on_press(Message::Threads(threads::Message::PermissionDecision {
                            thread_id: thread_id.clone(),
                            option_id: None,
                        }))
                        .boxed(),
                );
            }
            threads::PendingRequest::Input(prompt) => {
                use acp_types::ElicitationMode;
                let message = match &prompt.mode {
                    ElicitationMode::Form { message, .. }
                    | ElicitationMode::Url { message, .. } => message.as_str(),
                };
                line = line.push(
                    iced::widget::text(format!("需要输入: {message}"))
                        .size(13)
                        .boxed(),
                );
                line = line
                    .push(
                        iced::widget::button(iced::widget::text("取消").size(12))
                            .on_press(Message::Threads(threads::Message::ElicitationDecision {
                                thread_id: thread_id.clone(),
                                cancel: true,
                            }))
                            .boxed(),
                    )
                    .push(
                        iced::widget::button(iced::widget::text("拒绝").size(12))
                            .on_press(Message::Threads(threads::Message::ElicitationDecision {
                                thread_id,
                                cancel: false,
                            }))
                            .boxed(),
                    );
            }
        }

        Some(
            iced::widget::container(line)
                .width(Length::Fill)
                .style(move |_| iced::widget::container::Style {
                    background: Some(colors.elevated_surface_background.into()),
                    border: iced::Border {
                        color: colors.border_variant,
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                    ..Default::default()
                })
                .boxed(),
        )
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            iced::event::listen_with(crate::events::on_event),
            iced::system::theme_changes().map(Message::SystemThemeChanged),
            iced::time::every(std::time::Duration::from_secs(30)).map(|_| Message::Tick),
        ];
        if let Some(target) = &self.connection.active {
            subs.push(
                crate::server_client::subscription(
                    target.clone(),
                    self.connection.catalog.clone(),
                    self.connection.profiles.clone(),
                    self.connection.credentials.clone(),
                )
                .map(|event| Message::Connection(connection::Message::Event(event))),
            );
        }
        Subscription::batch(subs)
    }

    pub fn view(&self, window_id: window::Id) -> Element<'_, Message> {
        // Zed 的真实结构：MultiWorkspace 的 h_flex() = [sidebar(全高), workspace 列]。
        // 标题栏是 workspace 列的第一个 child，不横跨全宽。
        // 同步阶段用防闪烁后的展示值（真相源派生值在 update 末尾喂给状态机）。
        let sync_phase = self.sync_indicator.displayed();
        let main_content = self
            .active_panel()
            .view(
                &self.theme_palette,
                self.message_editor_min_lines,
                self.max_content_width,
                self.chrome.viewport.width,
                sync_phase,
            )
            .map(Message::ThreadPanel);

        let title_bar = self
            .view_title_bar(window_id, self.sync_indicator.displayed());
        // Zed Workspace 的 `#workspace` 容器带 `border_t_1()`（colors.border）——
        // 标题栏正下方那条 1px 线，空内容时也显示。iced Border 不支持单边，
        // 用 1px 高度的 container 代替。
        let colors = self.theme_palette.colors();
        let title_bar_divider = iced::widget::container(iced::widget::Space::new())
            .width(Length::Fill)
            .height(1.0)
            .style(move |_| iced::widget::container::Style {
                background: Some(iced::Background::Color(colors.border)),
                ..iced::widget::container::Style::default()
            });
        let mut main_column = iced::widget::column![title_bar, title_bar_divider];
        if let Some(pending) = self.view_pending_request() {
            main_column = main_column.push(pending);
        }
        let main = main_column
            .push(main_content.boxed())
            .width(Length::Fill)
            .height(Length::Fill);

        // 侧边栏全高；窗口按钮布局把它放在 sidebar 侧时，sidebar header 画同组按钮，
        // 标题栏隐藏那一侧 —— 两边同款同 padding，像素位置不变。
        let left_controls: &dyn Fn(aa_ui_iced::WindowControl) -> crate::sidebar::Message =
            &crate::sidebar::Message::WindowControl;
        let right_controls: &dyn Fn(aa_ui_iced::WindowControl) -> crate::right_sidebar::Message =
            &crate::right_sidebar::Message::WindowControl;
        // 侧边栏数据渲染时从真相源纯派生（对齐 t3code：不物化成组件字段）。
        let groups = crate::sidebar_view::derive_groups(self);
        let no_view_data = ();
        let sidebars = self.workspace.sidebar_views(
            &groups,
            &no_view_data,
            &self.theme_palette,
            &self.chrome.button_layout,
            move |message| Message::LeftSidebar(window_id, message),
            move |message| Message::RightSidebar(window_id, message),
            Some(left_controls),
            Some(right_controls),
            self.overlays.project_menu.is_some(),
        );

        // gpui 的 resize handle 是 sidebar 的 absolute child（不占布局空间）。
        // iced 没有 absolute，用 Stack：底层 [sidebar, main, right]，上层叠透明手柄。
        let mut base = iced::widget::row![].height(Length::Fill);
        if let Some(left) = sidebars.left {
            base = base.push(left.boxed());
        }
        base = base.push(main.boxed());
        // Pane 在主区与右侧边栏之间；默认空（宽度 0、不渲染）。
        // 右侧边栏仍显示项目面板，两者互不替代。
        if let Some(pane) = self.pane.view(&self.theme_palette).map(|e| e.map(Message::Pane)) {
            base = base.push(pane.boxed());
        }
        if let Some(right) = sidebars.right {
            base = base.push(right.boxed());
        }

        let mut stack = iced::widget::Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(base.boxed());
        stack = stack.push(self.view_sidebar_handles().boxed());
        stack = stack.push(self.view_overlays().boxed());
        stack = stack.push(aa_ui_iced::toast_layer(
            &self.theme_palette,
            self.toast.toast.as_ref(),
            Message::Toast(toast::Message::Dismiss(self.toast.epoch)),
            |hovered| Message::Toast(toast::Message::Hovered(hovered)),
            |text| Message::Toast(toast::Message::Copy(text)),
        ));
        // 右下角错误/警告通知（Zed `render_notifications`）：与 toast 同区段、
        // 但在 toast 之上；仍在缩放热区之下，保证边框可点击。
        stack = stack.push(aa_ui_iced::notifications_overlay(
            &self.theme_palette,
            &self.notifications.items,
            |id| Message::Notification(notifications::Message::Dismiss(id)),
            |text| Message::Notification(notifications::Message::Copy(text)),
        ));
        // 最上层：自绘窗口的边/角缩放热区，保证任何浮层都不会挡住边框。
        stack = stack.push(chrome::resize_handles(window_id));
        stack.boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用壳流项帧。
    fn shell_item(item: aacode_contracts::ShellStreamItem) -> crate::server_client::Event {
        crate::server_client::Event::Frame(aacode_contracts::ServerFrame::Stream {
            request_id: 1,
            item: aacode_contracts::StreamItem::Shell(item),
        })
    }

    /// 测试用线程流项帧：线程项自带 thread_id，客户端不必记流 id。
    fn thread_item(
        thread_id: &str,
        item: aacode_contracts::ThreadStreamItem,
    ) -> crate::server_client::Event {
        crate::server_client::Event::Frame(aacode_contracts::ServerFrame::Stream {
            request_id: 2,
            item: aacode_contracts::StreamItem::Thread {
                thread_id: thread_id.to_owned(),
                item,
            },
        })
    }

    /// 测试用一元应答帧（`ThreadCreated` / `WorktreeCreated` 只回给发起方）。
    fn response(value: aacode_contracts::ResponseValue) -> crate::server_client::Event {
        crate::server_client::Event::Frame(aacode_contracts::ServerFrame::Response {
            request_id: 3,
            result: aacode_contracts::ResponseResult::Ok { value },
        })
    }

    /// 测试用壳快照：项目 / 线程一次给全（agent 列表不在壳里）。
    fn shell_snapshot(
        projects: Vec<aacode_contracts::Project>,
        threads: Vec<acp_types::ThreadShell>,
    ) -> crate::server_client::Event {
        shell_item(aacode_contracts::ShellStreamItem::Snapshot {
            snapshot: aacode_contracts::ShellSnapshot {
                snapshot_sequence: 1,
                projects,
                threads,
                archived_threads: Vec::new(),
            },
        })
    }

    /// 测试用 server 配置流项：订阅起点（整份配置）。
    fn server_config_snapshot(
        agents: Vec<acp_types::AgentDescriptor>,
    ) -> crate::server_client::Event {
        crate::server_client::Event::Frame(aacode_contracts::ServerFrame::Stream {
            request_id: 4,
            item: aacode_contracts::StreamItem::ServerConfig(
                aacode_contracts::ServerConfigItem::Snapshot {
                    config: aacode_contracts::ServerConfig {
                        providers: agents,
                        ..Default::default()
                    },
                },
            ),
        })
    }

    /// 测试用 server 配置流项：探测结果（只换 agent provider 列表）。
    fn provider_statuses(
        agents: Vec<acp_types::AgentDescriptor>,
    ) -> crate::server_client::Event {
        crate::server_client::Event::Frame(aacode_contracts::ServerFrame::Stream {
            request_id: 4,
            item: aacode_contracts::StreamItem::ServerConfig(
                aacode_contracts::ServerConfigItem::ProviderStatuses { providers: agents },
            ),
        })
    }

    /// 已连上 server、且 server 配了一个 agent 的 app（握手最小版）。
    fn connected_app() -> (App, tokio::sync::mpsc::UnboundedReceiver<aacode_contracts::ClientMethod>)
    {
        use aacode_contracts::ServerDescriptor;
        use acp_types::AgentDescriptor;

        let (mut app, _) = App::boot();
        let (outgoing, rx) = tokio::sync::mpsc::unbounded_channel();
        let descriptor = ServerDescriptor {
            environment: aacode_contracts::ExecutionEnvironmentDescriptor {
                environment_id: "test-server".into(),
                label: "test".into(),
                platform: "linux".into(),
                machine: None,
                version: "0.1.0".into(),
                channel: aacode_contracts::ServerChannel::Stable,
                protocol_version: aacode_contracts::PROTOCOL_VERSION,
            },
            auth: aacode_contracts::AuthPolicy::RemoteReachable,
        };
        let _ = app.update(Message::Connection(connection::Message::Event(
            crate::server_client::Event::Connected {
                descriptor,
                outgoing,
            },
        )));
        let agent = AgentDescriptor::custom("fake", "aacode-fake-agent", vec![]);
        let _ = app.update(Message::Connection(connection::Message::Event(
            shell_snapshot(Vec::new(), Vec::new()),
        )));
        let _ = app.update(Message::Connection(connection::Message::Event(
            server_config_snapshot(vec![agent]),
        )));
        (app, rx)
    }

    /// 设置页 Sharing & Access：`ClientList` 的应答整份装进设置状态。
    #[test]
    fn clients_response_fills_sharing_section() {
        let (mut app, _) = connected_app();
        let client = aacode_contracts::ClientSummary {
            client_id: "c1".into(),
            label: "my-laptop".into(),
            kind: aacode_contracts::ClientKind::Desktop,
            version: "2027.11.5".into(),
            source: aacode_contracts::AuthSource::PairingCode,
            peer: "127.0.0.1:5000".into(),
            created_at: "2027-11-05 10:00:00Z".into(),
            last_seen_at: "2027-11-05 11:00:00Z".into(),
            revoked_at: None,
        };
        let _ = app.update(Message::Connection(connection::Message::Event(response(
            aacode_contracts::ResponseValue::Clients(vec![client]),
        ))));
        assert_eq!(app.settings.ui.clients.len(), 1);
        assert_eq!(app.settings.ui.clients[0].label, "my-laptop");
    }

    /// 已连接时选目录：登记走 server（`ProjectAdd`），右栏顺带打开项目面板。
    #[test]
    fn folder_picked_registers_project_through_server() {
        let (mut app, mut rx) = connected_app();
        while rx.try_recv().is_ok() {}

        let _ = app.update(Message::Projects(crate::projects::Message::FolderPicked(Some(
            std::path::PathBuf::from("/tmp/proj"),
        ))));
        assert_eq!(
            app.projects.path.as_deref(),
            Some(std::path::Path::new("/tmp/proj"))
        );
        assert_eq!(app.projects.adding.as_deref(), Some("/tmp/proj"));
        assert!(app.workspace.is_open(workspace::SidebarSide::Right));
        match rx.try_recv().expect("应发出 ProjectAdd") {
            aacode_contracts::ClientMethod::ProjectAdd(
                aacode_contracts::ProjectAddRequest { path, .. },
            ) => assert_eq!(path, "/tmp/proj"),
            other => panic!("应发出 ProjectAdd：{other:?}"),
        }
    }

    /// Add Project 的「Recently Opened」：`ProjectList` 应答进 picker，
    /// 点一条按路径重开（`ProjectAdd`），客户端不自己往列表里塞。
    #[test]
    fn recent_projects_fill_picker_and_reopen_by_path() {
        let (mut app, mut rx) = connected_app();
        while rx.try_recv().is_ok() {}

        let project = aacode_contracts::Project {
            id: "p1".into(),
            path: "/tmp/p1".into(),
            title: "p1".into(),
            created_at: "0".into(),
            repository: None,
            favicon_data: None,
            // 已从侧边栏移除。
            opened: false,
        };
        let _ = app.update(Message::Connection(connection::Message::Event(response(
            aacode_contracts::ResponseValue::Projects(vec![project]),
        ))));
        assert_eq!(app.projects.recent.len(), 1);

        let _ = app.update(Message::Overlays(overlays::Message::OpenRecentProject(
            "/tmp/p1".into(),
        )));
        assert!(app.overlays.project_menu.is_none(), "选完应收起 picker");
        assert_eq!(app.projects.adding.as_deref(), Some("/tmp/p1"));
        match rx.try_recv().expect("应发出 ProjectAdd") {
            aacode_contracts::ClientMethod::ProjectAdd(
                aacode_contracts::ProjectAddRequest { path, .. },
            ) => assert_eq!(path, "/tmp/p1"),
            other => panic!("应发出 ProjectAdd：{other:?}"),
        }
    }

    /// 打开已有项目（Add Project → Recently Opened）：有会话就进最近一个。
    #[test]
    fn opening_recent_project_activates_latest_session() {
        let (mut app, _rx) = connected_app();
        let project = crate::overlays::test_project("p1", "tmp-project", None);
        app.projects.recent = vec![project.clone()];
        // 壳里的会话按 agent 报告的最近活跃时间排序（这里直接放两条）。
        let thread = |id: &str, updated_at: &str| acp_types::ThreadShell {
            thread_id: id.into(),
            project_id: "p1".into(),
            session_id: None,
            agent_id: "fake".into(),
            model_selection: None,
            cwd: "/tmp/aacode-p1".into(),
            title: None,
            updated_at: Some(updated_at.into()),
            archived: false,
            status: acp_types::ThreadStatus::default(),
            status_started_at: None,
           pending_request: None,
            parent: None,
            activity_run_status: None,
        };
        app.sessions.server_sessions = vec![
            thread("old", "2027-01-01T00:00:00Z"),
            thread("new", "2027-06-01T00:00:00Z"),
        ];

        let _ = app.update(Message::Overlays(overlays::Message::OpenRecentProject(
            project.path.clone(),
        )));
        // 壳流认领 `ProjectAdd` 的路径后打开项目。
        let _ = app.update(Message::Connection(connection::Message::Event(shell_item(
            aacode_contracts::ShellStreamItem::ProjectUpdated {
                sequence: 2,
                project,
            },
        ))));

        assert_eq!(
            app.sessions.current.as_deref(),
            Some("new"),
            "应打开最近的会话"
        );
        assert_eq!(app.projects.current.as_deref(), Some("p1"));
        assert_eq!(
            app.workspace.left().expect("左栏存在").active(),
            Some("new"),
            "左栏应高亮打开的会话"
        );
        assert!(
            crate::sidebar_view::derive_groups(&app)[0].active,
            "项目分组也应高亮"
        );
        assert!(app.projects.adding.is_none(), "路径认领后应清掉");
    }

    /// 打开没有会话的项目：停在草稿（不建线程、不发 RPC）。
    #[test]
    fn opening_recent_project_without_sessions_enters_draft() {
        let (mut app, mut rx) = connected_app();
        let project = crate::overlays::test_project("p1", "tmp-project", None);
        app.projects.recent = vec![project.clone()];
        while rx.try_recv().is_ok() {}

        let _ = app.update(Message::Overlays(overlays::Message::OpenRecentProject(
            project.path.clone(),
        )));
        while rx.try_recv().is_ok() {}
        let _ = app.update(Message::Connection(connection::Message::Event(shell_item(
            aacode_contracts::ShellStreamItem::ProjectUpdated {
                sequence: 2,
                project,
            },
        ))));

        assert!(app.sessions.current.is_none(), "没有会话就停在草稿");
        assert_eq!(app.projects.current.as_deref(), Some("p1"));
        assert_eq!(
            app.projects.path.as_deref(),
            Some(std::path::Path::new("/tmp/aacode-p1")),
            "右栏项目面板应指向该项目"
        );
        while let Ok(message) = rx.try_recv() {
            assert!(
                !matches!(message, aacode_contracts::ClientMethod::ThreadNew(_)),
                "进草稿不应发 ThreadNew"
            );
        }
    }

    /// 同步阶段派生：无状态→None，Synchronizing→Loading，Deleted→Deleted。
    #[test]
    fn derive_sync_phase_maps_statuses() {
        use crate::threads::EnvironmentThreadSyncStatus as S;
        let (mut app, _) = connected_app();
        assert_eq!(app.derive_sync_phase(), None, "无 current 时不显示状态行");

        app.sessions.current = Some("s1".into());
        assert_eq!(app.derive_sync_phase(), None, "无同步状态时不显示");

        app.sessions
            .thread_sync_statuses
            .insert("s1".into(), S::Synchronizing);
        assert_eq!(app.derive_sync_phase(), Some(acp_ui::SyncPhase::Loading));

        app.sessions
            .thread_sync_statuses
            .insert("s1".into(), S::Deleted);
        assert_eq!(app.derive_sync_phase(), Some(acp_ui::SyncPhase::Deleted));

        app.sessions
            .thread_sync_statuses
            .insert("s1".into(), S::Live);
        assert_eq!(app.derive_sync_phase(), None, "Live 后状态行消失");
    }

    /// 环境线程同步状态：订阅时 Synchronizing，快照到达 Live，删除 Deleted。
    #[test]
    fn thread_sync_status_transitions() {
        use crate::threads::EnvironmentThreadSyncStatus as S;
        let (mut app, _) = connected_app();
        let project = crate::overlays::test_project("p1", "tmp-project", None);
        let _ = app.update(Message::Connection(connection::Message::Event(shell_item(
            aacode_contracts::ShellStreamItem::ProjectUpdated { sequence: 2, project },
        ))));
        // 打开线程 → 发订阅 → Synchronizing
        let _ = app.update(Message::Threads(threads::Message::OpenThread("s1".into())));
        assert_eq!(app.sessions.thread_sync_statuses.get("s1"), Some(&S::Synchronizing));
        // 快照到达 → Live
        let _ = app.update(Message::Connection(connection::Message::Event(thread_item(
            "s1".into(),
            aacode_contracts::ThreadStreamItem::Snapshot {
                snapshot: aacode_contracts::ThreadSnapshot {
                    snapshot_sequence: 1,
                    entries: Vec::new(),
                },
            },
        ))));
        assert_eq!(app.sessions.thread_sync_statuses.get("s1"), Some(&S::Live));
        // 删除 → Deleted
        let _ = app.update(Message::Connection(connection::Message::Event(shell_item(
            aacode_contracts::ShellStreamItem::ThreadRemoved {
                location: aacode_contracts::ThreadLocation::Active,
                sequence: 3,
                thread_id: "s1".into(),
            },
        ))));
        assert_eq!(app.sessions.thread_sync_statuses.get("s1"), Some(&S::Deleted));
    }

    /// 草稿里跨 agent 选模型：发送时新线程用选中的 agent，而不是全局默认。
    #[test]
    fn draft_cross_agent_model_select_uses_selected_agent() {
        let (mut app, mut rx) = connected_app();
        let project = crate::overlays::test_project("p1", "tmp-project", None);
        let _ = app.update(Message::Connection(connection::Message::Event(shell_item(
            aacode_contracts::ShellStreamItem::ProjectUpdated {
                sequence: 2,
                project,
            },
        ))));
        while rx.try_recv().is_ok() {}

        let _ = app.new_thread("p1".into());
        // 在 model picker 里选另一个 agent 的模型 → pending_agent 记录该 agent。
        let _ = app.update(Message::ThreadPanel(acp_ui::Message::SelectModel {
            agent: Some("codex".into()),
            model: "codex-model".into(),
        }));
        let _ = app.send_prompt_text("你好".into());
        match rx.try_recv().expect("草稿发送应先建线程") {
            aacode_contracts::ClientMethod::NewThreadAndPrompt(
                aacode_contracts::NewThreadAndPromptRequest {
                    agent,
                    model_selection,
                    text,
                    ..
                },
            ) => {
                assert_eq!(agent, "codex", "跨 agent 选择应决定新线程的 agent");
                assert_eq!(
                    model_selection.as_ref().map(|selection| selection.model.as_str()),
                    Some("codex-model")
                );
                assert!(!text.is_empty());
            }
            other => panic!("期望 NewThreadAndPrompt，实际 {other:?}"),
        }
    }

    /// 草稿里点发送：先 `ThreadNew`，线程建好后补发首条 prompt。
    #[test]
    fn draft_prompt_creates_thread_then_sends_prompt() {
        let (mut app, mut rx) = connected_app();
        let project = crate::overlays::test_project("p1", "tmp-project", None);
        let _ = app.update(Message::Connection(connection::Message::Event(shell_item(
            aacode_contracts::ShellStreamItem::ProjectUpdated {
                sequence: 2,
                project,
            },
        ))));
        while rx.try_recv().is_ok() {}

        let _ = app.new_thread("p1".into());
        let _ = app.send_prompt_text("你好".into());
        match rx.try_recv().expect("草稿发送应发 NewThreadAndPrompt") {
            aacode_contracts::ClientMethod::NewThreadAndPrompt(
                aacode_contracts::NewThreadAndPromptRequest { agent, project_id, text, .. },
            ) => {
                assert_eq!(agent, "fake");
                assert_eq!(project_id, "p1");
                assert_eq!(text, "你好");
            }
            other => panic!("期望 NewThreadAndPrompt，实际 {other:?}"),
        }
        // 对齐 t3code 两阶段：发送时只标记 promoting，ThreadCreated 后才移除草稿。
        assert!(app.sessions.pending_promoting_draft.is_some());
        assert!(app.sessions.retained_new_threads.len() == 1, "promoting 期间草稿仍在");
        assert!(app.sessions.active_new_thread.is_none());
        // promoting 期间草稿行仍在（等待 ThreadCreated 原子切换，避免"先消失再出现"）。
        let groups = crate::sidebar_view::derive_groups(&app);
        assert!(
            groups.iter().any(|g| g.threads.iter().any(|t| t.metadata.thread_id.starts_with("draft:"))),
            "promoting 期间草稿行应保留到 ThreadCreated"
        );

        // 线程建好（应答只回发起方）：切过去并补发首条 prompt。
        let _ = app.update(Message::Connection(connection::Message::Event(response(
            aacode_contracts::ResponseValue::ThreadCreated(aacode_contracts::ThreadCreated {
                thread_id: "s1".into(),
                thread: acp_types::ThreadShell {
                    thread_id: "s1".into(),
                    project_id: "p1".into(),
                    session_id: None,
                    agent_id: "fake".into(),
                    model_selection: None,
                    cwd: "/tmp/aacode-p1".into(),
                    title: None,
                    updated_at: None,
                    archived: false,
                    status: acp_types::ThreadStatus::default(),
            status_started_at: None,
           pending_request: None,
                    parent: None,
                    activity_run_status: None,
                },
            }),
        ))));
        match rx.try_recv().expect("应订阅新线程") {
            aacode_contracts::ClientMethod::SubscribeThread(request) => {
                assert_eq!(request.thread_id, "s1");
            }
            other => panic!("期望 SubscribeThread，实际 {other:?}"),
        }
        // 首条 prompt 已由 NewThreadAndPrompt 在 server 端提交，不再由客户端补发。
        assert_eq!(app.sessions.current.as_deref(), Some("s1"), "应切到新线程");
        assert!(app.sessions.pending_continue_text.is_none());
    }

    /// 项目行 `···`：弹出菜单；点「Remove Project」发 `ProjectRemove`（不乐观删本地）。
    #[test]
    fn project_more_menu_sends_remove_project() {
        let (mut app, mut rx) = connected_app();
        // 连上时已经发过订阅，先清空队列。
        while rx.try_recv().is_ok() {}

        let _ = app.update_overlays(overlays::Message::ProjectMore("p1".into()));
        let menu = app
            .overlays
            .project_more_menu
            .as_ref()
            .expect("点 ··· 应打开项目菜单");
        assert_eq!(menu.project_id, "p1");

        let _ = app.update_overlays(overlays::Message::RemoveProject("p1".into()));
        assert!(app.overlays.project_more_menu.is_none(), "选完应收起菜单");
        match rx.try_recv().expect("应发出 ProjectRemove") {
            aacode_contracts::ClientMethod::ProjectRemove(
                aacode_contracts::ProjectRemoveRequest { id },
            ) => assert_eq!(id, "p1"),
            other => panic!("应发出 ProjectRemove：{other:?}"),
        }
    }

    /// Add Project 菜单里的「Import Threads」：收起菜单、打开导入浮层，
    /// 并为默认 agent（第一个 Ready 的 provider）拉会话列表。
    #[test]
    fn add_project_menu_opens_import_menu_for_first_agent() {
        let (mut app, mut rx) = connected_app();
        let _ = app.update(Message::Overlays(crate::overlays::Message::OpenProjectMenu));
        assert!(app.overlays.project_menu.is_some());
        // 连上时已经发出过订阅，先把队列清空。
        while rx.try_recv().is_ok() {}

        let _ = app.update(Message::Overlays(crate::overlays::Message::ImportThreads));
        assert!(app.overlays.project_menu.is_none(), "点按钮后应收起菜单");
        let menu = app.overlays.import_menu.as_ref().expect("应打开导入浮层");
        assert_eq!(menu.selected, "fake", "默认选中第一个 provider");
        assert_eq!(menu.pending, vec!["fake".to_owned()]);
        assert!(
            matches!(
                rx.try_recv(),
                Ok(aacode_contracts::ClientMethod::AgentListSessions(
                    aacode_contracts::AgentListSessionsRequest { agents }
                ))
                    if agents == vec!["fake".to_owned()]
            ),
            "应只问选中的那个 agent"
        );
    }

    /// 切 tab 时上一个请求还在飞：旧应答只认领它自己的 agent，不能清掉新 tab 的在飞标记。
    #[test]
    fn import_menu_tab_switch_does_not_steal_old_response() {
        let (mut app, mut rx) = connected_app();
        let _ = app.update(Message::Overlays(crate::overlays::Message::ImportThreads));
        while rx.try_recv().is_ok() {}

        let _ = app.update(Message::Overlays(crate::overlays::Message::ImportSelectAgent(
            "other".into(),
        )));
        assert!(
            matches!(
                rx.try_recv(),
                Ok(aacode_contracts::ClientMethod::AgentListSessions(
                    aacode_contracts::AgentListSessionsRequest { agents }
                ))
                    if agents == vec!["other".to_owned()]
            ),
            "切到没拉过的 tab 应发请求"
        );
        assert_eq!(
            app.overlays.import_menu.as_ref().unwrap().pending,
            vec!["fake".to_owned(), "other".to_owned()]
        );

        // `fake` 的应答迟到（此时 tab 已经切到 `other`）。
        let session = acp_types::DiscoveredAgentSession {
            agent: "fake".into(),
            session: acp_types::DiscoveredSession {
                id: "s1".into(),
                cwd: "/tmp/project".into(),
                additional_directories: Vec::new(),
                title: None,
                updated_at: None,
            },
        };
        let _ = app.update(Message::Connection(connection::Message::Event(response(
            aacode_contracts::ResponseValue::AgentSessions(vec![session]),
        ))));
        let menu = app.overlays.import_menu.as_ref().unwrap();
        assert_eq!(menu.pending, vec!["other".to_owned()], "只应清掉 fake 的标记");
        assert_eq!(menu.loaded, vec!["fake".to_owned()]);
    }

    /// 导入浮层：会话列表落到右栏，确认后按 agent 导入（空 session_ids = 该 agent 全部）。
    #[test]
    fn import_menu_confirm_imports_selected_agent() {
        let (mut app, mut rx) = connected_app();
        let _ = app.update(Message::Overlays(crate::overlays::Message::ImportThreads));
        while rx.try_recv().is_ok() {}

        let session = acp_types::DiscoveredAgentSession {
            agent: "fake".into(),
            session: acp_types::DiscoveredSession {
                id: "s1".into(),
                cwd: "/tmp/project".into(),
                additional_directories: Vec::new(),
                title: Some("会话一".into()),
                updated_at: None,
            },
        };
        let _ = app.update(Message::Connection(connection::Message::Event(response(
            aacode_contracts::ResponseValue::AgentSessions(vec![session]),
        ))));
        let menu = app.overlays.import_menu.as_ref().unwrap();
        assert_eq!(menu.sessions.len(), 1);
        assert!(menu.pending.is_empty(), "应答到达后应清掉在飞标记");
        assert_eq!(menu.loaded, vec!["fake".to_owned()]);

        let _ = app.update(Message::Overlays(crate::overlays::Message::ImportConfirm));
        assert!(app.overlays.import_menu.is_none(), "确认后应收起浮层");
        assert!(
            matches!(
                rx.try_recv(),
                Ok(aacode_contracts::ClientMethod::ThreadImport(
                    aacode_contracts::ThreadImportRequest { selections }
                ))
                    if selections.len() == 1
                        && selections[0].agent == "fake"
                        && selections[0].session_ids.is_empty()
            ),
            "应按选中的 agent 导入全部会话"
        );
    }

    /// agent 列表来自 server 配置流：Snapshot 建立基准，探测结果整份覆盖。
    #[test]
    fn server_config_stream_replaces_agents_wholesale() {
        use acp_types::AgentDescriptor;

        let (mut app, _) = connected_app();
        assert_eq!(app.sessions.agents.len(), 1);
        assert_eq!(app.sessions.selected_agent.as_deref(), Some("fake"));

        // 探测结果整份替换：成员变了，选择跟着回退。
        let other = AgentDescriptor::custom("other", "aacode-other-agent", vec![]);
        let _ = app.update(Message::Connection(connection::Message::Event(
            provider_statuses(vec![other]),
        )));
        assert_eq!(app.sessions.agents.len(), 1);
        assert_eq!(app.sessions.agents[0].name, "other");
        assert_eq!(app.sessions.selected_agent.as_deref(), Some("other"));

        // 内容一样：投影判为无变化，界面不被无谓刷新。
        let same = AgentDescriptor::custom("other", "aacode-other-agent", vec![]);
        let _ = app.update(Message::Connection(connection::Message::Event(
            provider_statuses(vec![same]),
        )));
        assert_eq!(app.sessions.agents.len(), 1);
        assert_eq!(app.sessions.agents[0].name, "other");
    }

    #[test]
    fn switching_thread_moves_project_panel_to_thread_project() {
        let (mut app, _) = App::boot();
        let base = std::env::temp_dir().join(format!("aacode-follow-{}", std::process::id()));
        let alpha = base.join("alpha");
        let beta = base.join("beta");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        let project = |id: &str, path: &std::path::Path| aacode_contracts::Project {
            id: id.to_owned(),
            path: path.to_string_lossy().into_owned(),
            title: id.to_owned(),
            created_at: "0".into(),
            repository: None,
            favicon_data: None,
            opened: true,
        };
        let thread = |id: &str, project: &str, path: &std::path::Path| acp_types::ThreadShell {
            thread_id: id.to_owned(),
            project_id: project.to_owned(),
            session_id: None,
            agent_id: "opencode".to_owned(),
            model_selection: None,
            cwd: path.to_string_lossy().into_owned(),
            title: None,
            updated_at: None,
            archived: false,
            status: acp_types::ThreadStatus::default(),
            status_started_at: None,
           pending_request: None,
            parent: None,
            activity_run_status: None,
        };
        app.projects.list = vec![project("p1", &alpha), project("p2", &beta)];
        app.sessions.server_sessions = vec![
            thread("s1", "p1", &alpha),
            thread("s2", "p2", &beta),
        ];
        let root = |app: &mut App| {
            app.workspace
                .right_mut()
                .and_then(|right| right.root().map(|path| path.to_path_buf()))
        };

        let _ = app.update(Message::Threads(threads::Message::OpenThread("s1".into())));
        let _ = app.update(Message::Projects(projects::Message::EntriesLoaded {
            path: alpha.clone(),
            entries: Vec::new(),
        }));
        assert_eq!(root(&mut app).as_deref(), Some(alpha.as_path()));

        // 切到别的项目的会话：右栏项目树跟着换成那个项目的根目录。
        let _ = app.update(Message::Threads(threads::Message::OpenThread("s2".into())));
        let _ = app.update(Message::Projects(projects::Message::EntriesLoaded {
            path: beta.clone(),
            entries: Vec::new(),
        }));
        assert_eq!(root(&mut app).as_deref(), Some(beta.as_path()));

        // 上一个项目迟到的读取结果不能把面板盖回去。
        let _ = app.update(Message::Projects(projects::Message::EntriesLoaded {
            path: alpha.clone(),
            entries: Vec::new(),
        }));
        assert_eq!(root(&mut app).as_deref(), Some(beta.as_path()));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn gui_renders_server_projects_and_new_thread_enters_draft() {
        let (mut app, mut rx) = connected_app();
        let project = crate::overlays::test_project("p1", "tmp-project", Some("main"));
        let _ = app.update(Message::Connection(connection::Message::Event(
            shell_item(aacode_contracts::ShellStreamItem::ProjectUpdated {
                sequence: 2,
                project,
            }),
        )));

        // 侧边栏平铺线程、不按项目分组：项目标题不再出现在左栏。
        {
            let mut ui = iced_test::simulator(app.view(window::Id::unique()));
            assert!(ui.find("tmp-project").is_err(), "左栏不再按项目分组显示项目标题");
        }

        // 新线程入口移到 Add Project 菜单；这里直接发消息验证菜单仍可弹出。
        app.chrome.last_cursor = Some(iced::Point::new(100.0, 60.0));
        let _ = app.update(Message::LeftSidebar(
            window::Id::unique(),
            crate::sidebar::Message::NewThreadInProject("p1".into()),
        ));
        {
            let menu = app.overlays.new_thread_menu.as_ref().expect("+ 应弹出菜单");
            assert_eq!(menu.project_id, "p1");
            // 锚点 = 按钮右下角（光标 ≈ 按钮中心 + 半尺寸 11）。
            assert_eq!(menu.anchor, iced::Point::new(111.0, 71.0));
            let mut ui = iced_test::simulator(app.view(window::Id::unique()));
            assert!(
                ui.find("New Thread In…").is_ok(),
                "菜单应有 Zed 同款 header"
            );
            assert!(
                ui.find("Create New Worktree…").is_ok(),
                "菜单应有 worktree 子菜单触发器"
            );
        }

        // 选中菜单里的 workspace 行：进入该项目的草稿，不立刻建线程。
        let _ = app.update(Message::Overlays(overlays::Message::NewThreadMenuCreate));
        assert!(app.overlays.new_thread_menu.is_none(), "选择后菜单应关闭");
        assert_eq!(app.projects.current.as_deref(), Some("p1"), "应切到该项目");
        assert!(app.sessions.current.is_none(), "草稿阶段还没有线程");
        while let Ok(message) = rx.try_recv() {
            assert!(
                !matches!(message, aacode_contracts::ClientMethod::ThreadNew(_)),
                "进草稿不应立刻发 ThreadNew"
            );
        }
    }

    /// server 建好 worktree 后（应答只回发起方）：切到新项目并进入草稿。
    #[test]
    fn worktree_created_switches_project_and_enters_draft() {
        let (mut app, mut rx) = connected_app();
        let _ = app.update(Message::Connection(connection::Message::Event(
            response(aacode_contracts::ResponseValue::WorktreeCreated(
                aacode_contracts::WorktreeCreated {
                    project: crate::overlays::test_project(
                        "p2",
                        "nimble-sky",
                        Some("nimble-sky"),
                    ),
                },
            )),
        )));

        assert_eq!(app.projects.current.as_deref(), Some("p2"), "应切到新项目");
        assert_eq!(
            app.projects.path.as_deref(),
            Some(std::path::Path::new("/tmp/aacode-p2")),
            "右栏项目面板应指向新 worktree"
        );
        assert!(
            app.projects.list.iter().any(|project| project.id == "p2"),
            "新项目应进列表"
        );

        assert!(app.sessions.current.is_none(), "worktree 建好后进草稿，不立刻建线程");
        while let Ok(message) = rx.try_recv() {
            assert!(
                !matches!(message, aacode_contracts::ClientMethod::ThreadNew(_)),
                "进草稿不应立刻发 ThreadNew"
            );
        }
    }

    #[test]
    fn left_sidebar_is_open_by_default() {
        let (app, _) = App::boot();
        assert!(app.workspace.is_open(SidebarSide::Left));
        assert!(!app.workspace.is_open(SidebarSide::Right));
    }

    #[test]
    fn toggling_sides_is_independent() {
        let (mut app, _) = App::boot();
        let _ = app.update(Message::Chrome(chrome::Message::ToggleSidebar(
            SidebarSide::Right,
        )));
        assert!(app.workspace.is_open(SidebarSide::Left));
        assert!(app.workspace.is_open(SidebarSide::Right));
        let _ = app.update(Message::Chrome(chrome::Message::ToggleSidebar(
            SidebarSide::Left,
        )));
        assert!(!app.workspace.is_open(SidebarSide::Left));
        assert!(app.workspace.is_open(SidebarSide::Right));
    }

    #[test]
    fn separator_width_tracks_sidebar() {
        let (mut app, _) = App::boot();
        let open_width = app.workspace.sidebar_width(SidebarSide::Left);
        assert!(open_width > 0.0);
        let _ = app.update(Message::Chrome(chrome::Message::ToggleSidebar(
            SidebarSide::Left,
        )));
        assert_eq!(app.workspace.sidebar_width(SidebarSide::Left), 0.0);
    }

    #[test]
    fn right_sidebar_toggle_closes_and_opens() {
        let (mut app, _) = App::boot();
        assert!(!app.workspace.is_open(SidebarSide::Right));
        // 标题栏按钮打开。
        let _ = app.update(Message::Chrome(chrome::Message::ToggleSidebar(
            SidebarSide::Right,
        )));
        assert!(app.workspace.is_open(SidebarSide::Right));
        // sidebar header 里的切换按钮关闭。
        let _ = app.update(Message::RightSidebar(
            window::Id::unique(),
            crate::right_sidebar::Message::Toggle,
        ));
        assert!(!app.workspace.is_open(SidebarSide::Right));
    }

    /// 回归：之前左侧栏的 `ProjectPanel => eprintln!` 分支让右栏的
    /// `show_project()` 永远不可达，点了项目图标没反应。
    #[test]
    fn project_panel_button_switches_right_sidebar_content() {
        let (mut app, _) = App::boot();
        // 默认高亮项目面板；先切到 Changes，再点项目图标应切回来。
        assert!(app.workspace.right().unwrap().is_showing_project());
        let _ = app.update(Message::RightSidebar(
            window::Id::unique(),
            crate::right_sidebar::Message::ChangesPanel,
        ));
        assert!(app.workspace.right().unwrap().is_showing_changes());
        let _ = app.update(Message::RightSidebar(
            window::Id::unique(),
            crate::right_sidebar::Message::ProjectPanel,
        ));
        assert!(app.workspace.right().unwrap().is_showing_project());
    }

    /// 权限请求不再被自动批准：状态停在 Approval，用户点按钮后才回传决策。
    #[test]
    fn permission_request_waits_for_user_decision() {
        use acp_types::{PermissionOptionInfo, PermissionPrompt};

        let (mut app, mut outgoing) = connect_test_server();
        app.sessions.server_sessions.push(test_thread_meta("s1"));
        app.sessions.panels.insert("s1".into(), acp_ui::ThreadPanel::new("s1"));
        let prompt = PermissionPrompt {
            title: "Run command?".into(),
            description: None,
            options: vec![PermissionOptionInfo {
                id: "allow".into(),
                name: "Allow".into(),
                kind: "allow_once".into(),
            }],
        };
        let _ = app.update(Message::Connection(connection::Message::Event(
            thread_item(
                "s1",
                aacode_contracts::ThreadStreamItem::Event {
                    sequence: 1,
                    event: aacode_contracts::ThreadEvent::PermissionRequested { prompt },
                },
            ),
        )));
        assert!(matches!(
            app.sessions.pending.get("s1"),
            Some(threads::PendingRequest::Approval(_))
        ));
        assert_eq!(
            app.sessions.panels.get("s1").and_then(|p| p.activity()),
            Some("Approval")
        );
        {
            let mut ui = iced_test::simulator(app.view(window::Id::unique()));
            assert!(ui.find("需要批准: Run command?").is_ok());
        }

        let _ = app.update(Message::Threads(threads::Message::PermissionDecision {
            thread_id: "s1".into(),
            option_id: Some("allow".into()),
        }));
        assert!(app.sessions.pending.is_empty());
        assert_eq!(
            app.sessions.panels.get("s1").and_then(|p| p.activity()),
            Some("Working"),
            "决策后继续工作"
        );
        assert!(matches!(
            outgoing.try_recv(),
            Ok(aacode_contracts::ClientMethod::PermissionDecide { .. })
        ));
    }

    /// ACP 的 state update 驱动侧边栏状态。
    #[test]
    fn acp_state_updates_thread_status() {
        use acp_types::{ThreadEntry, ThreadState};

        let (mut app, _) = connect_test_server();
        app.sessions.server_sessions.push(test_thread_meta("s1"));
        app.sessions.panels.insert("s1".into(), acp_ui::ThreadPanel::new("s1"));
        let send = |app: &mut App, sequence: u64, entry: ThreadEntry| {
            let _ = app.update(Message::Connection(connection::Message::Event(
                thread_item(
                    "s1",
                    aacode_contracts::ThreadStreamItem::Event {
                        sequence,
                        event: aacode_contracts::ThreadEvent::Entries {
                            entries: vec![entry],
                        },
                    },
                ),
            )));
        };
        send(&mut app, 1, ThreadEntry::State(ThreadState::Running));
        assert_eq!(
            app.sessions.panels.get("s1").and_then(|p| p.activity()),
            Some("Working")
        );
        // 回合结束由 `ThreadState::Idle` 表达（v4 没有独立的回合结束事件）。
        send(
            &mut app,
            2,
            ThreadEntry::State(ThreadState::Idle { stop_reason: None }),
        );
        assert_eq!(
            app.sessions.panels.get("s1").and_then(|p| p.activity()),
            Some("Waiting")
        );
    }

    /// 序号缺口：丢掉这条事件并按本地游标重订阅，让 server 重放（追不上再给快照）。
    #[test]
    fn thread_sequence_gap_resubscribes_with_cursor() {
        let (mut app, mut outgoing) = connected_app();
        app.sessions.server_sessions.push(test_thread_meta("s1"));
        // 快照把游标对齐到 3。
        let _ = app.update(Message::Connection(connection::Message::Event(
            thread_item(
                "s1",
                aacode_contracts::ThreadStreamItem::Snapshot {
                    snapshot: aacode_contracts::ThreadSnapshot {
                        snapshot_sequence: 3,
                        entries: Vec::new(),
                    },
                },
            ),
        )));
        while outgoing.try_recv().is_ok() {}

        // 序号 5：缺了 4，不能直接应用。
        let _ = app.update(Message::Connection(connection::Message::Event(
            thread_item(
                "s1",
                aacode_contracts::ThreadStreamItem::Event {
                    sequence: 5,
                    event: aacode_contracts::ThreadEvent::Entries {
                        entries: vec![acp_types::ThreadEntry::State(
                            acp_types::ThreadState::Running,
                        )],
                    },
                },
            ),
        )));
        assert!(matches!(
            outgoing.try_recv(),
            Ok(aacode_contracts::ClientMethod::SubscribeThread(
                aacode_contracts::SubscribeThreadRequest {
                    thread_id,
                    after_sequence: Some(3),
                    ..
                }
            )) if thread_id == "s1"
        ));
        assert_eq!(
            app.sessions.server_sessions.iter().find(|t| t.thread_id == "s1").map(|t| t.status),
            Some(acp_types::ThreadStatus::Ready),
            "缺口事件不该被应用"
        );
    }

    /// 条目按 thread_id 落到各自面板：后台会话在跑时不能串进当前会话。
    #[test]
    fn entries_land_in_their_own_thread_panel() {
        use acp_types::ThreadEntry;

        let (mut app, _) = connect_test_server();
        app.sessions.current = Some("s1".into());
        app.sessions
            .panels
            .insert("s1".into(), acp_ui::ThreadPanel::new("s1"));
        app.sessions
            .panels
            .insert("s2".into(), acp_ui::ThreadPanel::new("s2"));

        let _ = app.update(Message::Connection(connection::Message::Event(
            thread_item(
                "s2",
                aacode_contracts::ThreadStreamItem::Event {
                    sequence: 1,
                    event: aacode_contracts::ThreadEvent::Entries {
                        entries: vec![ThreadEntry::Assistant {
                            message_id: "m1".into(),
                            text: "后台会话".into(),
                        }],
                    },
                },
            ),
        )));

        assert!(
            app.sessions.panels["s1"].entries.is_empty(),
            "不能串进当前会话的面板"
        );
        assert_eq!(app.sessions.panels["s2"].entries.len(), 1);
    }

    /// 没订阅过的会话不替它建面板：条目丢弃，订阅时由快照补齐
    /// （对齐 t3code：没有该线程的状态就不建，重新订阅时用快照 + 序号追平）。
    #[test]
    fn entries_for_unopened_thread_are_dropped() {
        use acp_types::ThreadEntry;

        let (mut app, _) = connect_test_server();
        let _ = app.update(Message::Connection(connection::Message::Event(
            thread_item(
                "s9",
                aacode_contracts::ThreadStreamItem::Event {
                    sequence: 1,
                    event: aacode_contracts::ThreadEvent::Entries {
                        entries: vec![ThreadEntry::Assistant {
                            message_id: "m1".into(),
                            text: "还没人打开".into(),
                        }],
                    },
                },
            ),
        )));
        assert!(!app.sessions.panels.contains_key("s9"));
    }

    /// overflow 菜单里点一个未知 category 的 Boolean option：宿主按 config_id
    /// 从整包 options 取当前值、取反后发 ConfigOptionSet（Boolean choice）。
    #[test]
    fn overflow_boolean_toggle_sends_negated_config_option_set() {
        let (mut app, mut outgoing) = connect_test_server();
        app.sessions.current = Some("s1".into());
        app.sessions.config_options.insert(
            "s1".into(),
            vec![acp_types::ConfigOption {
                config_id: "custom.verbose".into(),
                name: "Verbose Logging".into(),
                description: None,
                category: "experimental".into(),
                kind: acp_types::ConfigOptionKind::Boolean {
                    current_value: false,
                },
            }],
        );
        let _ = app.update(Message::ThreadPanel(acp_ui::Message::BooleanToggled(
            "custom.verbose".into(),
        )));
        assert!(matches!(
            outgoing.try_recv(),
            Ok(aacode_contracts::ClientMethod::ConfigOptionSet(
                aacode_contracts::ConfigOptionSetRequest { thread_id, choice }
            )) if thread_id == "s1"
                    && choice.config_id == "custom.verbose"
                    && choice.value == acp_types::ConfigOptionValueChoice::Boolean { value: true }
        ));
    }

    /// overflow 菜单里点一个未知 category 的 Select option：宿主按 config_id + value
    /// 发 ConfigOptionSet（Id choice）。
    #[test]
    fn overflow_select_value_sends_id_config_option_set() {
        let (mut app, mut outgoing) = connect_test_server();
        app.sessions.current = Some("s1".into());
        let _ = app.update(Message::ThreadPanel(acp_ui::Message::SelectOptionValue {
            config_id: "custom.mode".into(),
            value: "plan".into(),
        }));
        let sent = outgoing.try_recv().expect("应发出 ConfigOptionSet");
        match sent {
            aacode_contracts::ClientMethod::ConfigOptionSet(
                aacode_contracts::ConfigOptionSetRequest { thread_id, choice },
            ) => {
                assert_eq!(thread_id, "s1");
                assert_eq!(choice.config_id, "custom.mode");
                assert_eq!(
                    choice.value,
                    acp_types::ConfigOptionValueChoice::Id { value: "plan".into() }
                );
            }
            other => panic!("期望 ConfigOptionSet，实际 {other:?}"),
        }
    }

    /// 模型选择器点星标：宿主把收藏全量写回 server（不乐观改星标态，
    /// 等 `SettingsUpdated` 回来再更新面板）。
    #[test]
    fn toggle_favorite_sends_full_favorites_set() {
        let (mut app, mut outgoing) = connect_test_server();
        let _ = app.update(Message::ThreadPanel(acp_ui::Message::ToggleFavorite {
            agent: "opencode".into(),
            model: "gpt-5".into(),
        }));
        match outgoing.try_recv().expect("应发出 FavoriteModelsSet") {
            aacode_contracts::ClientMethod::FavoriteModelsSet(
                aacode_contracts::FavoriteModelsSetRequest { favorites },
            ) => {
                assert_eq!(
                    favorites,
                    vec![aacode_contracts::FavoriteModel {
                        agent: "opencode".into(),
                        model: "gpt-5".into(),
                    }]
                );
            }
            other => panic!("期望 FavoriteModelsSet，实际 {other:?}"),
        }
    }

    /// 跨 agent 选模型只是客户端草稿：选中不发请求，点发送才建线程并投递首条消息。
    #[test]
    fn cross_agent_model_selection_is_draft_until_sent() {
        let (mut app, mut outgoing) = connect_test_server();
        app.sessions.current = Some("s1".into());
        app.sessions.server_sessions = vec![acp_types::ThreadShell {
            thread_id: "s1".into(),
            project_id: "p1".into(),
            session_id: Some(acp_types::V2SessionId::new("sess-1")),
            agent_id: "fake".into(),
            model_selection: None,
            cwd: "/tmp/project".into(),
            title: None,
            updated_at: None,
            archived: false,
            status: acp_types::ThreadStatus::default(),
            status_started_at: None,
           pending_request: None,
            parent: None,
            activity_run_status: None,
        }];
        let _ = app.update(Message::ThreadPanel(acp_ui::Message::SelectModel {
            agent: Some("other".into()),
            model: "other-model".into(),
        }));
        assert!(
            outgoing.try_recv().is_err(),
            "选中跨 agent 模型只是草稿，不应通知 server"
        );

        // 点发送：才建线程，父线程 = 当前线程，模型 = 草稿里的。
        let _ = app.send_prompt_text("问题".into());
        match outgoing.try_recv().expect("应发出 ThreadContinue") {
            aacode_contracts::ClientMethod::ThreadContinue(
                aacode_contracts::ThreadContinueRequest {
                    parent_thread_id,
                    agent,
                    model_selection,
                },
            ) => {
                assert_eq!(parent_thread_id, "s1");
                assert_eq!(agent, "other");
                assert_eq!(
                    model_selection.as_ref().map(|selection| selection.model.as_str()),
                    Some("other-model")
                );
            }
            other => panic!("期望 ThreadContinue，实际 {other:?}"),
        }
        assert_eq!(app.sessions.pending_continue_text.as_deref(), Some("问题"));

        // 新线程的应答到达：切过去并补发 Prompt（交接上下文由 server 首次 prompt 时构建）。
        let _ = app.update(Message::Connection(connection::Message::Event(response(
            aacode_contracts::ResponseValue::ThreadCreated(aacode_contracts::ThreadCreated {
                thread_id: "s2".into(),
                thread: acp_types::ThreadShell {
                    thread_id: "s2".into(),
                    project_id: "p1".into(),
                    session_id: None,
                    agent_id: "other".into(),
                    model_selection: None,
                    cwd: "/tmp/project".into(),
                    title: None,
                    updated_at: None,
                    archived: false,
                    status: acp_types::ThreadStatus::default(),
            status_started_at: None,
           pending_request: None,
                    parent: None,
                    activity_run_status: None,
                },
            }),
        ))));
        // 先订阅新线程，再补发 Prompt（交接上下文由 server 首次 prompt 时构建）。
        match outgoing.try_recv().expect("应订阅新线程") {
            aacode_contracts::ClientMethod::SubscribeThread(request) => {
                assert_eq!(request.thread_id, "s2");
            }
            other => panic!("期望 SubscribeThread，实际 {other:?}"),
        }
        match outgoing.try_recv().expect("应补发 Prompt") {
            aacode_contracts::ClientMethod::Prompt(
                aacode_contracts::PromptRequest {
                    thread_id, text, ..
                },
            ) => {
                assert_eq!(thread_id, "s2");
                assert_eq!(text, "问题");
            }
            other => panic!("期望 Prompt，实际 {other:?}"),
        }
        assert_eq!(app.sessions.current.as_deref(), Some("s2"), "应切到新线程");
        assert!(app.sessions.pending_continue_text.is_none());
    }

    /// 同 agent 选模型立刻写成线程级命令（对齐 t3code `thread.model-selection.set`），
    /// prompt 本身不再携带模型。
    #[test]
    fn same_agent_model_selection_is_a_thread_command() {
        let (mut app, mut outgoing) = connect_test_server();
        app.sessions.current = Some("s1".into());
        app.sessions.server_sessions = vec![acp_types::ThreadShell {
            thread_id: "s1".into(),
            project_id: "/tmp".into(),
            session_id: None,
            agent_id: "fake".into(),
            model_selection: None,
            cwd: "/tmp/project".into(),
            title: None,
            updated_at: None,
            archived: false,
            status: acp_types::ThreadStatus::default(),
            status_started_at: None,
           pending_request: None,
            parent: None,
            activity_run_status: None,
        }];
        let _ = app.update(Message::ThreadPanel(acp_ui::Message::SelectModel {
            agent: Some("fake".into()),
            model: "fake-model".into(),
        }));
        match outgoing.try_recv().expect("应发出线程级模型命令") {
            aacode_contracts::ClientMethod::ThreadModelSelectionSet(
                aacode_contracts::ThreadModelSelectionSetRequest {
                    thread_id,
                    model_selection,
                },
            ) => {
                assert_eq!(thread_id, "s1");
                assert_eq!(model_selection.agent_id, "fake");
                assert_eq!(model_selection.model, "fake-model");
            }
            other => panic!("期望 ThreadModelSelectionSet，实际 {other:?}"),
        }

        let _ = app.send_prompt_text("问题".into());
        match outgoing.try_recv().expect("应发出 Prompt") {
            aacode_contracts::ClientMethod::Prompt(aacode_contracts::PromptRequest {
                thread_id,
                text,
                steer,
            }) => {
                assert_eq!(thread_id, "s1");
                assert_eq!(text, "问题");
                assert!(steer);
            }
            other => panic!("期望 Prompt，实际 {other:?}"),
        }
    }

    fn test_thread_meta(id: &str) -> acp_types::ThreadShell {
        acp_types::ThreadShell {
            thread_id: id.into(),
            project_id: "p1".into(),
            session_id: None,
            agent_id: "fake".into(),
            model_selection: None,
            cwd: "/tmp".into(),
            title: None,
            updated_at: None,
            status: acp_types::ThreadStatus::Ready,
            status_started_at: None,
           pending_request: None,
            archived: false,
            activity_run_status: None,
            parent: None,
        }
    }

    fn connect_test_server() -> (
        App,
        tokio::sync::mpsc::UnboundedReceiver<aacode_contracts::ClientMethod>,
    ) {
        use aacode_contracts::ServerDescriptor;

        let (mut app, _) = App::boot();
        let (outgoing, _rx) = tokio::sync::mpsc::unbounded_channel();
        let descriptor = ServerDescriptor {
            environment: aacode_contracts::ExecutionEnvironmentDescriptor {
                environment_id: "test".into(),
                label: "My Machine".into(),
                platform: "linux".into(),
                machine: None,
                version: "0.1".into(),
                channel: aacode_contracts::ServerChannel::Stable,
                protocol_version: aacode_contracts::PROTOCOL_VERSION,
            },
            auth: aacode_contracts::AuthPolicy::RemoteReachable,
        };
        let _ = app.update(Message::Connection(connection::Message::Event(
            crate::server_client::Event::Connected {
                descriptor,
                outgoing,
            },
        )));
        // 用第二个通道接命令，替换掉握手时建的那个。
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        app.connection.server.as_mut().unwrap().outgoing = tx;
        (app, rx)
    }
}
